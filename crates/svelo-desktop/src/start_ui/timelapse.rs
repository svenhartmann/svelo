//! Time-lapse replay state and frame-to-view conversions for World View and Graph (ADR 0029).
//!
//! Pure data and transient view construction: live [`super::state::StartState`] and
//! [`crate::state::GraphState`] are never overwritten while replaying historical frames.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;

use svelo_engine::core::{Edge, Graph, Node, NodeId, NodeKind};
use svelo_engine::{HistoryFrame, read_history_frames};

use super::evidence::{Area, Connection, Scope};
use super::layout::{self, Layout, Region};
use crate::documents;
use crate::state::GraphState;
use crate::tree::{EdgeMode, Tree};
use crate::ui::{CycleItem, TimelapseModel};

/// Minimum cached frames required before the time-lapse bar is shown.
pub const MIN_REPLAY_FRAMES: usize = 2;

/// Transient World View data derived solely from one [`HistoryFrame`].
#[derive(Debug, Clone)]
pub struct ReplayWorld {
    pub frame_key: String,
    pub scope: Scope,
    pub layout: Layout,
}

/// Transient Graph View data derived solely from one [`HistoryFrame`].
pub struct ReplayGraph {
    pub state: GraphState,
    pub cycles: Vec<CycleItem>,
}

/// Per-document time-lapse playback state.
///
/// `index == frames.len()` represents `Live (HEAD)`.
pub struct TimelapseState {
    pub config_hash: String,
    pub frames: Vec<HistoryFrame>,
    pub index: usize,
    pub playing: bool,
    world_cache: Option<(usize, ReplayWorld)>,
    graph_cache: Option<(usize, ReplayGraph)>,
}

impl TimelapseState {
    /// Create a replay state positioned at `Live (HEAD)`.
    pub fn new(frames: Vec<HistoryFrame>, config_hash: String) -> Self {
        let live = frames.len();
        Self {
            config_hash,
            frames,
            index: live,
            playing: false,
            world_cache: None,
            graph_cache: None,
        }
    }

    /// Load cached replay frames for `config_hash` from `.svelo/history/frames/`.
    pub fn load(root: &Path, config_hash: &str) -> Self {
        let frames = read_history_frames(root, config_hash);
        Self::new(frames, config_hash.to_string())
    }

    /// Replace frames (e.g. after building history) and reset cleanly to `Live (HEAD)`.
    pub fn replace_frames(&mut self, frames: Vec<HistoryFrame>, config_hash: String) {
        self.index = frames.len();
        self.frames = frames;
        self.config_hash = config_hash;
        self.playing = false;
        self.world_cache = None;
        self.graph_cache = None;
    }

    pub fn is_visible(&self) -> bool {
        self.frames.len() >= MIN_REPLAY_FRAMES
    }

    pub fn is_live(&self) -> bool {
        self.index >= self.frames.len()
    }

    pub fn active_frame(&self) -> Option<&HistoryFrame> {
        self.frames.get(self.index)
    }

    pub fn set_frame(&mut self, idx: usize) {
        self.index = idx.min(self.frames.len());
        if self.is_live() {
            self.playing = false;
        }
    }

    pub fn step(&mut self, delta: i32) {
        let next = (self.index as isize + delta as isize).clamp(0, self.frames.len() as isize);
        self.set_frame(next as usize);
    }

    /// Toggle playback. Starting from `Live` rewinds to the oldest frame (`0`).
    pub fn toggle_play(&mut self) -> bool {
        if !self.is_visible() {
            self.playing = false;
            return false;
        }
        if self.playing {
            self.playing = false;
        } else {
            if self.is_live() {
                self.index = 0;
            }
            self.playing = true;
        }
        self.playing
    }

    /// Advance one frame during playback; stops automatically upon reaching `Live`.
    pub fn tick(&mut self) -> bool {
        if !self.playing || !self.is_visible() {
            self.playing = false;
            return false;
        }
        if self.index < self.frames.len() {
            self.index += 1;
        }
        if self.is_live() {
            self.playing = false;
        }
        self.playing
    }

    pub fn return_live(&mut self) {
        self.index = self.frames.len();
        self.playing = false;
    }

