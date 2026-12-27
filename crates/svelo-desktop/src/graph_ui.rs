//! Graph view: tree, network and dependency displays. A document can show
//! several Graphs; each tab has its own [`Graph`] (`instances`), all
//! share the document's package tree.

pub mod clusters;
#[cfg(test)]
#[path = "graph_ui/clusters_tests.rs"]
mod clusters_tests;
mod data;
mod deps;
mod insights;
mod quality;
mod review;
pub mod simulation;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use slint::{ComponentHandle, Model, SharedString, VecModel};

use crate::context::{Analysis, Loaded};
use crate::deferred::{Coalesce, TYPING};
use crate::documents::{self, with_store};
use crate::export::{Diagram, GraphInput};
use crate::file_ui::FileState;
use crate::follow::{self, Nav};
use crate::follow_ui;
use crate::instances::{self, Instance};
use crate::matrix_ui::MatrixState;
use crate::panes::Layout;
use crate::panes_ui;
use crate::state::marks::Marks;
use crate::state::{self, GraphState};
use crate::tab_support::{self, index, with_ui};
use crate::tree::simulation::cut_hints;
use crate::tree::{EdgeMode, Sort, Tree};
use crate::ui::*;
use crate::view_export;

/// One Graph instance: its state and the document's cycle findings on
/// its tree.
pub struct Graph {
    pub g: GraphState,
    cycles: Vec<CycleItem>,
    /// Member names of each listed cycle.
    members: Vec<Vec<String>>,
    /// The cycle chosen in the explorer and the cuts that break it.
    cycle: Option<usize>,
    cuts: Vec<CutItem>,
    /// The repair plans for the chosen cycle.
    plans: CyclePlans,
    /// Imported quality findings on the tree.
    findings: quality::Findings,
}

impl Graph {
    fn new(g: GraphState, groups: &[Vec<String>], findings: quality::Findings) -> Self {
        let mut s = Graph {
            findings,
            g,
            cycles: Vec::new(),
            members: Vec::new(),
            cycle: None,
            cuts: Vec::new(),
            plans: CyclePlans::default(),
        };
        s.set_cycles(groups);
        s
    }

    /// List `groups` as the cycles; drops the chosen one.
    fn set_cycles(&mut self, groups: &[Vec<String>]) {
        let entries = self.g.cycles(groups);
        self.members = entries.iter().map(|c| c.members.clone()).collect();
        self.cycles = entries
            .into_iter()
            .map(|c| CycleItem {
                first_node: c.first_node as i32,
                label: c.label.into(),
                size: c.size as i32,
            })
            .collect();
        self.cycle = None;
        self.cuts.clear();
        self.plans = CyclePlans::default();
    }

    /// Choose listed cycle `i` and find the cuts that break it in the
    /// shown graph aggregated to `depth`.
    fn choose_cycle(&mut self, i: usize, depth: usize) {
        let Some(members) = self.members.get(i) else {
            return;
        };
        self.cuts = cut_hints(&self.g.tree.full, depth, members)
            .into_iter()
            .map(|h| CutItem {
                from: h.from.into(),
                to: h.to.into(),
                broken: h.broken as i32,
                sampled: h.sampled as i32,
                refs: h.refs.min(i32::MAX as u64) as i32,
            })
            .collect();
        self.plans = simulation::cycle_plans(&self.g.tree.full, members);
        self.cycle = Some(i);
    }
}

thread_local! {
    /// Per pane: the data of the Graph it shows.
    static PANES: Rc<VecModel<GraphData>> = Rc::new(VecModel::default());
    /// The header search field's text. The field belongs to the window, not
    /// to a document; a switch searches the new document for it.
    static SEARCH: RefCell<SharedString> = RefCell::default();
}

