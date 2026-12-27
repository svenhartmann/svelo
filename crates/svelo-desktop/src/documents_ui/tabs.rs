//! On-demand activation and lifecycle dispatch for document tabs.

mod architecture;
mod system;
mod workspace;

use std::cell::RefCell;
use std::collections::HashSet;

use slint::ComponentHandle;

use crate::context::Loaded;
use crate::documents::{self, DocId, with_store};
use crate::panes::Layout;
use crate::panes_ui;
use crate::ui::{
    AppWindow, DatabaseData, DbModel, DomainData, DomainViewModel, RuntimeData, RuntimeModel,
    ScreensData, ScreensModel, SecurityData, SecurityModel, ServicesData, ServicesModel,
};

const LAZY_KINDS: &[(&str, &str)] = &[
    ("start", "start"),
    ("architecture", "architecture"),
    ("calls", "calls"),
    ("services", "services"),
    ("runtime", "runtime"),
    ("access", "access"),
    ("screens", "screens"),
    ("domain", "domain"),
    ("database", "database"),
    ("elasticsearch", "database"),
    ("quality", "quality"),
    ("security", "security"),
];

#[derive(Default)]
pub(super) struct LazyShown {
    doc: Option<(DocId, u64)>,
    kinds: HashSet<&'static str>,
}

thread_local! {
    pub(super) static LAZY_SHOWN: RefCell<LazyShown> = RefCell::default();
}

/// On-demand activation for single-instance view tabs so opening or switching a
/// document only builds the currently visible tab(s) instead of firing all 12
/// background workers at once.
pub(super) struct LazyTabs;

impl LazyTabs {
    pub(super) fn wire_tabs(ui: &AppWindow) {
        workspace::wire(ui);
        architecture::wire(ui);
        system::wire(ui);
        panes_ui::on_sync("lazy_tabs", Self::on_sync);
    }

    fn on_sync(ui: &AppWindow, layout: &Layout) -> Vec<u32> {
        let active = with_store(|s| {
            let d = s.active()?;
            Some((d.id, d.analysis.clone()?))
        });
        if let Some((id, analysis)) = active {
            let key = (id, documents::generation(id));
            Self::show_visible(ui, key, layout, &analysis.loaded());
        }
        Vec::new()
    }

    /// Claim the visible single-instance tab kinds not yet shown for `key`.
    /// Marking them before calling `*_ui::show` prevents re-entrancy into the
    /// active tab's `RefCell` when a tab's `push` updates the pane layout
    /// (for example `start_ui::memo::keep` calling `panes_ui::change`).
    pub(super) fn claim_visible(key: (DocId, u64), layout: &Layout) -> Vec<&'static str> {
        LAZY_SHOWN.with_borrow_mut(|s| {
            if s.doc != Some(key) {
                s.doc = Some(key);
                s.kinds.clear();
            }
            layout
                .panes
                .iter()
                .filter_map(|p| p.tabs.get(p.active).map(|t| t.kind.as_str()))
                .filter_map(|k| LAZY_KINDS.iter().find(|(a, _)| *a == k).map(|(_, c)| *c))
                .filter(|&canon| s.kinds.insert(canon))
                .collect()
        })
    }

    fn show_visible(ui: &AppWindow, key: (DocId, u64), layout: &Layout, data: &Loaded) {
        for kind in Self::claim_visible(key, layout) {
            Self::show_kind(ui, data, kind);
        }
    }

    fn show_kind(ui: &AppWindow, data: &Loaded, kind: &str) {
        if !architecture::show(ui, data, kind) {
            system::show(ui, data, kind);
        }
    }

    /// Clear sidebar-tooltip globals for hidden tabs on document switch so a
    /// previous document's empty-state hint never leaks before the tab opens.
    pub(super) fn reset_hidden(ui: &AppWindow, layout: &Layout) {
        let visible: Vec<&str> = layout
            .panes
            .iter()
            .filter_map(|p| p.tabs.get(p.active).map(|t| t.kind.as_str()))
            .collect();
        if !visible.contains(&"database") && !visible.contains(&"elasticsearch") {
            ui.global::<DatabaseData>().set_model(DbModel::default());
        }
        if !visible.contains(&"services") {
            ui.global::<ServicesData>()
                .set_model(ServicesModel::default());
        }
        if !visible.contains(&"runtime") {
            ui.global::<RuntimeData>()
                .set_model(RuntimeModel::default());
        }
        if !visible.contains(&"screens") {
            ui.global::<ScreensData>()
                .set_model(ScreensModel::default());
        }
        if !visible.contains(&"domain") {
            ui.global::<DomainData>()
                .set_model(DomainViewModel::default());
        }
        if !visible.contains(&"security") {
            ui.global::<SecurityData>()
                .set_model(SecurityModel::default());
        }
    }
}

pub(super) fn reset_shown() {
    LAZY_SHOWN.with_borrow_mut(|s| *s = LazyShown::default());
}

pub(super) fn reset_empty(ui: &AppWindow) {
    LazyTabs::reset_hidden(ui, &Layout::default());
}

pub(super) fn restore_view(ui: &AppWindow) {
    workspace::restore_view(ui);
}

pub(super) fn graph_view_state(layout: &Layout) -> (i32, i32) {
    workspace::graph_view_state(layout)
}

pub(super) fn show_tabs(ui: &AppWindow, key: (DocId, u64), data: &Loaded) {
    reset_shown();
    let layout = panes_ui::layout();
    LazyTabs::reset_hidden(ui, &layout);
    LazyTabs::show_visible(ui, key, &layout, data);
    workspace::show(ui);
}
