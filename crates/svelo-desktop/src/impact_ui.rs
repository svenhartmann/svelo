//! On-demand Cross-Layer Impact Inspector (`ui/impact_view.slint`) over the
//! UI-free [`crate::impact_state`]. Runs on a background worker thread with
//! generation-guarded cancellation (matching [`crate::compare_ui`]), supports
//! single projects and project sets, and opens as a split/on-demand tab rather
//! than a 14th top-level view-bar tab (ADR 0028).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::{ComponentHandle, SharedString};
use svelo_engine::core::{ImpactDirection, ImpactLayer, ImpactReport};

use crate::documents::{self, DocId, with_store};
use crate::export;
use crate::impact_state::{
    GapRow, ImpactState, LayerSection, NodeRow, build_gaps, build_sections, direction_from_index,
    direction_to_index, run_impact, target_for_tree_node,
};
use crate::panes::{IMPACT, Layout};
use crate::panes_ui;
use crate::tab_support::{index, model, snapshot_mode, with_ui};
use crate::tree::Tree;
use crate::ui::{AppWindow, ImpactData, ImpactGapItem, ImpactNodeItem, ImpactSection};

thread_local! {
    /// Generation counter for in-flight worker runs; bumped on cancel or new run.
    static RUN: Cell<u64> = const { Cell::new(0) };
    /// Cancellation flag for the active worker run.
    static CANCEL: RefCell<Arc<AtomicBool>> = RefCell::new(Arc::new(AtomicBool::new(false)));
}

pub fn wire(ui: &AppWindow) {
    documents::derived::<ImpactState>();
    let d = ui.global::<ImpactData>();
    let f = with_ui(ui, |ui, ()| open_inspector(ui, false));
    d.on_open(move || f(()));
    d.on_analyze_target(with_ui(ui, |ui, target: SharedString| {
        analyze_target(ui, target.as_str());
    }));
    d.on_analyze_node(with_ui(ui, |ui, node: i32| {
        let target = index(node).and_then(|idx| {
            documents::with_active_state(|tree: &mut Rc<Tree>| {
                let n = tree.nodes.get(idx)?;
                Some(target_for_tree_node(&n.name, n.file))
            })
            .flatten()
        });
        if let Some(target) = target {
            analyze_target(ui, &target);
        }
    }));
    wire_controls(ui, &d);
    panes_ui::on_sync(IMPACT, sync);
}

fn wire_controls(ui: &AppWindow, d: &ImpactData<'_>) {
    let f = with_ui(ui, |ui, ()| start_run(ui));
    d.on_run(move || f(()));
    let f = with_ui(ui, |ui, ()| cancel_run(ui));
    d.on_cancel(move || f(()));
    d.on_set_query(with_ui(ui, |ui, q: SharedString| {
        update_state(ui, |s| s.query = q.to_string());
    }));
    d.on_set_direction(with_ui(ui, |ui, idx: i32| {
        update_state(ui, |s| s.direction = direction_from_index(idx));
    }));
    d.on_set_depth(with_ui(ui, |ui, idx: i32| {
        update_state(ui, |s| s.max_depth = (idx + 1).clamp(1, 8) as usize);
    }));
    d.on_pick_candidate(with_ui(ui, |ui, candidate: SharedString| {
        analyze_target(ui, candidate.as_str());
    }));
    d.on_toggle_layer(with_ui(ui, |ui, idx: i32| {
        if let Some(&layer) = index(idx).and_then(|i| ImpactLayer::ALL.get(i)) {
            update_state(ui, |s| s.toggle_layer(layer));
        }
    }));
    let clear = with_ui(ui, |ui, ()| update_state(ui, |s| s.layers.clear()));
    d.on_clear_layers(move || clear(()));
    d.on_toggle_section(with_ui(ui, |ui, idx: i32| {
        if let Some(&layer) = index(idx).and_then(|i| ImpactLayer::ALL.get(i)) {
            update_state(ui, |s| s.toggle_section(layer));
        }
    }));
    let gaps = with_ui(ui, |ui, ()| {
        update_state(ui, |s| s.gaps_open = !s.gaps_open);
    });
    d.on_toggle_gaps(move || gaps(()));
    let open_src = with_ui(ui, |ui, (file, line): (SharedString, i32)| {
        open_source(ui, file.as_str(), line.max(0) as u32);
    });
    d.on_open_source(move |f, l| open_src((f, l)));
    d.on_show_in_graph(with_ui(ui, |ui, file: SharedString| {
        show_in_graph(ui, file.as_str());
    }));
}

