//! Multi-instance workspace views and pane chrome (Graph, Matrix, File, Export,
//! Follow, Panes) wired and refreshed by `documents_ui::tabs`.

use crate::export_ui;
use crate::file_ui;
use crate::follow_ui;
use crate::graph_ui;
use crate::instances;
use crate::matrix_ui;
use crate::panes::Layout;
use crate::panes_ui;
use crate::ui::AppWindow;

pub(super) fn wire(ui: &AppWindow) {
    graph_ui::wire(ui);
    matrix_ui::wire(ui);
    file_ui::wire(ui);
    export_ui::wire(ui);
    follow_ui::wire(ui);
    panes_ui::wire(ui);
}

pub(super) fn show(ui: &AppWindow) {
    // Graph, Matrix and File tabs: their instances for the layout.
    panes_ui::sync(ui);
    graph_ui::show(ui);
    ui.invoke_fit_views();
}

pub(super) fn restore_view(ui: &AppWindow) {
    panes_ui::push(ui);
}

/// Display and explorer tab of the Graph shown by `layout`.
pub(super) fn graph_view_state(layout: &Layout) -> (i32, i32) {
    let graph = layout
        .find("graph")
        .map(|(p, t)| layout.panes[p].tabs[t].id);
    graph
        .and_then(|id| {
            instances::with(id, |s: &mut graph_ui::Graph| {
                (s.g.display, s.g.explorer_tab)
            })
        })
        .unwrap_or_default()
}
