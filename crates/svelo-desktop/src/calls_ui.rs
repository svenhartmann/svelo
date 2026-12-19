//! Calls tab: the web viewer's compiler call-site explorer (renderCalls in
//! viewer.js, viewer_calls_tree.js, viewer_call_rankings*.js,
//! viewer_call_cycles*.js, viewer_method_metrics.js). The snapshot comes
//! from `svelo_engine::analyze_calls`, as in the CLI's report.
//!
//! All tab state is one [`CallsState`], built by [`build_from`] and shown by
//! [`push`] as one `CallsModel` value.

mod actions;
mod cycles;
mod deep;
#[cfg(test)]
mod deep_check;
mod evidence;
mod evidence_view;
mod export;
mod follow;
mod model;
mod notes;
mod rankings;
mod state;
mod sync;
mod tree;
mod view;

use slint::{ComponentHandle, SharedString};

use crate::context::Loaded;
use crate::deferred::{Coalesce, TYPING};
use crate::status::Status;
use crate::tab_support::{self, Actions, Calls, Flow, Shared, TabState, Texts, Topology, index};
use crate::ui::{AppWindow, CallsData, CallsModel};
use model::{ElementKind, Labels, Resolution};
use rankings::Sort;
use state::{MEMBER_PAGE, Mode, PAGE, RANK_PAGE, TREE_PAGE, WITNESS_PAGE};

pub use state::State as CallsState;

/// Build the tab state (runs the document's call analysis, or waits for it).
fn build_from(calls: &Calls) -> CallsState {
    let mut s = CallsState::new(calls.get());
    snapshot_overrides(&mut s);
    s
}

/// Show the active document's tab. The call analysis runs once per
/// document, on a worker thread.
pub fn show(ui: &AppWindow, data: &Loaded) {
    tab_support::show_async(ui, || {
        let calls = Calls::of(data);
        let flow = Flow::of(data);
        let root = data.root.to_path_buf();
        let config = data.run.config.clone();
        let topo_slot = Shared::<Topology>::active();
        let set = crate::documents_set::active_set();
        move || {
            let mut s = build_from(&calls);
            s.layers = crate::access_ui::method_layers(&flow.get());
            let topology = tab_support::topology(&topo_slot, &root, set.as_deref());
            s.deep = deep::DeepState::compute(
                &root,
                &config,
                &s.idx.a,
                (*topology).as_ref().map_err(String::as_str),
            );
            s
        }
    });
}

fn labels(ui: &AppWindow) -> Labels {
    let texts = Texts::of(ui);
    Labels {
        unresolved_target: texts.t("Unresolved target").into(),
        initializer: texts.t("initializer").into(),
        unreported_language: texts.t("Unreported language").into(),
    }
}

fn ui_labels(ui: &AppWindow) -> view::UiLabels {
    let texts = Texts::of(ui);
    view::UiLabels {
        all_languages: texts.t("All languages").into(),
        all_packages: texts.t("All packages").into(),
        default_package: texts.t("(default package)").into(),
        external_group: texts
            .t("External targets · no project package mapping")
            .into(),
        unresolved_group: texts.t("Unresolved targets · no package mapping").into(),
        texts,
    }
}

/// Show the state in the window.
pub fn push(ui: &AppWindow, s: &CallsState) {
    let _span = svelo_engine::self_trace::tracing::info_span!("push").entered();
    let mut m = view::fill(s, &ui_labels(ui));
    let status = Status::of(&s.idx.a.status);
    m.status_slot = status.slot();
    m.status_label = status.line(&Texts::of(ui), "Analysis").into();
    let d = ui.global::<CallsData>();
    sync::keep(&d.get_model(), &mut m);
    d.set_model(m);
}

impl TabState for CallsState {
    fn push(&mut self, ui: &AppWindow) {
        push(ui, self);
    }

    fn pending(ui: &AppWindow, error: Option<&str>) {
        ui.global::<CallsData>().set_model(CallsModel {
            error: error.unwrap_or_default().into(),
            ..Default::default()
        });
    }

    /// Labels come from the window's language.
    fn arrive(&mut self, ui: &AppWindow) {
        self.labels = labels(ui);
        self.refresh();
    }

