//! Manual simulation, as the web viewer's "Refactor → Manual simulation"
//! and its ops strip: confirmed [`SimOp`]s change only the package tree
//! that the document's Graphs and Matrices show. Measurements, findings
//! and source files stay those of the analysis.
//!
//! One per document and not derived from the analysis: the ops address
//! nodes by name, so a newer analysis gets them applied again. Ops that no
//! longer apply leave the original graph shown and say why.

use std::collections::HashMap;

use svelo_engine::analysis::{
    SimDelta, SimOp, apply_ops, find_sccs, sample_cycles, simulate_applied, suggest_cuts,
};
use svelo_engine::core::{Config, Cut, Graph, NodeId, aggregate};

/// Outcome of the last Refactoring Brief copy/export action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BriefStatus {
    Copied,
    Exported(String),
    Failed(String),
}

#[derive(Default)]
pub struct Simulation {
    /// Proposing is on (web: the "Manual simulation" toggle). Turning it
    /// off keeps the ops.
    pub on: bool,
    pub ops: Vec<SimOp>,
    /// Proposed, waiting for confirmation: one op, or a repair plan's cuts.
    pub pending: Vec<SimOp>,
    /// Why the ops do not apply to the current analysis.
    pub error: Option<String>,
    /// Last brief copy/export feedback.
    pub brief_status: Option<BriefStatus>,
    /// Before/after of the confirmed ops, from the last [`Self::apply`].
    pub delta: Option<SimDelta>,
    /// Cycle groups of the simulated graph by member name, from the last
    /// [`Self::apply`]; `None` without ops.
    pub cycles: Option<Vec<Vec<String>>>,
}

impl Simulation {
    /// The graph the views show: `full` with the ops applied. Also
    /// refreshes [`Self::error`], [`Self::delta`] and [`Self::cycles`].
    /// Ops that fail leave `full` shown.
    pub fn apply(&mut self, full: &Graph, config: &Config) -> Option<Graph> {
        self.error = None;
        self.delta = None;
        self.cycles = None;
        if self.ops.is_empty() {
            return None;
        }
        let after = match apply_ops(full, &self.ops) {
            Ok(g) => g,
            Err(e) => {
                self.error = Some(e.to_string());
                return None;
            }
        };
        // shortcut: compares at `modules.depth` also for `--level file`
        // runs; take the run's level once AnalysisRun records it.
        let depth = config.modules.depth as usize;
        let cut = Cut::at_depth(full, depth);
        self.delta = simulate_applied(full, &after, &cut, &self.ops, &config.layers).ok();
        self.cycles = Some(cycle_groups(&after, depth));
        Some(after)
    }

    /// Confirm the pending ops, all or none. `false` when there were none
    /// or they do not apply to `full` after the confirmed ones (they are
    /// then dropped and [`Self::error`] says why).
    pub fn confirm(&mut self, full: &Graph) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        let kept = self.ops.len();
        self.ops.append(&mut self.pending);
        if let Err(e) = apply_ops(full, &self.ops) {
            self.ops.truncate(kept);
            self.error = Some(e.to_string());
            return false;
        }
        true
    }

    /// The ops as the frozen SimOp JSON (`svelo simulate --ops`, the
    /// web viewer's `svelo-simops.json`).
    pub fn export(&self) -> String {
        serde_json::to_string_pretty(&self.ops).expect("SimOps serialize")
    }
}

/// A dependency whose cut breaks sampled cycles of a group, as the web
/// viewer's "Resolve a cycle" offers it.
#[derive(Debug, Clone, PartialEq)]
pub struct CutHint {
    pub from: String,
    pub to: String,
    /// Sampled cycles that run through it, of `sampled`.
    pub broken: usize,
    pub sampled: usize,
    /// Dependency references behind it (the cost of the cut).
    pub refs: u64,
}

/// The best cuts for the cycle group `members` of `g` aggregated to
/// `depth`, best first (`suggest_cuts` with the pipeline's limits). Empty
/// when `g` has no such group.
pub fn cut_hints(g: &Graph, depth: usize, members: &[String]) -> Vec<CutHint> {
    // The limits of the pipeline's cycle findings (engine `pipeline.rs`).
    const MAX_CYCLES: usize = 100;
    const MAX_LEN: usize = 20;
    const MAX_CUTS: usize = 5;
    let view = aggregate(g, &Cut::at_depth(g, depth));
    let names: HashMap<NodeId, &str> = view.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
    let name = |id: &NodeId| names.get(id).copied();
    let mut wanted: Vec<&str> = members.iter().map(String::as_str).collect();
    wanted.sort_unstable();
    let sccs = find_sccs(&view);
    let Some(scc) = sccs.iter().find(|s| {
        let mut names: Vec<&str> = s.node_ids.iter().filter_map(name).collect();
        names.sort_unstable();
        names == wanted
    }) else {
        return Vec::new();
    };
    let cycles = sample_cycles(&view, scc, MAX_CYCLES, MAX_LEN);
    let named: Vec<Vec<&str>> = cycles
        .iter()
        .map(|c| c.iter().filter_map(name).collect())
        .collect();
    let runs_through = |c: &Vec<&str>, from: &str, to: &str| {
        (0..c.len()).any(|i| c[i] == from && c[(i + 1) % c.len()] == to)
    };
    suggest_cuts(&view, scc, &cycles, MAX_CUTS)
        .into_iter()
        .map(|cut| {
            let refs = view
                .edges
                .iter()
                .filter(|e| name(&e.from) == Some(&cut.from) && name(&e.to) == Some(&cut.to))
                .map(|e| e.weight())
                .sum();
            CutHint {
                broken: named
                    .iter()
                    .filter(|c| runs_through(c, &cut.from, &cut.to))
                    .count(),
                sampled: cycles.len(),
                refs,
                from: cut.from,
                to: cut.to,
            }
        })
        .collect()
}

