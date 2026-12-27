//! Rebuild the package tree and move Graph, Matrix and File views onto it
//! after simulated changes.

use std::rc::Rc;

use crate::documents::{self, with_store};
use crate::file_ui::FileState;
use crate::instances;
use crate::matrix_ui::MatrixState;
use crate::panes_ui;
use crate::tab_support;
use crate::tree::Tree;
use crate::ui::AppWindow;

use super::instance::Graph;
use super::sync;

/// The simulated changes changed: build the package tree again, move every
/// Graph onto it (keeping what is open and selected) and show it. Matrices
/// and File views are built again.
pub(super) fn resimulate(ui: &AppWindow) {
    documents::forget_active::<Rc<Tree>>();
    documents::forget_active::<instances::Instances<MatrixState>>();
    documents::forget_active::<instances::Instances<FileState>>();
    if let Some(analysis) = with_store(|s| s.active()?.analysis.clone()) {
        let data = analysis.loaded();
        let tree = tab_support::tree(&data);
        let groups = sync::cycle_groups(&data);
        instances::each(|s: &mut Graph| {
            s.g.retree(tree.clone());
            s.findings.retree(&tree);
            s.set_cycles(&groups);
        });
    }
    panes_ui::sync(ui);
}