impl Instance for Graph {
    fn show(&mut self, ui: &AppWindow, pane: usize, id: u32) {
        if self.g.explorer_tab == 3 {
            clusters::ensure_loaded(ui);
        }
        let old = PANES.with(|m| m.row_data(pane)).unwrap_or_default();
        let replay = crate::start_ui::timelapse::with_active_graph_replay(
            self.g.display,
            self.g.mode,
            |rg| {
                let empty_cuts: &[CutItem] = &[];
                let empty_plans = CyclePlans::default();
                let empty_findings = quality::Findings::default();
                let cycles = data::Cycles {
                    list: &rg.cycles,
                    chosen: None,
                    cuts: empty_cuts,
                    plans: &empty_plans,
                };
                data::graph_data(ui, &rg.state, &empty_findings, cycles, id, &old)
            },
        );
        if let Some(row) = replay {
            PANES.with(|m| instances::set_row(m, pane, row));
            return;
        }
        let cycles = data::Cycles {
            list: &self.cycles,
            chosen: self.cycle,
            cuts: &self.cuts,
            plans: &self.plans,
        };
        let row = data::graph_data(ui, &self.g, &self.findings, cycles, id, &old);
        PANES.with(|m| instances::set_row(m, pane, row));
    }
}

fn node_of_row(g: &GraphState, r: i32) -> Option<usize> {
    index(r).and_then(|r| g.view.rows.get(r)).map(|r| r.node)
}

/// Change Graph `id` with `f` and show it; its tab follows a new scope or
/// display.
fn act(ui: &AppWindow, id: i32, f: impl FnOnce(&mut GraphState)) {
    let Some(id) = index(id).and_then(|i| u32::try_from(i).ok()) else {
        return;
    };
    let layout = panes_ui::layout();
    let result = instances::update(ui, &layout, id, |s: &mut Graph| {
        let before = (s.g.scope, s.g.display);
        let was = marks(&s.g);
        f(&mut s.g);
        let navs = follow::navs(&s.g.tree, &was, &marks(&s.g));
        let name = |n: usize| s.g.tree.nodes[n].name.clone();
        let changed =
            ((s.g.scope, s.g.display) != before).then(|| (s.g.scope.map(name), s.g.display));
        (changed, navs)
    });
    let Some((changed, navs)) = result else {
        return;
    };
    if let Some((node, display)) = changed {
        panes_ui::describe(ui, id, node, display);
    }
    follow_ui::navigated(ui, id, navs);
}

fn marks(g: &GraphState) -> follow::Marks {
    follow::Marks {
        scope: g.scope,
        open: g.expanded.clone(),
        selected: g.selected,
    }
}

/// "Follow left": do in Graph `id` what the left pane did.
fn follow_nav(ui: &AppWindow, id: u32, nav: &Nav) {
    act(ui, id as i32, |g| {
        let tree = g.tree.clone();
        let node = |name: &str| instances::node_named(&tree, name);
        let nodes = |names: &[String]| names.iter().filter_map(|n| node(n)).collect::<Vec<_>>();
        match nav {
            Nav::Scope(None) => g.reset(),
            Nav::Scope(Some(name)) => {
                if let Some(n) = node(name) {
                    g.open(n);
                }
            }
            Nav::Expand { open, close } => g.set_open(&nodes(open), &nodes(close)),
            Nav::Select(name) => {
                if let Some(n) = node(name) {
                    g.reveal(n);
                }
            }
        }
    });
}

/// A Graph callback with the instance id and one argument.
fn on<A: 'static>(
    ui: &AppWindow,
    f: impl Fn(&mut GraphState, A) + 'static,
) -> impl Fn(i32, A) + 'static {
    let w = ui.as_weak();
    move |id, a| {
        if let Some(ui) = w.upgrade() {
            act(&ui, id, |g| f(g, a));
        }
    }
}