/// Export helper for Markdown + Mermaid (`export_ui.rs`).
pub fn export_markdown() -> Option<String> {
    documents::with_active_state(|s: &mut ImpactState| {
        s.report.as_ref().map(export::impact_markdown)
    })
    .flatten()
}

/// Export helper for canonical JSON + evidence (`export_ui.rs`).
pub fn export_json() -> Option<String> {
    documents::with_active_state(|s: &mut ImpactState| s.report.as_ref().map(export::impact_json))
        .flatten()
}

fn open_inspector(ui: &AppWindow, side: bool) {
    panes_ui::change(ui, |l| {
        if let Some((p, t)) = l.find(IMPACT) {
            l.select_tab(p, t);
        } else if side {
            l.split_right(Some(IMPACT), None);
        } else {
            l.open_tab(IMPACT, None);
        }
    });
    push(ui);
}

fn analyze_target(ui: &AppWindow, target: &str) {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return;
    }
    documents::with_active_state_or(ImpactState::default, |s: &mut ImpactState| {
        s.query = trimmed.to_string();
        s.error.clear();
        s.candidates.clear();
        s.problem.clear();
    });
    open_inspector(ui, true);
    start_run(ui);
}

fn start_run(ui: &AppWindow) {
    let Some((doc, root, set_file)) =
        with_store(|s| s.active().map(|d| (d.id, d.root.clone(), d.set.clone())))
    else {
        return;
    };
    let Some(req) =
        documents::with_active_state_or(ImpactState::default, |s: &mut ImpactState| s.request())
    else {
        return;
    };
    let n = RUN.get() + 1;
    RUN.set(n);
    CANCEL.with_borrow_mut(|c| {
        c.store(true, Ordering::Relaxed);
        *c = Arc::new(AtomicBool::new(false));
    });
    let cancel = CANCEL.with_borrow(Arc::clone);
    let d = ui.global::<ImpactData>();
    d.set_running(true);
    d.set_error(SharedString::new());
    d.set_candidates(model(std::iter::empty::<SharedString>()));
    if snapshot_mode() {
        return arrive(ui, doc, n, run_impact(&root, set_file.as_deref(), &req));
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let outcome = crate::tab_support::catch(|| run_impact(&root, set_file.as_deref(), &req))
            .and_then(|r| r);
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                arrive(&ui, doc, n, outcome);
            }
        });
    });
}

fn cancel_run(ui: &AppWindow) {
    RUN.set(RUN.get() + 1);
    CANCEL.with_borrow(|c| c.store(true, Ordering::Relaxed));
    ui.global::<ImpactData>().set_running(false);
}

fn arrive(ui: &AppWindow, doc: DocId, n: u64, outcome: Result<ImpactReport, String>) {
    if RUN.get() != n {
        return;
    }
    ui.global::<ImpactData>().set_running(false);
    if documents::active_id() != Some(doc) {
        return;
    }
    let title = outcome
        .as_ref()
        .ok()
        .and_then(|r| r.selection.resolved.first().cloned());
    documents::with_active_state_or(ImpactState::default, |s: &mut ImpactState| {
        s.apply_outcome(outcome);
    });
    if let (Some(id), Some(title)) = (panes_ui::shown_id(IMPACT), title) {
        panes_ui::describe(ui, id, Some(title), 0);
    }
    push(ui);
}

fn update_state(ui: &AppWindow, f: impl FnOnce(&mut ImpactState)) {
    documents::with_active_state_or(ImpactState::default, f);
    push(ui);
}