    /// Build the Slint UI model for the shared time-lapse bar.
    pub fn model(&self) -> TimelapseModel {
        let visible = self.is_visible();
        let live = self.is_live();
        let (badge, banner) = match self.active_frame() {
            Some(frame) if visible => (format_badge(frame), format_banner(frame)),
            _ => ("Live (HEAD)".to_string(), String::new()),
        };
        TimelapseModel {
            visible,
            playing: self.playing && visible,
            frame_index: self.index as i32,
            max_index: self.frames.len() as i32,
            live,
            badge: badge.into(),
            banner: banner.into(),
        }
    }

    /// Lazily build and return the transient World View data for the active frame.
    pub fn world_replay(&mut self) -> Option<ReplayWorld> {
        let idx = self.index;
        let frame = self.frames.get(idx)?;
        if let Some((cached_idx, cached)) = &self.world_cache
            && *cached_idx == idx
        {
            return Some(cached.clone());
        }
        let built = build_replay_world(frame);
        self.world_cache = Some((idx, built.clone()));
        Some(built)
    }

    /// Lazily build and borrow the transient Graph View data for the active frame.
    pub fn with_graph_replay<R>(
        &mut self,
        display: i32,
        mode: EdgeMode,
        f: impl FnOnce(&ReplayGraph) -> R,
    ) -> Option<R> {
        let idx = self.index;
        let frame = self.frames.get(idx)?;
        let stale = self
            .graph_cache
            .as_ref()
            .is_none_or(|(cached_idx, _)| *cached_idx != idx);
        if stale {
            let built = build_replay_graph(frame);
            self.graph_cache = Some((idx, built));
        }
        let (_, rg) = self.graph_cache.as_mut()?;
        rg.state.display = display;
        rg.state.mode = mode;
        Some(f(rg))
    }
}

/// Read the active document's transient World replay data, if a historical frame is selected.
pub fn active_world_replay() -> Option<ReplayWorld> {
    documents::with_active_state(|tl: &mut TimelapseState| tl.world_replay()).flatten()
}

/// Borrow the active document's transient Graph replay data, if a historical frame is selected.
pub fn with_active_graph_replay<R>(
    display: i32,
    mode: EdgeMode,
    f: impl FnOnce(&ReplayGraph) -> R,
) -> Option<R> {
    documents::with_active_state(|tl: &mut TimelapseState| tl.with_graph_replay(display, mode, f))
        .flatten()
}

/// Format the compact timeline badge (`YYYY-MM-DD · <sha> · Health <score> · <N> SCCs`).
pub fn format_badge(frame: &HistoryFrame) -> String {
    let health = frame
        .health_score
        .map(|h| format!("Health {h:.1}"))
        .unwrap_or_else(|| "Health —".to_string());
    format!(
        "{} · {} · {} · {} SCCs",
        frame.date, frame.short_sha, health, frame.sccs
    )
}

/// Format the read-only historical replay banner.
pub fn format_banner(frame: &HistoryFrame) -> String {
    let trunc = if frame.truncated {
        " · truncated frame"
    } else {
        ""
    };
    format!(
        "Historical replay · {} · {} · static imports only{}",
        frame.date, frame.short_sha, trunc
    )
}

/// Convert one [`HistoryFrame`] into a pure static [`Graph`] for `Tree::from_graph`.
pub fn frame_to_graph(frame: &HistoryFrame) -> Graph {
    let mut ids: HashMap<&str, NodeId> = HashMap::with_capacity(frame.nodes.len());
    let mut nodes: Vec<Node> = Vec::with_capacity(frame.nodes.len());
    for (idx, n) in frame.nodes.iter().enumerate() {
        let id = NodeId(idx as u32);
        ids.insert(n.name.as_str(), id);
        nodes.push(Node {
            id,
            name: n.name.clone(),
            kind: NodeKind::Module,
            parent: None,
            lang: None,
        });
    }
    let edges: Vec<Edge> = frame
        .edges
        .iter()
        .filter_map(|e| {
            let from = *ids.get(e.from.as_str())?;
            let to = *ids.get(e.to.as_str())?;
            Some(Edge {
                from,
                to,
                refs: Vec::new(),
                count: Some(u64::from(e.weight.max(1))),
            })
        })
        .collect();
    Graph {
        schema_version: 1,
        root: format!("history:{}", frame.short_sha),
        nodes,
        edges,
        semantic: None,
        review_kpis: None,
    }
}