    /// Apply the web's rules after a callback.
    fn changed(&mut self) {
        self.refresh();
    }
}

/// The export snapshot of the active document's tab, as it is shown.
pub fn export_snapshot(project: &str) -> Option<crate::export::Snapshot> {
    crate::documents::with_active_state(|s: &mut CallsState| {
        crate::export::calls_snapshot(&export::input(s, project))
    })
}

/// The World's "Calls": class `id` as the focused element of the active
/// document's tab (see [`actions::focus_class`]); a class without calls
/// declaration becomes the search term.
pub fn focus_class(ui: &AppWindow, id: &str) {
    tab_support::update::<CallsState>(ui, |s, _| {
        if !actions::focus_class(s, id) {
            actions::set_query(s, id.to_string());
        }
    });
}

/// The Screens drill-down's "Show calls": switch to the Calls view with
/// the class of `name` (`Class` or `Class.method`) focused, else with it
/// as the search term.
pub fn show_name(ui: &AppWindow, name: &str) {
    let class = name.split('.').next().unwrap_or(name).to_string();
    crate::panes_ui::change(ui, |l| l.navigate("calls"));
    tab_support::when_ready::<CallsState>(ui, move |ui| {
        tab_support::update::<CallsState>(ui, |s, _| {
            let id = (s.idx.a.classes.iter())
                .find(|c| c.name == class || c.name.ends_with(&format!(".{class}")))
                .map(|c| c.id.clone());
            if !id.is_some_and(|id| actions::focus_class(s, &id)) {
                actions::set_query(s, class);
            }
        });
    });
}

/// Picker index → value; 0 is "All".
fn pick(list: Vec<String>, i: i32) -> Option<String> {
    index(i)
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| list.into_iter().nth(i))
}

/// Register the tab's callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    let d = ui.global::<CallsData>();
    let a = Actions::<CallsState>::new(ui);
    d.on_set_language(a.on(|s, _, i: i32| {
        let language = pick(s.idx.languages(), i);
        actions::set_language(s, language);
    }));
    d.on_set_package(follow::navigation(
        ui,
        a.on(|s, _, i: i32| {
            let package = pick(s.idx.packages(s.filter.language.as_deref()), i);
            actions::set_package(s, package);
        }),
    ));
    let query = a.on(|s, _, q: SharedString| actions::set_query(s, q.into()));
    d.on_set_query(Coalesce::debounce(TYPING, query).callback());
    d.on_set_resolution(a.on(|s, _, i: i32| actions::set_resolution(s, Resolution::from_index(i))));
    d.on_toggle_internal(a.on0(|s, _| actions::toggle_internal(s)));
    d.on_toggle_analysis(a.on0(|s, _| s.analysis_open = !s.analysis_open));
    d.on_set_mode(a.on(|s, _, i: i32| {
        actions::set_mode(
            s,
            match i {
                1 => Mode::Rankings,
                2 => Mode::Cycles,
                _ => Mode::Connections,
            },
        )
    }));
    wire_tree(ui);
    wire_rankings(ui);
    wire_cycles(ui);
    wire_evidence(ui);
    wire_deep(ui);
    crate::navigation_bridge::on_show_calls(show_name);
    follow::wire();
}

fn wire_tree(ui: &AppWindow) {
    let d = ui.global::<CallsData>();
    let a = Actions::<CallsState>::new(ui);
    d.on_tree_toggle(a.on(|s, _, n: i32| {
        if let Some(n) = index(n) {
            actions::tree_toggle(s, n)
        }
    }));
    d.on_tree_select(follow::navigation(
        ui,
        a.on(|s, _, n: i32| {
            if let Some(n) = index(n) {
                actions::tree_select(s, n)
            }
        }),
    ));
    d.on_tree_expand(a.on(|s, _, all: bool| actions::tree_expand(s, all)));
    d.on_tree_clear(a.on0(|s, _| {
        s.element = None;
        s.limit = PAGE;
        s.site_limit = PAGE;
    }));
    d.on_tree_more(a.on0(|s, _| s.tree_limit += TREE_PAGE));
    d.on_select_relation(a.on(|s, _, i: i32| {
        if let Some(r) = index(i).and_then(|i| s.view.relations.get(i)) {
            let key = r.key.clone();
            actions::select_relation(s, key);
        }
    }));
    d.on_relations_more(a.on0(|s, _| s.limit += PAGE));
}

