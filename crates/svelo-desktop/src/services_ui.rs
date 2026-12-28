//! Services tab: the web viewer's service topology (`renderServices` in
//! `viewer_services.js`). The topology comes from
//! `svelo_engine::analyze_services`, as in the CLI's report.
//!
//! All tab state is one [`ServicesState`], built by [`build_from`] and shown by
//! [`push`] as one `ServicesModel` value.

mod contracts;
mod coupling;
#[cfg(test)]
mod coupling_check;
mod export;
mod follow;
pub(crate) mod layout;
#[cfg(test)]
mod layout_tests;
pub(crate) mod paths;
mod patterns;
pub(crate) mod search;
#[cfg(test)]
mod search_check;
pub(crate) mod search_origin;
mod sections;
#[cfg(test)]
mod sections_check;
mod state;
mod sync;
#[cfg(test)]
mod tree_check;
pub(crate) mod trust;
pub(crate) mod view;

use std::path::Path;

use slint::{ComponentHandle, SharedString};
use svelo_engine::AnalysisRun;
use svelo_engine::core::CallAnalysis;

use crate::context::Loaded;
use crate::documents;
use crate::navigation_bridge;
use crate::panes_ui;
use crate::tab_support::{self, Actions, Calls, Flow, Shared, TabState, Texts, Topology, index};
use crate::tree::simulation::Simulation;
use crate::ui::{AppWindow, ServicesData, ServicesModel};
use state::KINDS;
pub use state::{Mode, ServicesState};

/// Build the tab state from the document's topology and, with `run`,
/// its pattern candidates and API contracts.
fn build_from(
    topology: Topology,
    run: Option<(&Path, &AnalysisRun, &CallAnalysis)>,
) -> ServicesState {
    let mut state = state::build_from(topology);
    if let Some((root, run, calls)) = run {
        sections::read(&mut state, root, run, calls);
    }
    snapshot_overrides(&mut state);
    state
}

/// The active document's Graphs show simulated changes.
fn simulated() -> bool {
    documents::with_active_state(|s: &mut Simulation| !s.ops.is_empty()).unwrap_or(false)
}

/// The callbacks of Details → pattern candidates and API contracts.
fn wire_sections(ui: &AppWindow, d: &ServicesData, a: &Actions<ServicesState>) {
    d.on_select_pattern(a.on(|s, _, i: i32| s.patterns.choose(index(i).unwrap_or(usize::MAX))));
    d.on_more_patterns(a.on0(|s, _| s.patterns.more()));
    d.on_more_pattern_evidence(a.on0(|s, _| s.patterns.more_evidence()));
    d.on_select_contract(a.on(|s, _, i: i32| s.contracts.choose(index(i).unwrap_or(usize::MAX))));
    d.on_more_contracts(a.on0(|s, _| s.contracts.more()));
    d.on_more_contract_details(a.on0(|s, _| s.contracts.more_details()));
    d.on_select_search(a.on(|s, _, i: i32| {
        let len = s.topology().map_or(0, |t| t.elasticsearch.artifacts.len());
        s.search.choose(index(i).unwrap_or(usize::MAX), len);
    }));
    d.on_more_search(a.on0(|s, _| s.search.more()));
    d.on_select_coupling_pair(
        a.on(|s, _, i: i32| s.coupling.choose_pair(index(i).unwrap_or(usize::MAX))),
    );
    d.on_more_coupling_pairs(a.on0(|s, _| s.coupling.more_pairs()));
    let w = ui.as_weak();
    d.on_open_source(move |file: SharedString, line: i32| {
        let Some(ui) = w.upgrade() else { return };
        let Some(root) = documents::with_store(|s| s.active().map(|d| d.root.clone())) else {
            return;
        };
        if let Err(err) = crate::editor::open(&root, &file, line.max(0) as u32) {
            ui.set_notice_kind(16);
            ui.set_notice(err.into());
        }
    });
    let w = ui.as_weak();
    d.on_clear_pattern_highlight(move || {
        let Some(ui) = w.upgrade() else { return };
        tab_support::update(&ui, |s: &mut ServicesState, _| {
            s.patterns.highlighted = false;
        });
        navigation_bridge::mark_graph(&ui, &[], &[]);
    });
    // The Graph is changed after the tab's state is put back: revealing
    // switches tabs, which may show this one again.
    let w = ui.as_weak();
    d.on_highlight_pattern(move || {
        let Some(ui) = w.upgrade() else { return };
        let mut marks = None;
        tab_support::update(&ui, |s: &mut ServicesState, _| {
            marks = s.patterns.highlight().filter(|_| !simulated());
            s.patterns.highlighted |= marks.is_some();
        });
        let Some((files, pairs)) = marks else { return };
        if let Some(n) = files
            .first()
            .and_then(|f| navigation_bridge::graph_node_named(f))
        {
            panes_ui::reveal(&ui, n);
        }
        navigation_bridge::mark_graph(&ui, &files, &pairs);
    });
}

