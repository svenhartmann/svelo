//! Top-level `graph_action` dispatch wiring for `graph_ui`.

use slint::ComponentHandle;

use crate::documents::with_store;
use crate::instances;
use crate::panes_ui;
use crate::ui::AppWindow;

use super::explorer;
use super::instance::Graph;
use super::resimulate;
use super::simulation;

/// Register `on_graph_action` dispatch for explorer, cycle and simulation actions.
pub(super) fn wire(ui: &AppWindow) {
    let w = ui.as_weak();
    ui.on_graph_action(move |id, action, arg| {
        let (Some(ui), Ok(id)) = (w.upgrade(), u32::try_from(id)) else {
            return;
        };
        if explorer::insights_action(&ui, id, &action, &arg) {
            return;
        }
        if let Some(f) = explorer::state_action(&action, &arg) {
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
            resimulate::resimulate(&ui);
        } else {
            panes_ui::sync(&ui);
        }
    });
}
