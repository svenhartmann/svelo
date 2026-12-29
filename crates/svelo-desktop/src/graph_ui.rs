//! Graph view: tree, network and dependency displays. A document can show
//! several Graphs; each tab has its own [`Graph`] (`instances`), all
//! share the document's package tree.

mod actions;
pub mod clusters;
mod clusters_alignment;
#[cfg(test)]
#[path = "graph_ui/clusters_tests.rs"]
mod clusters_tests;
mod data;
mod deps;
mod explorer;
mod export;
mod findings_loader;
mod insights;
mod instance;
mod nav;
mod quality;
mod resimulate;
mod review;
mod search;
pub mod simulation;
mod sync;

use std::rc::Rc;

use crate::documents;
use crate::instances;
use crate::navigation_bridge;
use crate::panes_ui;
use crate::start_ui::timelapse_ui;
use crate::state::marks::Marks;
use crate::tree::{EdgeMode, Tree};
use crate::ui::AppWindow;

pub use export::export;
pub use instance::Graph;

/// Register the Graph view's callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    ui.set_graph_panes(instance::panes_model().into());
    panes_ui::on_sync("graph", sync::sync);
    nav::wire(ui);
    actions::wire(ui);
    navigation_bridge::on_graph(mark, node_named);
    search::wire(ui);
}

/// After the active document's analysis is there or it is shown again:
/// the header search's hits (the Graphs follow `panes_ui::sync`) and the
/// review insights.
pub fn show(ui: &AppWindow) {
    timelapse_ui::sync_for_active(ui);
    search::push_hits(ui);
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
    use super::explorer::state_action;
    use super::nav::{edge_mode, marks, node_of_row};
    use super::*;
    use crate::state::{self, GraphState};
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