/// Cyclic groups of `g` aggregated to `depth`, members by name.
fn cycle_groups(g: &Graph, depth: usize) -> Vec<Vec<String>> {
    let view = aggregate(g, &Cut::at_depth(g, depth));
    let names: HashMap<NodeId, &str> = view.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
    let name = |id: &NodeId| names.get(id).map(|n| n.to_string());
    find_sccs(&view)
        .iter()
        .map(|s| s.node_ids.iter().filter_map(name).collect())
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use svelo_engine::core::{Edge, Node, NodeKind, Ref};

    /// app/a.rs ↔ core/b.rs: one cycle between `app` and `core`.
    pub(crate) fn graph() -> Graph {
        let node = |id: u32, name: &str, kind, parent: Option<u32>| Node {
            id: NodeId(id),
            name: name.into(),
            kind,
            parent: parent.map(NodeId),
            lang: None,
        };
        let edge = |from: u32, to: u32| Edge {
            from: NodeId(from),
            to: NodeId(to),
            refs: vec![Ref {
                file: "f".into(),
                line: 1,
                raw: "use".into(),
            }],
            count: Some(1),
        };
        Graph {
            schema_version: 1,
            root: ".".into(),
            nodes: vec![
                node(0, "app", NodeKind::Module, None),
                node(1, "app/a.rs", NodeKind::File, Some(0)),
                node(2, "core", NodeKind::Module, None),
                node(3, "core/b.rs", NodeKind::File, Some(2)),
            ],
            edges: vec![edge(1, 3), edge(3, 1)],
            semantic: None,
            review_kpis: None,
        }
    }

    pub(crate) fn cut(from: &str, to: &str) -> SimOp {
        SimOp::CutEdge {
            from: from.into(),
            to: to.into(),
        }
    }

    #[test]
    fn without_ops_the_analysis_is_shown() {
        let mut s = Simulation::default();
        assert!(s.apply(&graph(), &Config::default()).is_none());
        assert!(s.delta.is_none() && s.cycles.is_none() && s.error.is_none());
    }

    #[test]
    fn a_confirmed_cut_resolves_the_cycle() {
        let (g, mut s) = (graph(), Simulation::default());
        s.pending = vec![cut("core", "app")];
        assert!(s.confirm(&g));
        assert!(s.pending.is_empty());
        let after = s.apply(&g, &Config::default()).expect("simulated");
        assert_eq!(after.edges.len(), 1);
        let d = s.delta.as_ref().expect("delta");
        assert_eq!((d.scc_count_before, d.scc_count_after), (1, 0));
        assert_eq!(s.cycles.as_deref(), Some(&[][..]));
    }

    #[test]
    fn an_op_that_does_not_apply_is_dropped_with_the_reason() {
        let (g, mut s) = (graph(), Simulation::default());
        s.pending = vec![cut("core", "nowhere")];
        assert!(!s.confirm(&g));
        assert!(s.ops.is_empty());
        assert!(s.error.as_deref().is_some_and(|e| e.contains("nowhere")));
    }

    /// A repair plan's cuts are confirmed together or not at all.
    #[test]
    fn a_plan_is_confirmed_all_or_nothing() {
        let (g, mut s) = (graph(), Simulation::default());
        s.pending = vec![cut("core", "app"), cut("app", "nowhere")];
        assert!(!s.confirm(&g));
        assert!(s.ops.is_empty() && s.pending.is_empty());
        s.pending = vec![cut("core", "app"), cut("app", "core")];
        assert!(s.confirm(&g));
        assert_eq!(s.ops.len(), 2);
    }

    /// Ops kept from an older analysis that no longer apply: the original
    /// graph stays shown, the ops are kept, the error says why.
    #[test]
    fn stale_ops_leave_the_original_graph() {
        let mut s = Simulation {
            ops: vec![cut("gone", "app")],
            ..Default::default()
        };
        assert!(s.apply(&graph(), &Config::default()).is_none());
        assert_eq!(s.ops.len(), 1);
        assert!(s.error.is_some());
    }

    /// app ↔ core has two edges; cutting either breaks the one cycle.
    #[test]
    fn cut_hints_break_the_selected_group() {
        let g = graph();
        let members = ["app".to_string(), "core".to_string()];
        let hints = cut_hints(&g, 0, &members);
        assert_eq!(hints.len(), 2, "{hints:?}");
        for h in &hints {
            assert_eq!((h.broken, h.sampled, h.refs), (1, 1, 1), "{h:?}");
        }
        let ends: Vec<(&str, &str)> = hints
            .iter()
            .map(|h| (h.from.as_str(), h.to.as_str()))
            .collect();
        assert!(ends.contains(&("app", "core")) && ends.contains(&("core", "app")));
        assert!(
            cut_hints(&g, 0, &["app".to_string()]).is_empty(),
            "no such group"
        );
    }

    /// The export is the frozen SimOp JSON the CLI and web viewer read.
    #[test]
    fn export_is_the_simop_contract() {
        let s = Simulation {
            ops: vec![cut("core", "app")],
            ..Default::default()
        };
        let back: Vec<SimOp> = serde_json::from_str(&s.export()).expect("json");
        assert_eq!(back, s.ops);
        assert!(s.export().contains("\"cut_edge\""));
    }
}
