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
use crate::tab_support::Texts;
use crate::ui::{
    AppWindow, DatabaseData, DbModel, DomainData, DomainViewModel, HeaderTelemetry, RuntimeData,
    RuntimeModel, ScreensData, ScreensModel, SecurityData, SecurityModel, ServicesData,
    ServicesModel,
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

/// Build compact header telemetry from `data` without visiting Start.
/// Unmeasured or non-finite values stay empty / `false` (ADR 0003).
fn push_telemetry(ui: &AppWindow, data: &Loaded) {
    let locale = Texts::of(ui).locale();
    let summary = &data.run.report.summary;
    let kpis = data
        .run
        .graph
        .review_kpis
        .as_ref()
        .or(data.run.report.review_kpis.as_ref());

    let score = kpis
        .and_then(|k| k.health.as_ref())
        .and_then(|h| h.score)
        .filter(|v| v.is_finite())
        .map_or_else(String::new, |v| locale.dec(v, 1));
    let decoupling = kpis
        .and_then(|k| k.decoupling_level.as_ref())
        .map(|d| d.dl)
        .filter(|v| v.is_finite())
        .map_or_else(String::new, |v| locale.pct(v * 100.0, 1));
    let loc = kpis
        .and_then(|k| k.debt.as_ref())
        .map(|d| d.loc)
        .filter(|&n| n > 0)
        .map_or_else(String::new, |n| locale.count(n));

    let cycles_known = summary.nodes > 0;
    let cycles = if cycles_known {
        i32::try_from(summary.sccs).unwrap_or(i32::MAX)
    } else {
        0
    };
    let measured = cycles_known || !score.is_empty() || !decoupling.is_empty() || !loc.is_empty();

    ui.set_telemetry(HeaderTelemetry {
        measured,
        score: score.into(),
        decoupling: decoupling.into(),
        cycles,
        cycles_known,
        loc: loc.into(),
    });
}

pub(super) fn reset_empty(ui: &AppWindow) {
    LazyTabs::reset_hidden(ui, &Layout::default());
    ui.set_telemetry(HeaderTelemetry::default());
}

pub(super) fn restore_view(ui: &AppWindow) {
    workspace::restore_view(ui);
}

pub(super) fn graph_view_state(layout: &Layout) -> (i32, i32) {
    workspace::graph_view_state(layout)
}

pub(super) fn show_tabs(ui: &AppWindow, key: (DocId, u64), data: &Loaded) {
    reset_shown();
    push_telemetry(ui, data);
    let layout = panes_ui::layout();
    LazyTabs::reset_hidden(ui, &layout);
    LazyTabs::show_visible(ui, key, &layout, data);
    workspace::show(ui);
}