/// Register the tab's callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    let d = ui.global::<ServicesData>();
    let a = Actions::<ServicesState>::new(ui);
    d.on_select_kind(a.on(|s, _, i: i32| {
        s.kind = index(i).unwrap_or(0).min(KINDS.len() - 1);
        s.clear_focus();
    }));
    d.on_select_mode(a.on(|s, _, i: i32| {
        s.mode =
            [Mode::All, Mode::Incoming, Mode::Outgoing, Mode::Both][index(i).unwrap_or(0).min(3)];
    }));
    d.on_select_routing(a.on(|s, _, i: i32| s.in_out = i == 1));
    d.on_toggle_cycles_only(a.on0(|s, _| {
        s.cycles_only = !s.cycles_only;
        s.cycle = None;
    }));
    d.on_toggle_trust_overlay(a.on0(|s, _| {
        s.show_trust_overlay = !s.show_trust_overlay;
    }));
    let all = follow::navigation(ui, a.on(|s, _, ()| s.show_all()));
    d.on_show_all(move || all(()));
    d.on_close_details(a.on0(|s, _| s.details_hidden = true));
    d.on_show_more_projects(a.on0(|s, _| s.project_limit += 100));
    let service = a.on(|s, _, i: i32| {
        if let Some(i) = index(i) {
            s.select_service(i)
        }
    });
    d.on_select_service(follow::navigation(ui, service));
    let project = a.on(|s, _, i: i32| {
        if let Some(i) = index(i) {
            s.select_project(i)
        }
    });
    d.on_select_project(follow::navigation(ui, project));
    d.on_select_edge(a.on(|s, _, i: i32| {
        if let Some(i) = index(i) {
            s.select_edge(i)
        }
    }));
    d.on_select_cycle(a.on(|s, _, i: i32| {
        if let Some(i) = index(i) {
            s.select_cycle(i)
        }
    }));
    d.on_zoom_by(a.on(|s, _, f: f32| s.zoom_by(f)));
    d.on_fit(a.on2(|s, ui, w: f32, h: f32| {
        view::fit(s, w, h, Texts::of(ui).t("Unmapped service"));
    }));
    d.on_resized(a.on(|s, _, w: f32| s.viewport = w.floor().max(0.0)));
    wire_sections(ui, &d, &a);
    // `SVELO_DESKTOP_SVC_OPEN=patterns,contracts,search` opens those sections
    // for snapshot runs (Details itself opens by a click).
    #[cfg(feature = "snapshot")]
    if let Ok(open) = std::env::var("SVELO_DESKTOP_SVC_OPEN") {
        d.set_patterns_open(open.contains("patterns"));
        d.set_contracts_open(open.contains("contracts"));
        d.set_search_open(open.contains("search"));
        d.set_trust_open(open.contains("trust"));
        d.set_coupling_open(open.contains("coupling"));
    }
    follow::wire();
}