fn open_source(ui: &AppWindow, file: &str, line: u32) {
    let Some(root) = with_store(|s| s.active().map(|d| d.root.clone())) else {
        return;
    };
    let err = crate::editor::open(&root, file, line)
        .err()
        .unwrap_or_default();
    update_state(ui, |s| s.problem = err);
}

fn show_in_graph(ui: &AppWindow, file: &str) {
    let node = documents::with_active_state(|tree: &mut Rc<Tree>| {
        tree.nodes.iter().position(|n| n.file && n.name == file)
    })
    .flatten();
    if let Some(idx) = node {
        panes_ui::reveal(ui, idx);
    }
}

fn sync(ui: &AppWindow, layout: &Layout) -> Vec<u32> {
    if layout.find(IMPACT).is_some() {
        push(ui);
    }
    Vec::new()
}

fn push(ui: &AppWindow) {
    let d = ui.global::<ImpactData>();
    let is_set = with_store(|s| s.active().is_some_and(|doc| doc.set.is_some()));
    let pushed = documents::with_active_state(|s: &mut ImpactState| {
        push_controls(&d, s, is_set);
        push_report(&d, s);
    });
    if pushed.is_none() {
        let empty = ImpactState::default();
        push_controls(&d, &empty, is_set);
        push_report(&d, &empty);
    }
}

fn push_controls(d: &ImpactData<'_>, s: &ImpactState, is_set: bool) {
    d.set_query(s.query.as_str().into());
    d.set_direction(direction_to_index(s.direction));
    d.set_depth_index((s.max_depth.clamp(1, 8) - 1) as i32);
    d.set_layer_mask(model(ImpactLayer::ALL.iter().map(|l| s.layers.contains(l))));
    d.set_all_layers(s.layers.is_empty());
    d.set_gaps_open(s.gaps_open);
    d.set_error(s.error.as_str().into());
    d.set_problem(s.problem.as_str().into());
    d.set_candidates(model(s.candidates.iter().map(SharedString::from)));
    d.set_is_project_set(is_set);
}

fn push_report(d: &ImpactData<'_>, s: &ImpactState) {
    let Some(report) = &s.report else {
        d.set_has_result(false);
        d.set_complete(true);
        d.set_node_count(0);
        d.set_edge_count(0);
        d.set_gap_count(0);
        d.set_truncated_branches(0);
        d.set_project_count(0);
        d.set_sections(model(std::iter::empty::<ImpactSection>()));
        d.set_gaps(model(std::iter::empty::<ImpactGapItem>()));
        return;
    };
    d.set_has_result(true);
    d.set_complete(report.coverage.complete);
    d.set_node_count(report.summary.nodes as i32);
    d.set_edge_count(report.summary.edges as i32);
    d.set_gap_count(report.summary.gaps as i32);
    d.set_truncated_branches(report.coverage.truncated_branches as i32);
    d.set_project_count(report.projects.len() as i32);
    d.set_sections(model(build_sections(report, &s.collapsed).into_iter().map(
        |sec: LayerSection| ImpactSection {
            layer_index: sec.layer_index as i32,
            count: sec.count as i32,
            collapsed: sec.collapsed,
            nodes: model(sec.nodes.into_iter().map(slint_node)),
        },
    )));
    d.set_gaps(model(build_gaps(report).into_iter().map(|g: GapRow| {
        ImpactGapItem {
            kind: g.kind.into(),
            message: g.message.into(),
            file: g.file.into(),
            line: g.line as i32,
            truncated: g.truncated,
        }
    })));
}

fn slint_node(n: NodeRow) -> ImpactNodeItem {
    ImpactNodeItem {
        id: n.id.into(),
        label: n.label.into(),
        kind: n.kind.into(),
        project: n.project.into(),
        depth: n.depth as i32,
        direction: match n.direction {
            ImpactDirection::Seed => 0,
            ImpactDirection::Downstream => 1,
            ImpactDirection::Upstream => 2,
            ImpactDirection::Both => 3,
        },
        provenance: n.provenance.into(),
        file: n.file.into(),
        line: n.line as i32,
    }
}