fn wire_rankings(ui: &AppWindow) {
    let d = ui.global::<CallsData>();
    let a = Actions::<CallsState>::new(ui);
    d.on_set_rank_method(a.on(|s, _, m: bool| s.rank_method = m));
    d.on_set_rank_sort(a.on(|s, _, i: i32| s.rank_sort = Sort::from_index(i)));
    d.on_rank_select(follow::navigation(
        ui,
        a.on(|s, _, i: i32| {
            if let Some(i) = index(i) {
                actions::rank_select(s, i)
            }
        }),
    ));
    d.on_rank_more(a.on0(|s, _| s.rank_limit += RANK_PAGE));
}

fn cycle_kind(method: bool) -> ElementKind {
    if method {
        ElementKind::Method
    } else {
        ElementKind::Class
    }
}

fn wire_cycles(ui: &AppWindow) {
    let d = ui.global::<CallsData>();
    let a = Actions::<CallsState>::new(ui);
    d.on_set_cycle_method(a.on(|s, _, m: bool| actions::set_cycle_kind(s, cycle_kind(m))));
    d.on_cycle_select(a.on(|s, _, i: i32| {
        if let Some(i) = index(i) {
            actions::cycle_select(s, i)
        }
    }));
    d.on_cycles_show_all(a.on0(|s, _| actions::cycles_show_all(s)));
    d.on_cycles_more(a.on0(|s, _| s.cycle.groups += state::CYCLE_PAGE));
    d.on_path_select(a.on(|s, _, i: i32| {
        let Some(i) = index(i) else { return };
        let step = s
            .group()
            .and_then(|g| Some((g.witness.get(i)?.clone(), g.witness.get(i + 1)?.clone())));
        if let Some((from, to)) = step {
            actions::cycle_edge(s, &from, &to);
        }
    }));
    d.on_path_more(a.on0(|s, _| s.cycle.witness += WITNESS_PAGE));
    d.on_member_select(a.on(|s, _, i: i32| {
        let kind = s.cycle_kind;
        if let Some(id) = index(i).and_then(|i| s.group()?.members.get(i).cloned()) {
            actions::open_in_tree(s, kind, &id);
            actions::select_element(s, kind, &id);
        }
    }));
    d.on_members_more(a.on0(|s, _| s.cycle.members += MEMBER_PAGE));
    d.on_edge_select(a.on(|s, _, i: i32| {
        let edge = index(i)
            .and_then(|i| s.view.cycle_relations.get(i))
            .and_then(|r| r.cycle.clone());
        if let Some((from, to)) = edge {
            actions::cycle_edge(s, &from, &to);
        }
    }));
    d.on_edges_more(a.on0(|s, _| s.cycle.edges += MEMBER_PAGE));
}

fn wire_evidence(ui: &AppWindow) {
    let d = ui.global::<CallsData>();
    let a = Actions::<CallsState>::new(ui);
    d.on_toggle_group(a.on(|s, _, i: i32| {
        let Some(r) = s.view.selected.as_ref() else {
            return;
        };
        let groups = evidence::method_groups(r, &s.idx, s.site_limit);
        let Some(pos) = index(i) else { return };
        if let Some(g) = groups.get(pos) {
            let open = s.open_groups.get(&g.key).copied().unwrap_or(pos == 0);
            s.open_groups.insert(g.key.clone(), !open);
        }
    }));
    d.on_sites_more(a.on0(|s, _| s.site_limit += PAGE));
    d.on_toggle_suggestion(a.on(|s, _, i: i32| {
        let Some(i) = index(i) else { return };
        if !s.open_suggestions.remove(&i) {
            s.open_suggestions.insert(i);
        }
    }));
    d.on_select_method(a.on(|s, _, id: SharedString| {
        actions::select_element(s, ElementKind::Method, &id);
    }));
}