/// Register the Graph view's callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    ui.set_graph_panes(PANES.with(|m| m.clone()).into());
    panes_ui::on_reveal("graph", |ui, id, node| {
        act(ui, id as i32, |g| g.reveal(node));
    });
    panes_ui::on_sync("graph", sync);
    follow_ui::on_follow("graph", follow_nav);
    follow_ui::on_place("graph", |id| {
        instances::with(id, |s: &mut Graph| {
            follow::marks_place(&s.g.tree, &marks(&s.g))
        })
    });
    follow_ui::on_open("graph", |id| {
        instances::with(id, |s: &mut Graph| {
            follow::marks_open(&s.g.tree, &marks(&s.g))
        })
    });
    ui.on_select_row(link(ui, on(ui, |g, r: i32| g.select_row(index(r)))));
    let reveal = on(ui, |g, n: i32| g.reveal(index(n).unwrap_or(0)));
    ui.on_reveal(link(ui, reveal));
    ui.on_toggle_row(on(ui, |g, r: i32| g.toggle_row(index(r).unwrap_or(0))));
    let f = on(ui, |g, ()| g.expand_all());
    ui.on_expand_all(move |id| f(id, ()));
    let f = on(ui, |g, ()| g.collapse_all());
    ui.on_collapse_all(move |id| f(id, ()));
    let f = on(ui, |g, ()| g.reset());
    ui.on_reset_tree(move |id| f(id, ()));
    ui.on_open_node(on(ui, |g, n: i32| g.open(index(n).unwrap_or(0))));
    ui.on_open_row(on(ui, |g, r: i32| {
        if let Some(node) = node_of_row(g, r) {
            g.open(node);
        }
    }));
    ui.on_set_edge_mode(on(ui, |g, m: i32| g.mode = edge_mode(m)));
    ui.on_set_sort(on(ui, |g, by_deps: bool| {
        g.set_sort(if by_deps {
            Sort::Connections
        } else {
            Sort::Alphabetical
        });
    }));
    ui.on_set_display(on(ui, |g, d: i32| g.display = d));
    ui.on_set_explorer_tab(on(ui, |g, t: i32| g.explorer_tab = t));
    let w = ui.as_weak();
    ui.on_graph_action(move |id, action, arg| {
        let (Some(ui), Ok(id)) = (w.upgrade(), u32::try_from(id)) else {
            return;
        };
        if insights_action(&ui, id, &action, &arg) {
            return;
        }
        if let Some(f) = state_action(&action, &arg) {
            instances::update(&ui, &panes_ui::layout(), id, |s: &mut Graph| f(&mut s.g));
            return;
        }
        if action == "cycle" {
            let depth =
                with_store(|s| Some(s.active()?.analysis.as_ref()?.run.config.modules.depth));
            let (Ok(i), Some(depth)) = (arg.parse::<usize>(), depth) else {
                return;
            };
            instances::update(&ui, &panes_ui::layout(), id, |s: &mut Graph| {
                s.choose_cycle(i, depth as usize)
            });
            return;
        }
        let proposed = instances::with(id, |s: &mut Graph| {
            simulation::proposal(&s.g, &action, &arg)
        });
        if simulation::act(&ui, &action, &arg, proposed.unwrap_or_default()) {
            resimulate(&ui);
        } else {
            panes_ui::sync(&ui);
        }
    });
    crate::navigation_bridge::on_graph(mark, node_named);
    wire_search(ui);
}