/// Convert one [`HistoryFrame`] into a transient [`ReplayWorld`] (areas, connections, layout).
pub fn build_replay_world(frame: &HistoryFrame) -> ReplayWorld {
    let mut by_name: HashMap<&str, usize> = HashMap::with_capacity(frame.nodes.len());
    let mut areas: Vec<Area> = Vec::with_capacity(frame.nodes.len());
    for (idx, n) in frame.nodes.iter().enumerate() {
        by_name.insert(n.name.as_str(), idx);
        areas.push(Area {
            name: n.name.clone(),
            module: true,
            cyclic: n.scc_id.is_some(),
            findings: Vec::new(),
            entities: vec![idx],
        });
    }
    let connections: Vec<Connection> = frame
        .edges
        .iter()
        .filter_map(|e| {
            let from = *by_name.get(e.from.as_str())?;
            let to = *by_name.get(e.to.as_str())?;
            Some(Connection {
                from,
                to,
                cyclic: e.cyclic,
                references: Some(u64::from(e.weight.max(1))),
            })
        })
        .collect();
    let scope = Scope {
        name: Some(frame.short_sha.clone()),
        cycle_groups: frame.sccs as usize,
        areas,
        connections,
    };
    let regions: Vec<Region<'_>> = scope
        .areas
        .iter()
        .map(|a| Region {
            name: &a.name,
            entities: &a.entities,
        })
        .collect();
    let layout = layout::layout(&regions, |_| Some(1.0), layout::complexity_height);
    ReplayWorld {
        frame_key: format!("replay|{}|{}", frame.commit_sha, frame.config_hash),
        scope,
        layout,
    }
}