fn wire_deep(ui: &AppWindow) {
    let d = ui.global::<CallsData>();
    let a = Actions::<CallsState>::new(ui);
    d.on_toggle_loops(a.on0(|s, _| s.deep.loops_open = !s.deep.loops_open));
    d.on_loops_more_hotspots(a.on0(|s, _| s.deep.more_hotspots()));
    d.on_loops_more_n_plus_one(a.on0(|s, _| s.deep.more_n_plus_one()));
    d.on_toggle_dead_code(a.on0(|s, _| s.deep.dead_code_open = !s.deep.dead_code_open));
    d.on_set_dead_code_exported(a.on(|s, _, exp: bool| s.deep.set_dead_code_exported(exp)));
    d.on_dead_code_more(a.on0(|s, _| s.deep.more_dead_code()));
    let w = ui.as_weak();
    d.on_open_source(move |file: SharedString, line: i32| {
        let Some(ui) = w.upgrade() else { return };
        let Some(root) = crate::documents::with_store(|s| s.active().map(|d| d.root.clone()))
        else {
            return;
        };
        if let Err(err) = crate::editor::open(&root, &file, line.max(0) as u32) {
            ui.set_notice_kind(16);
            ui.set_notice(err.into());
        }
    });
}

/// Snapshot runs can open a view: `SVELO_DESKTOP_CALLS_MODE` (0
/// connections, 1 most calls, 2 cycles), `SVELO_DESKTOP_CALLS_RANK`
/// (`<method 0|1>,<sort 0..4>`), `SVELO_DESKTOP_CALLS_CYCLE` (0 types,
/// 1 methods), `SVELO_DESKTOP_CALLS_PACKAGE` (`*` for all),
/// `SVELO_DESKTOP_CALLS_METHOD=<method id>` (select it) and
/// `SVELO_DESKTOP_CALLS_ANALYSIS=1` (open the analysis details).
#[cfg(feature = "snapshot")]
fn snapshot_overrides(s: &mut CallsState) {
    let var = |k: &str| std::env::var(k).ok();
    if let Some(p) = var("SVELO_DESKTOP_CALLS_PACKAGE") {
        actions::set_package(s, (p != "*").then_some(p));
    }
    match var("SVELO_DESKTOP_CALLS_MODE").as_deref() {
        Some("1") => actions::set_mode(s, Mode::Rankings),
        Some("2") => actions::set_mode(s, Mode::Cycles),
        _ => {}
    }
    if let Some((m, sort)) = var("SVELO_DESKTOP_CALLS_RANK")
        .as_deref()
        .and_then(|v| v.split_once(','))
    {
        s.rank_method = m == "1";
        s.rank_sort = Sort::from_index(sort.parse().unwrap_or(0));
    }
    if var("SVELO_DESKTOP_CALLS_CYCLE").as_deref() == Some("1") {
        actions::set_cycle_kind(s, ElementKind::Method);
    }
    if let Some(id) = var("SVELO_DESKTOP_CALLS_METHOD") {
        actions::select_element(s, ElementKind::Method, &id);
    }
    s.analysis_open = var("SVELO_DESKTOP_CALLS_ANALYSIS").as_deref() == Some("1");
}

#[cfg(not(feature = "snapshot"))]
fn snapshot_overrides(_: &mut CallsState) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixture(name: &str) -> tempfile::TempDir {
        crate::config_editor::tests::fixture(name)
    }

    fn state(root: &Path) -> CallsState {
        let loaded = svelo_engine::load_config(None, root).expect("config");
        build_from(&Calls::unshared(root, &loaded.config))
    }

    /// The Python fixture resolves calls without an external compiler:
    /// package "app", the one with the most connections, opens.
    #[test]
    fn build_opens_the_busiest_package_of_a_real_project() {
        let s = state(fixture("py-layers").path());
        assert_eq!(s.idx.a.calls.len(), 14);
        assert_eq!(s.filter.package.as_deref(), Some("app"));
        let v = &s.view;
        let sites: usize = v.relations.iter().map(|r| r.calls.len()).sum();
        assert_eq!(
            (v.relations.len(), sites, v.shown.len(), v.visible.len()),
            (6, 6, 12, 12)
        );
    }
}