/// A selection callback: after `f`, the Graph's selected node is revealed
/// in the pane beside it.
fn link(ui: &AppWindow, f: impl Fn(i32, i32) + 'static) -> impl Fn(i32, i32) + 'static {
    let w = ui.as_weak();
    move |id, arg| {
        f(id, arg);
        let Some(ui) = w.upgrade() else { return };
        let Ok(tab) = u32::try_from(id) else { return };
        if let Some(node) = instances::with(tab, |s: &mut Graph| s.g.selected).flatten() {
            panes_ui::link_from(&ui, tab, node);
        }
    }
}

fn wire_search(ui: &AppWindow) {
    let search = with_ui(ui, |ui, q: SharedString| {
        SEARCH.set(q);
        // Every Graph shows the hits in its explorer's first tab.
        instances::each(|s: &mut Graph| s.g.explorer_tab = 0);
        panes_ui::sync(ui);
        push_hits(ui);
    });
    let search = Coalesce::debounce(TYPING, search);
    ui.on_search(search.callback());
    ui.on_reveal_hit(with_ui(ui, move |ui, n: i32| {
        // Enter right after typing: the first hit of the text as typed,
        // not of the search before the pause.
        let n = if search.flush() {
            ui.get_hits().row_data(0).map(|h| h.node)
        } else {
            Some(n)
        };
        if let Some(n) = n.and_then(index) {
            panes_ui::reveal(ui, n);
        }
    }));
}

/// Hits of the header search in the active document.
fn push_hits(ui: &AppWindow) {
    let q = SEARCH.with_borrow(Clone::clone);
    let hits = documents::with_active_state(|t: &mut Rc<Tree>| {
        state::search(t, &q, 300)
            .into_iter()
            .map(|h| Hit {
                node: h.node as i32,
                label: h.label.into(),
                scope: h.scope.into(),
            })
            .collect::<Vec<_>>()
    });
    ui.set_searching(!q.trim().is_empty());
    ui.set_hits(tab_support::model(hits.unwrap_or_default()));
}

fn edge_mode(m: i32) -> EdgeMode {
    match m {
        0 => EdgeMode::Incoming,
        1 => EdgeMode::Outgoing,
        2 => EdgeMode::Both,
        4 => EdgeMode::Cycles,
        _ => EdgeMode::All,
    }
}

thread_local! {
    /// The analysis whose quality findings a worker is reading.
    static LOADING: RefCell<Option<Arc<Analysis>>> = const { RefCell::new(None) };
}

/// Read the quality report for Graphs still without one on a worker, so the
/// UI thread never waits on the file. A result for another document or a
/// newer analysis is dropped; the next sync asks again if still missing.
fn request_findings(ui: &AppWindow, analysis: Arc<Analysis>) {
    let mut missing = false;
    instances::each(|s: &mut Graph| missing |= !s.findings.loaded());
    let busy = LOADING.with_borrow(|l| l.as_ref().is_some_and(|a| Arc::ptr_eq(a, &analysis)));
    if !missing || busy {
        return;
    }
    LOADING.with_borrow_mut(|l| *l = Some(analysis.clone()));
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let run = &analysis.run;
        let report = svelo_engine::read_quality_findings(
            &analysis.root,
            &run.config,
            (&run.graph, &run.source_names),
        );
        let _ = weak.upgrade_in_event_loop(move |ui| {
            LOADING.with_borrow_mut(|l| {
                if l.as_ref().is_some_and(|a| Arc::ptr_eq(a, &analysis)) {
                    *l = None;
                }
            });
            let current = with_store(|s| s.active()?.analysis.clone());
            if !current.is_some_and(|a| Arc::ptr_eq(&a, &analysis)) {
                return;
            }
            instances::each(|s: &mut Graph| {
                if !s.findings.loaded() {
                    s.findings = quality::Findings::new(report.clone(), &s.g.tree);
                }
            });
            panes_ui::sync(&ui);
        });
    });
}

/// Build, drop and show the active document's Graphs for `layout`.
fn sync(ui: &AppWindow, layout: &Layout) -> Vec<u32> {
    let Some(analysis) = with_store(|s| s.active()?.analysis.clone()) else {
        return Vec::new();
    };
    let data = analysis.loaded();
    let tree = tab_support::tree(&data);
    let run = data.run;
    let groups = cycle_groups(&data);
    let gone = instances::sync(ui, layout, "graph", &tree, |tab, node| {
        let mut g = GraphState::with_review(
            tree.clone(),
            data.sources.clone(),
            run.config.review.entry_points.clone(),
        );
        g.display = tab.display;
        if let Some(n) = node {
            g.open(n);
        }
        let findings = quality::Findings::default();
        Some(Graph::new(g, &groups, findings))
    });
    request_findings(ui, analysis);
    gone
}

type StateAction = Box<dyn FnOnce(&mut GraphState)>;

/// Actions on the Graph's own state: Explorer → Review, a dependency card's explanation.
fn state_action(action: &str, arg: &str) -> Option<StateAction> {
    match action {
        "review-orphans" => Some(Box::new(|g| {
            g.review_orphans = !g.review_orphans;
            g.review_limit = state::REVIEW_PAGE;
        })),
        "review-more" => Some(Box::new(|g| g.review_limit += state::REVIEW_PAGE)),
        "dep-explain" => {
            let arg = arg.to_string();
            Some(Box::new(move |g| deps::toggle(g, &arg)))
        }
        _ => None,
    }
}

/// Explorer → Review → "Change coupling & ownership" and Explorer → Clusters.
fn insights_action(ui: &AppWindow, id: u32, action: &str, name: &str) -> bool {
    if clusters::handle_action(ui, action, name) {
        return true;
    }
    match action {
        "review-insights" => insights::toggle(ui),
        "review-reveal" | "clusters-reveal" => {
            let tree = documents::with_active_state(|t: &mut Rc<Tree>| t.clone());
            if let Some(n) = tree.and_then(|t| instances::node_named(&t, name)) {
                act(ui, id as i32, |g| g.reveal(n));
            }
        }
        "review-open-file" => {
            if let Some(root) = with_store(|s| s.active().map(|d| d.root.clone()))
                && let Err(err) = crate::editor::open(&root, name, 1)
            {
                ui.set_notice_kind(16);
                ui.set_notice(err.into());
            }
        }
        _ => return false,
    }
    true
}