impl TabState for ServicesState {
    fn push(&mut self, ui: &AppWindow) {
        push(ui, self);
    }

    fn pending(ui: &AppWindow, error: Option<&str>) {
        let model = match error {
            None => ServicesModel::default(),
            Some(e) => ServicesModel {
                state: 2,
                error: e.into(),
                ..Default::default()
            },
        };
        ui.global::<ServicesData>().set_model(model);
    }

    /// The view may not have reported its width yet.
    fn arrive(&mut self, ui: &AppWindow) {
        if self.viewport == 0.0 {
            let window = ui.window();
            self.viewport = (window.size().width as f32 / window.scale_factor()).floor();
        }
    }
}

/// Show the active document's tab; its topology is read once per
/// document, on a worker thread.
pub fn show(ui: &AppWindow, data: &Loaded) {
    tab_support::show_async(ui, || {
        let (root, slot) = (data.root.to_path_buf(), Shared::<Topology>::active());
        let set = crate::documents_set::active_set();
        let analysis = documents::with_store(|s| s.active()?.analysis.clone());
        let calls = Calls::of(data);
        let flow = Flow::of(data);
        let config = data.run.config.clone();
        move || {
            let topology = tab_support::topology(&slot, &root, set.as_deref());
            let run = analysis
                .as_ref()
                .map(|a| (root.as_path(), &a.run, calls.get()));
            let mut state = build_from(topology, run.as_ref().map(|(r, a, c)| (*r, *a, &**c)));
            if let Ok(t) = &*state.topology {
                let ui_flow = flow.get();
                state
                    .trust
                    .enrich(&root, t, &config, (*ui_flow).as_ref().ok());
            }
            state
        }
    });
}

/// Show the state in the window, in the models the view already shows.
pub fn push(ui: &AppWindow, s: &ServicesState) {
    let d = ui.global::<ServicesData>();
    let mut m = view::build(s, Texts::of(ui).t("Unmapped service"));
    sync::keep(&d.get_model(), &mut m);
    m.patterns = s.patterns.model();
    m.patterns.simulated = simulated();
    m.patterns.highlighted &= !m.patterns.simulated;
    m.contracts = s.contracts.model();
    m.search = s
        .topology()
        .map(|t| s.search.model(t, view::evidence))
        .unwrap_or_default();
    m.coupling = s.coupling.model();
    d.set_model(m);
}

/// The active document's Services tab as the export's snapshot and its
/// drawn tree, once its topology is read.
pub fn export_data(ui: &AppWindow) -> Option<(crate::export::Snapshot, crate::export::Diagram)> {
    let project = ui.get_project();
    let unmapped = Texts::of(ui).t("Unmapped service").to_string();
    documents::with_active_state(|s: &mut ServicesState| {
        let snapshot =
            crate::export::services_snapshot(&project, s.topology()?, &export::filters(s));
        Some((snapshot, export::diagram(s, &unmapped)))
    })
    .flatten()
}

