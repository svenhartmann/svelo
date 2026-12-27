//! Background worker that loads imported quality findings for active Graphs.

use std::cell::RefCell;
use std::sync::Arc;

use slint::ComponentHandle;

use crate::context::Analysis;
use crate::documents::with_store;
use crate::instances;
use crate::panes_ui;
use crate::ui::AppWindow;

use super::instance::Graph;
use super::quality;

thread_local! {
    /// The analysis whose quality findings a worker is reading.
    static LOADING: RefCell<Option<Arc<Analysis>>> = const { RefCell::new(None) };
}

/// Read the quality report for Graphs still without one on a worker, so the
/// UI thread never waits on the file. A result for another document or a
/// newer analysis is dropped; the next sync asks again if still missing.
pub(super) fn request(ui: &AppWindow, analysis: Arc<Analysis>) {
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