/// The cycle groups the Graphs list: the simulated graph's while there
/// are simulated changes, else the report's findings.
fn cycle_groups(data: &Loaded) -> Vec<Vec<String>> {
    documents::with_active_state(|s: &mut simulation::Simulation| s.cycles.clone())
        .flatten()
        .unwrap_or_else(|| state::cycle_groups(&data.run.report.findings))
}

/// The simulated changes changed: build the package tree again, move every
/// Graph onto it (keeping what is open and selected) and show it. Matrices
/// and File views are built again.
fn resimulate(ui: &AppWindow) {
    documents::forget_active::<Rc<Tree>>();
    documents::forget_active::<instances::Instances<MatrixState>>();
    documents::forget_active::<instances::Instances<FileState>>();
    if let Some(analysis) = with_store(|s| s.active()?.analysis.clone()) {
        let data = analysis.loaded();
        let tree = tab_support::tree(&data);
        let groups = cycle_groups(&data);
        instances::each(|s: &mut Graph| {
            s.g.retree(tree.clone());
            s.findings.retree(&tree);
            s.set_cycles(&groups);
        });
    }
    panes_ui::sync(ui);
}

/// Graph `id` as the export's input with its display settings, and its
/// tree display for the SVG (the web exports SVG from Graph → Tree only).
pub fn export(ui: &AppWindow, id: u32) -> Option<(GraphInput, Option<Diagram>)> {
    let project = ui.get_project().to_string();
    let search = SEARCH.with_borrow(|s| s.to_string());
    instances::with(id, |s: &mut Graph| {
        let g = &s.g;
        let selected = g.selected_row();
        let shown: Vec<usize> = g.view.shown(selected, g.mode).iter().map(|s| s.0).collect();
        let mut input = view_export::tree_input(&g.tree, &g.view, &shown, |_| true);
        input.project = project;
        let reference = g.selected.map(|n| g.tree.nodes[n].name.clone());
        input.filters = view_export::graph_filters(g.display, g.mode, reference, &search);
        let diagram =
            (g.display == 0).then(|| view_export::tree_diagram(&g.tree, &g.view, selected, g.mode));
        (input, diagram)
    })
}

/// After the active document's analysis is there or it is shown again:
/// the header search's hits (the Graphs follow `panes_ui::sync`) and the
/// review insights.
pub fn show(ui: &AppWindow) {
    crate::start_ui::timelapse_ui::sync_for_active(ui);
    push_hits(ui);
    insights::show(ui);
}

/// Mark `files` (with their packages) and the dependencies `pairs`, by
/// node name, in every Graph of the active document, on the tree display
/// with all dependencies; empty names clear the marks.
pub fn mark(ui: &AppWindow, files: &[String], pairs: &[(String, String)]) {
    instances::each(|s: &mut Graph| {
        s.g.marks = Marks::new(&s.g.tree, files, pairs);
        if !files.is_empty() {
            s.g.display = 0;
            s.g.mode = EdgeMode::All;
        }
    });
    panes_ui::sync(ui);
}

