//! One Graph tab instance: its [`GraphState`], cycle findings, cuts, repair
//! plans and rendering into the Slint `PANES` model.

use std::rc::Rc;

use slint::{Model, VecModel};

use crate::instances::{self, Instance};
use crate::start_ui::timelapse;
use crate::state::GraphState;
use crate::tree::simulation::cut_hints;
use crate::ui::{AppWindow, CutItem, CycleItem, CyclePlans, GraphData};

/// One Graph instance: its state and the document's cycle findings on
/// its tree.
pub struct Graph {
    pub g: GraphState,
    pub(super) cycles: Vec<CycleItem>,
    /// Member names of each listed cycle.
    members: Vec<Vec<String>>,
    /// The cycle chosen in the explorer and the cuts that break it.
    pub(super) cycle: Option<usize>,
    pub(super) cuts: Vec<CutItem>,
    /// The repair plans for the chosen cycle.
    plans: CyclePlans,
    /// Imported quality findings on the tree.
    pub(super) findings: super::quality::Findings,
}

impl Graph {
    pub(super) fn new(
        g: GraphState,
        groups: &[Vec<String>],
        findings: super::quality::Findings,
    ) -> Self {
        let mut s = Graph {
            findings,
            g,
            cycles: Vec::new(),
            members: Vec::new(),
            cycle: None,
            cuts: Vec::new(),
            plans: CyclePlans::default(),
        };
        s.set_cycles(groups);
        s
    }

    pub(super) fn new_without_findings(g: GraphState, groups: &[Vec<String>]) -> Self {
        Self::new(g, groups, super::quality::Findings::default())
    }

    /// List `groups` as the cycles; drops the chosen one.
    pub(super) fn set_cycles(&mut self, groups: &[Vec<String>]) {
        let entries = self.g.cycles(groups);
        self.members = entries.iter().map(|c| c.members.clone()).collect();
        self.cycles = entries
            .into_iter()
            .map(|c| CycleItem {
                first_node: c.first_node as i32,
                label: c.label.into(),
                size: c.size as i32,
            })
            .collect();
        self.cycle = None;
        self.cuts.clear();
        self.plans = CyclePlans::default();
    }

    /// Choose listed cycle `i` and find the cuts that break it in the
    /// shown graph aggregated to `depth`.
    pub(super) fn choose_cycle(&mut self, i: usize, depth: usize) {
        let Some(members) = self.members.get(i) else {
            return;
        };
        self.cuts = cut_hints(&self.g.tree.full, depth, members)
            .into_iter()
            .map(|h| CutItem {
                from: h.from.into(),
                to: h.to.into(),
                broken: h.broken as i32,
                sampled: h.sampled as i32,
                refs: h.refs.min(i32::MAX as u64) as i32,
            })
            .collect();
        self.plans = super::simulation::cycle_plans(&self.g.tree.full, members);
        self.cycle = Some(i);
    }
}

thread_local! {
    /// Per pane: the data of the Graph it shows.
    static PANES: Rc<VecModel<GraphData>> = Rc::new(VecModel::default());
}

pub(super) fn panes_model() -> Rc<VecModel<GraphData>> {
    PANES.with(Clone::clone)
}

impl Instance for Graph {
    fn show(&mut self, ui: &AppWindow, pane: usize, id: u32) {
        if self.g.explorer_tab == 3 {
            super::clusters::ensure_loaded(ui);
        }
        let old = PANES.with(|m| m.row_data(pane)).unwrap_or_default();
        let replay = timelapse::with_active_graph_replay(self.g.display, self.g.mode, |rg| {
            let empty_cuts: &[CutItem] = &[];
            let empty_plans = CyclePlans::default();
            let empty_findings = super::quality::Findings::default();
            let cycles = super::data::Cycles {
                list: &rg.cycles,
                chosen: None,
                cuts: empty_cuts,
                plans: &empty_plans,
            };
            super::data::graph_data(ui, &rg.state, &empty_findings, cycles, id, &old)
        });
        if let Some(row) = replay {
            PANES.with(|m| instances::set_row(m, pane, row));
            return;
        }
        let cycles = super::data::Cycles {
            list: &self.cycles,
            chosen: self.cycle,
            cuts: &self.cuts,
            plans: &self.plans,
        };
        let row = super::data::graph_data(ui, &self.g, &self.findings, cycles, id, &old);
        PANES.with(|m| instances::set_row(m, pane, row));
    }
}
