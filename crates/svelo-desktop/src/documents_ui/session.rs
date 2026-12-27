//! Recent projects, open-document session, and per-project view persistence for
//! `documents_ui`.

use std::path::{Path, PathBuf};

use crate::documents::{self, DocId, Store, with_store};
use crate::panes::Layout;
use crate::panes_ui;
use crate::settings::{self, ProjectView, Session};
use crate::settings_file;
use crate::tab_support::{model as vec_model, with_ui};
use crate::ui::{AppWindow, RecentItem};

/// Register settings save-error notices.
pub(super) fn wire_errors(ui: &AppWindow) {
    // Notice 2 reads "Could not save the changes: …" (`ui/app.slint`).
    settings_file::on_error(with_ui(ui, |ui, e: String| {
        ui.set_notice_kind(2);
        ui.set_notice(e.into());
    }));
}

/// A newly opened project shows the view it had when it was last open.
pub(super) fn seed_view(id: DocId, root: &Path) {
    let Some(view) = settings_file::get(|s| s.project(root).cloned()) else {
        return;
    };
    // A file written before panes has the Graph's display per project.
    let layout = view.layout.unwrap_or_else(|| {
        let mut l = Layout::single(&view.tab);
        l.panes[0].tabs[0].display = view.display;
        l
    });
    documents::set_state(id, layout);
}

/// The open documents as the session; a set is its file.
pub(super) fn session_of(s: &Store) -> Session {
    Session {
        documents: s.docs().iter().map(|d| d.entry().to_path_buf()).collect(),
        active: s.active_index().unwrap_or(0),
    }
}

/// Store the open documents as the session.
pub(super) fn record_session() {
    let session = with_store(|s| session_of(s));
    settings_file::update(|s| s.session = Some(session));
}

pub(super) fn add_recent(entry: &Path) {
    settings_file::edit(|s| s.add_recent(entry));
}

/// Show the recent projects in the menu and on the start screen.
pub fn push_recent(ui: &AppWindow) {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let items: Vec<RecentItem> = settings_file::get(|s| {
        s.recent
            .iter()
            .map(|p| {
                let (name, path) = settings::recent_label(p, home.as_deref());
                RecentItem {
                    name: name.into(),
                    path: path.into(),
                }
            })
            .collect()
    });
    ui.set_recent(vec_model(items));
}

/// Remember the active document's view as the project's last view in the
/// settings; `display` and `explorer_tab` are those of the Graph the view
/// bar shows (each Graph tab keeps its own, see `pane_store`).
pub fn save_view(_ui: &AppWindow) {
    let Some(root) = with_store(|s| s.active().map(|d| d.entry().to_path_buf())) else {
        return;
    };
    let layout = panes_ui::layout();
    let (display, explorer_tab) = super::tabs::graph_view_state(&layout);
    let view = ProjectView {
        tab: layout.focused().to_string(),
        display,
        explorer_tab,
        layout: Some(layout),
    };
    settings_file::edit(|s| s.set_project(&root, view));
}
