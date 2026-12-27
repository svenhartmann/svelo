//! Pane synchronisation and active cycle-group lookup for `graph_ui`.

use crate::context::Loaded;
use crate::documents::{self, with_store};
use crate::instances;
use crate::panes::Layout;
use crate::state::{self, GraphState};
use crate::tab_support;
use crate::ui::AppWindow;

use super::findings_loader;
use super::instance::Graph;
use super::simulation;

/// The cycle groups the Graphs list: the simulated graph's while there
/// are simulated changes, else the report's findings.
pub(super) fn cycle_groups(data: &Loaded) -> Vec<Vec<String>> {
    documents::with_active_state(|s: &mut simulation::Simulation| s.cycles.clone())
        .flatten()
        .unwrap_or_else(|| state::cycle_groups(&data.run.report.findings))
}

/// Build, drop and show the active document's Graphs for `layout`.
pub(super) fn sync(ui: &AppWindow, layout: &Layout) -> Vec<u32> {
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
        Some(Graph::new_without_findings(g, &groups))
    });
    findings_loader::request(ui, analysis);
    gone
}
