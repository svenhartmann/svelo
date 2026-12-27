//! Export snapshot and SVG tree diagram input for a Graph tab.

use crate::export::{Diagram, GraphInput};
use crate::instances;
use crate::ui::AppWindow;
use crate::view_export;

use super::instance::Graph;

/// Graph `id` as the export's input with its display settings, and its
/// tree display for the SVG (the web exports SVG from Graph → Tree only).
pub fn export(ui: &AppWindow, id: u32) -> Option<(GraphInput, Option<Diagram>)> {
    let project = ui.get_project().to_string();
    let search = super::search::query();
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