/// `SVELO_DESKTOP_SVC_KIND=<index>`, `SVELO_DESKTOP_SVC_SERVICE=<name>`
/// and `SVELO_DESKTOP_SVC_ROUTING=inout` set the view for snapshot runs;
/// `SVELO_DESKTOP_SVC_PATTERN=<row>`, `SVELO_DESKTOP_SVC_CONTRACT=<row>`
/// and `SVELO_DESKTOP_SVC_SEARCH=<artifact>` open a listed pattern
/// assessment, API contract or Elasticsearch artifact (its section opens
/// with `SVELO_DESKTOP_SVC_OPEN=patterns,contracts,search`, see `wire`).
#[cfg(feature = "snapshot")]
fn snapshot_overrides(s: &mut ServicesState) {
    if let Some(k) = std::env::var("SVELO_DESKTOP_SVC_KIND")
        .ok()
        .and_then(|k| k.parse::<usize>().ok())
    {
        s.kind = k.min(KINDS.len() - 1);
    }
    if let Ok(name) = std::env::var("SVELO_DESKTOP_SVC_SERVICE") {
        let i = s
            .topology()
            .and_then(|t| t.services.iter().position(|x| x.name == name));
        if let Some(i) = i {
            s.select_service(i);
        }
    }
    s.in_out = std::env::var("SVELO_DESKTOP_SVC_ROUTING").is_ok_and(|r| r == "inout");
    let row = |key: &str| {
        std::env::var(key)
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
    };
    if let Some(i) = row("SVELO_DESKTOP_SVC_PATTERN") {
        s.patterns.choose(i);
    }
    if let Some(i) = row("SVELO_DESKTOP_SVC_CONTRACT") {
        s.contracts.choose(i);
    }
    if let Some(i) = row("SVELO_DESKTOP_SVC_SEARCH") {
        let len = s.topology().map_or(0, |t| t.elasticsearch.artifacts.len());
        s.search.choose(i, len);
    }
}

#[cfg(not(feature = "snapshot"))]
fn snapshot_overrides(_: &mut ServicesState) {}

#[cfg(test)]
mod bridge_tests {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;

    use svelo_engine::analysis::SimOp;

    use super::simulated;
    use crate::documents;
    use crate::navigation_bridge::{
        Handlers, dispatch_graph_node_named, dispatch_mark_graph, graph_node_named, on_graph,
    };
    use crate::tree::simulation::Simulation;

    #[test]
    fn navigation_bridge_dispatches_graph_mark_and_node_lookup() {
        let bridge = RefCell::new(Handlers::<()>::default());
        assert!(!dispatch_mark_graph(&bridge, &(), &[], &[]));
        assert_eq!(dispatch_graph_node_named(&bridge, "src/orders.rs"), None);

        let recorded = Rc::new(RefCell::new(
            Vec::<(Vec<String>, Vec<(String, String)>)>::new(),
        ));
        let recorded_mark = Rc::clone(&recorded);
        bridge.borrow_mut().register_graph(
            move |_, files, pairs| {
                recorded_mark
                    .borrow_mut()
                    .push((files.to_vec(), pairs.to_vec()));
            },
            |name| (name == "src/orders.rs").then_some(42),
        );

        assert_eq!(
            dispatch_graph_node_named(&bridge, "src/orders.rs"),
            Some(42)
        );
        assert_eq!(dispatch_graph_node_named(&bridge, "src/other.rs"), None);

        let files = vec!["src/orders.rs".to_string()];
        let pairs = vec![("src/orders.rs".to_string(), "src/db.rs".to_string())];
        assert!(dispatch_mark_graph(&bridge, &(), &files, &pairs));
        assert!(dispatch_mark_graph(&bridge, &(), &[], &[]));
        assert_eq!(
            *recorded.borrow(),
            vec![(files, pairs), (Vec::new(), Vec::new())]
        );

        on_graph(|_, _, _| {}, |name| (name == "pkg/orders.rs").then_some(7));
        assert_eq!(graph_node_named("pkg/orders.rs"), Some(7));
        assert_eq!(graph_node_named("pkg/missing.rs"), None);
    }

    #[test]
    fn simulated_reads_tree_simulation_from_active_document() {
        let doc = documents::with_store(|s| {
            *s = documents::Store::default();
            let (id, _) = s.open(Path::new("/services-sim-test"));
            id
        });
        assert!(!simulated());

        documents::set_state(doc, Simulation::default());
        assert!(!simulated());

        documents::with_active_state(|s: &mut Simulation| {
            s.ops.push(SimOp::CutEdge {
                from: "svc-a".into(),
                to: "svc-b".into(),
            });
        });
        assert!(simulated());

        documents::with_active_state(|s: &mut Simulation| s.ops.clear());
        assert!(!simulated());
    }
}