/// The tree node named `name` in the active document.
pub fn node_named(name: &str) -> Option<usize> {
    documents::with_active_state(|t: &mut Rc<Tree>| instances::node_named(t, name)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashSet};
    use std::path::Path;
    use svelo_engine::core::{Edge, Graph as CoreGraph, Node, NodeId, NodeKind, Ref};

    fn sample_cycle_graph() -> CoreGraph {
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
        CoreGraph {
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

    #[test]
    fn edge_mode_maps_ui_codes_and_defaults_to_all() {
        assert_eq!(edge_mode(0), EdgeMode::Incoming);
        assert_eq!(edge_mode(1), EdgeMode::Outgoing);
        assert_eq!(edge_mode(2), EdgeMode::Both);
        assert_eq!(edge_mode(3), EdgeMode::All);
        assert_eq!(edge_mode(4), EdgeMode::Cycles);
        assert_eq!(edge_mode(-1), EdgeMode::All);
    }

    #[test]
    fn state_action_updates_review_and_rejects_unknown() {
        let mut g = GraphState::new(Tree::from_graph(&sample_cycle_graph()));
        let initial_limit = g.review_limit;
        assert!(!g.review_orphans);

        let more = state_action("review-more", "").expect("review-more action");
        more(&mut g);
        assert_eq!(g.review_limit, initial_limit + state::REVIEW_PAGE);

        let toggle = state_action("review-orphans", "").expect("review-orphans action");
        toggle(&mut g);
        assert!(g.review_orphans);
        assert_eq!(g.review_limit, state::REVIEW_PAGE);

        assert!(state_action("dep-explain", "app->core").is_some());
        assert!(state_action("unknown-action", "").is_none());
    }

    #[test]
    fn node_of_row_and_marks_reflect_graph_state() {
        let mut g = GraphState::new(Tree::from_graph(&sample_cycle_graph()));
        let first = node_of_row(&g, 0).expect("row 0 exists");
        assert_eq!(node_of_row(&g, -1), None);
        assert_eq!(node_of_row(&g, 999), None);

        g.select_row(Some(0));
        let m = marks(&g);
        assert_eq!(m.scope, None);
        assert_eq!(m.selected, Some(first));
    }

    #[test]
    fn graph_choose_cycle_populates_cuts_and_resets_on_set_cycles() {
        let g = GraphState::new(Tree::from_graph(&sample_cycle_graph()));
        let groups = vec![vec!["app".into(), "core".into()]];
        let mut graph = Graph::new(g, &groups, quality::Findings::default());
        assert_eq!(graph.cycles.len(), 1);
        assert_eq!(graph.cycle, None);

        graph.choose_cycle(99, 1);
        assert_eq!(graph.cycle, None);

        graph.choose_cycle(0, 0);
        assert_eq!(graph.cycle, Some(0));
        assert!(!graph.cuts.is_empty());

        graph.set_cycles(&groups);
        assert_eq!(graph.cycle, None);
        assert!(graph.cuts.is_empty());
    }

    #[test]
    fn graph_ui_and_extracted_submodules_keep_non_child_fan_out_below_twelve() {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let loaded = svelo_engine::load_config(None, crate_dir).expect("desktop config");
        let run = svelo_engine::analyze_run_quiet(crate_dir, &loaded, svelo_engine::Level::File)
            .expect("file graph");
        let nodes: BTreeMap<_, _> = run.graph.nodes.iter().map(|n| (n.id, n)).collect();
        let mut out: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
        for edge in &run.graph.edges {
            let (Some(from), Some(to)) = (nodes.get(&edge.from), nodes.get(&edge.to)) else {
                continue;
            };
            if from.id == to.id || from.kind != NodeKind::File || to.kind != NodeKind::File {
                continue;
            }
            let prefix = format!("{}/", from.name.trim_end_matches(".rs"));
            let is_test = to.name.ends_with("_tests.rs")
                || to.name.ends_with("_check.rs")
                || to.name.contains("/tests/");
            if !to.name.starts_with(&prefix) && !is_test {
                out.entry(from.name.as_str()).or_default().insert(&to.name);
            }
        }
        let targets: Vec<&str> = run
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::File)
            .map(|n| n.name.as_str())
            .filter(|p| {
                let rel = p.strip_prefix("src/").unwrap_or(p);
                (rel == "graph_ui.rs" || rel.starts_with("graph_ui/"))
                    && !rel.ends_with("_tests.rs")
                    && rel != "graph_ui/data.rs"
            })
            .collect();
        assert!(!targets.is_empty(), "expected graph_ui files in graph");
        for file in targets {
            let rel = file.strip_prefix("src/").unwrap_or(file);
            let extra = usize::from(
                std::fs::read_to_string(crate_dir.join("src").join(rel))
                    .unwrap_or_default()
                    .contains("svelo_engine"),
            );
            let fan_out = out.get(file).map_or(0, HashSet::len) + extra;
            assert!(
                fan_out < 12,
                "{file} non-child fan_out={fan_out} must be < 12"
            );
        }
    }
}