/// Convert one [`HistoryFrame`] into a transient [`ReplayGraph`] with cycle groups.
pub fn build_replay_graph(frame: &HistoryFrame) -> ReplayGraph {
    let graph = frame_to_graph(frame);
    let tree = Rc::new(Tree::from_graph(&graph));
    let state = GraphState::with_review(tree, Default::default(), Vec::new());
    let mut scc_groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for n in &frame.nodes {
        if let Some(scc) = n.scc_id.as_deref() {
            scc_groups.entry(scc).or_default().push(n.name.clone());
        }
    }
    let groups: Vec<Vec<String>> = scc_groups
        .into_values()
        .filter(|members| members.len() >= 2)
        .collect();
    let cycles = state
        .cycles(&groups)
        .into_iter()
        .map(|c| CycleItem {
            first_node: c.first_node as i32,
            label: c.label.into(),
            size: c.size as i32,
        })
        .collect();
    ReplayGraph { state, cycles }
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::{
        HISTORY_FRAME_SCHEMA_VERSION, HistoryFrameEdge, HistoryFrameNode,
        SEMANTIC_STATUS_UNMEASURED,
    };

    fn sample_frame(sha: &str, date: &str, health: f64, cyclic: bool) -> HistoryFrame {
        let scc = cyclic.then(|| "scc-1".to_string());
        HistoryFrame {
            schema_version: HISTORY_FRAME_SCHEMA_VERSION,
            commit_sha: format!("{sha:0<40}"),
            short_sha: sha.to_string(),
            timestamp: 1_700_000_000,
            date: date.to_string(),
            config_hash: "cfg12345".to_string(),
            semantic_status: SEMANTIC_STATUS_UNMEASURED.to_string(),
            commit_subject: Some("sample".to_string()),
            health_score: Some(health),
            sccs: u32::from(cyclic),
            layer_violations: 0,
            nodes: vec![
                HistoryFrameNode {
                    name: "core".into(),
                    scc_id: scc.clone(),
                    layer: None,
                },
                HistoryFrameNode {
                    name: "api".into(),
                    scc_id: scc,
                    layer: None,
                },
            ],
            edges: if cyclic {
                vec![
                    HistoryFrameEdge {
                        from: "api".into(),
                        to: "core".into(),
                        weight: 2,
                        cyclic: true,
                        layer_violation: false,
                    },
                    HistoryFrameEdge {
                        from: "core".into(),
                        to: "api".into(),
                        weight: 1,
                        cyclic: true,
                        layer_violation: false,
                    },
                ]
            } else {
                vec![HistoryFrameEdge {
                    from: "api".into(),
                    to: "core".into(),
                    weight: 2,
                    cyclic: false,
                    layer_violation: false,
                }]
            },
            cycle_hashes: Vec::new(),
            truncated: false,
        }
    }

    #[test]
    fn hidden_below_two_frames_and_visible_with_two_or_more() {
        let empty = TimelapseState::new(Vec::new(), "cfg".into());
        assert!(!empty.is_visible());
        assert!(!empty.model().visible);

        let one = TimelapseState::new(
            vec![sample_frame("aaa1111", "2025-01-01", 90.0, false)],
            "cfg".into(),
        );
        assert!(!one.is_visible());
        assert!(!one.model().visible);

        let two = TimelapseState::new(
            vec![
                sample_frame("aaa1111", "2025-01-01", 90.0, false),
                sample_frame("bbb2222", "2025-02-01", 72.5, true),
            ],
            "cfg".into(),
        );
        assert!(two.is_visible());
        assert!(two.is_live());
        let m = two.model();
        assert!(m.visible);
        assert!(m.live);
        assert_eq!(m.frame_index, 2);
        assert_eq!(m.max_index, 2);
        assert_eq!(m.badge.as_str(), "Live (HEAD)");
        assert!(m.banner.is_empty());
    }

    #[test]
    fn frame_selection_playback_and_return_to_live_preserve_bounds() {
        let mut tl = TimelapseState::new(
            vec![
                sample_frame("aaa1111", "2025-01-01", 90.0, false),
                sample_frame("bbb2222", "2025-02-01", 72.5, true),
            ],
            "cfg".into(),
        );

        // Starting play from Live rewinds to oldest frame (0).
        assert!(tl.toggle_play());
        assert_eq!(tl.index, 0);
        assert!(!tl.is_live());
        let m0 = tl.model();
        assert!(m0.badge.contains("2025-01-01"));
        assert!(m0.badge.contains("aaa1111"));
        assert!(m0.badge.contains("Health 90.0"));
        assert!(m0.banner.contains("static imports only"));

        // Tick advances to frame 1 (still playing).
        assert!(tl.tick());
        assert_eq!(tl.index, 1);
        assert!(tl.model().badge.contains("1 SCCs"));

        // Tick advances to Live (2) and stops playback automatically.
        assert!(!tl.tick());
        assert!(tl.is_live());
        assert!(!tl.playing);

        // Out-of-range clamps cleanly and Return to Live restores live index.
        tl.set_frame(1);
        assert_eq!(tl.index, 1);
        tl.set_frame(999);
        assert!(tl.is_live());
        tl.step(-2);
        assert_eq!(tl.index, 0);
        tl.return_live();
        assert!(tl.is_live());
    }

    #[test]
    fn live_frame_roundtrip_builds_world_and_graph_without_mutating_live_data() {
        let mut tl = TimelapseState::new(
            vec![
                sample_frame("aaa1111", "2025-01-01", 90.0, false),
                sample_frame("bbb2222", "2025-02-01", 72.5, true),
            ],
            "cfg".into(),
        );

        // Live returns no replay override.
        assert!(tl.world_replay().is_none());
        assert!(tl.with_graph_replay(0, EdgeMode::All, |_| ()).is_none());

        // Historical cyclic frame produces cyclic world areas & graph cycle list.
        tl.set_frame(1);
        let world = tl.world_replay().expect("world replay");
        assert_eq!(world.scope.cycle_groups, 1);
        assert_eq!(world.scope.areas.len(), 2);
        assert!(world.scope.areas.iter().all(|a| a.cyclic));
        assert_eq!(world.layout.cells.len(), 2);

        let (nodes, cycles) = tl
            .with_graph_replay(1, EdgeMode::Cycles, |rg| {
                assert_eq!(rg.state.display, 1);
                assert_eq!(rg.state.mode, EdgeMode::Cycles);
                (rg.state.tree.nodes.len(), rg.cycles.len())
            })
            .expect("graph replay");
        assert_eq!(nodes, 2);
        assert_eq!(cycles, 1);

        // Returning to Live clears replay overrides cleanly.
        tl.return_live();
        assert!(tl.world_replay().is_none());
        assert!(tl.with_graph_replay(0, EdgeMode::All, |_| ()).is_none());
    }

    #[test]
    fn app_slint_adds_no_new_top_level_tabs() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let panes = std::fs::read_to_string(manifest.join("../svelo-desktop-ui/ui/panes.slint"))
            .expect("panes.slint readable");
        assert!(
            !panes.contains("history"),
            "no History top-level tab in panes.slint"
        );
        assert!(
            !panes.contains("timelapse"),
            "no Timelapse top-level tab in panes.slint"
        );
    }
}
