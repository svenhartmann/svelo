//! Quality tab: the web viewer's "Software quality" workspace
//! (`viewer_engineering_quality.js`, `viewer_class_heatmap.js`).
//!
//! All state lives in one [`QualityState`]; [`show`] builds it from an
//! analysis, [`push`] writes its page into `QualityData.model`.

pub(crate) mod card;
mod cards;
mod cohesion;
mod empty;
mod evidence;
pub(crate) mod findings;
mod follow;
mod heatmap;
pub(crate) mod heatmap_text;
mod inputs;
mod lang;
mod notes;
mod rows;
mod state;
mod testability;
mod testability_cockpit;
#[cfg(test)]
mod testability_cockpit_tests;

use slint::{ComponentHandle, Model, SharedString};

use crate::context::Loaded;
use crate::deferred::{Coalesce, TYPING};
use crate::documents;
use crate::model_sync::{sync_rows, sync_rows_with};
use crate::tab_support::{self, Actions, Calls, TabState, Texts, index, model};
use crate::ui::{
    AppWindow, QualityCard, QualityCell, QualityData, QualityGroup, QualityHeatRow, QualityItem,
    QualityLine, QualityMetric, QualityModel,
};
use inputs::Inputs;
use notes::Section;
pub use state::QualityState;
use state::{PAGE, Page, View};

impl TabState for QualityState {
    fn push(&mut self, ui: &AppWindow) {
        push(ui, self);
    }

    /// The loading page, or the failure in place of the records.
    fn pending(ui: &AppWindow, error: Option<&str>) {
        let lang = Texts::of(ui);
        let old = QualityModel::default();
        let mut m = page_model(&lang, QualityState::loading(lang.clone()).page(), &old);
        if let Some(e) = error {
            m.loading = false;
            m.empty_title = e.into();
        }
        ui.global::<QualityData>().set_model(m);
    }
}

/// A callback that changes what the user chose.
fn on_view<A: 'static>(
    a: &Actions<QualityState>,
    f: impl Fn(&mut View, A) + 'static,
) -> impl Fn(A) + 'static {
    a.on(move |s, _, arg| f(&mut s.view, arg))
}

/// A picker or row index; negative values pick the first entry.
fn first_or(i: i32) -> usize {
    index(i).unwrap_or(0)
}

/// Register the tab's callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    let q = ui.global::<QualityData>();
    let a = Actions::<QualityState>::new(ui);
    q.on_section(on_view(&a, |v, i: i32| {
        v.section = Section::ALL[first_or(i).min(Section::ALL.len() - 1)];
        v.limit = PAGE;
    }));
    let query = on_view(&a, |v, t: SharedString| {
        v.query = t.to_string();
        v.limit = PAGE;
    });
    q.on_query(Coalesce::debounce(TYPING, query).callback());
    let target_query = on_view(&a, |v, t: SharedString| v.target_query = t.to_string());
    q.on_target_query(Coalesce::debounce(TYPING, target_query).callback());
    q.on_filter(on_view(&a, |v, i: i32| {
        v.filter = state::filter_of(first_or(i));
        v.limit = PAGE;
    }));
    q.on_sort(a.on(|s, _, i: i32| {
        s.view.sort = state::sort_of(first_or(i), &s.columns);
        s.view.limit = PAGE;
    }));
    q.on_level(on_view(&a, |v, i: i32| {
        v.level = index(i).and_then(|i| i.checked_sub(1));
        v.limit = PAGE;
    }));
    q.on_open_url(|url| {
        if let Some(url) = crate::security_ui::snapshot::safe_url(Some(url.as_str())) {
            let url = url.to_string();
            std::thread::spawn(move || crate::web::open_in_browser(&url));
        }
    });
    q.on_more(a.on0(|s, _| s.view.limit += PAGE));
    q.on_select_class(follow::navigation(
        ui,
        on_view(&a, |v, id: SharedString| v.selected = Some(id.to_string())),
    ));
    let back = follow::navigation(ui, a.on(|s, _, ()| s.view.selected = None));
    q.on_back(move || back(()));
    q.on_package(on_view(&a, |v, node: SharedString| {
        v.cohesion = cohesion::Selection {
            package: Some(node.to_string()),
            ..Default::default()
        };
    }));
    q.on_group(on_view(&a, |v, i: i32| {
        v.cohesion.group = Some(first_or(i))
    }));
    q.on_more_groups(a.on0(|s, _| s.view.cohesion.limit += PAGE));
    wire_targets(ui);
    follow::wire();
}

fn wire_targets(ui: &AppWindow) {
    let q = ui.global::<QualityData>();
    let w = ui.as_weak();
    q.on_target(follow::navigation(ui, move |i| {
        let Some(ui) = w.upgrade() else { return };
        let name = ui
            .global::<QualityData>()
            .get_model()
            .targets
            .row_data(first_or(i));
        tab_support::update(&ui, |s: &mut QualityState, _| {
            // Row 0 is "Entire source scope".
            s.view.target = if i <= 0 {
                String::new()
            } else {
                name.map(|n| n.to_string()).unwrap_or_default()
            };
            s.view.limit = PAGE;
        });
    }));
    let w = ui.as_weak();
    q.on_locate(move |name| {
        let Some(ui) = w.upgrade() else { return };
        // The store lock is released before reveal runs, so the Graph
        // tab can take its own state.
        let node = documents::with_active_state(|s: &mut QualityState| {
            let nodes = &s.inputs.as_ref()?.source.nodes;
            nodes.iter().position(|n| n.name == name.as_str())
        })
        .flatten();
        if let Some(n) = node {
            crate::panes_ui::reveal(&ui, n);
        }
    });
}

/// The World's "Class metrics": the heatmap on class `id` with its card
/// open (see [`View::focus_class`]).
pub fn focus_class(ui: &AppWindow, id: &str) {
    tab_support::update::<QualityState>(ui, |s, _| s.view.focus_class(id));
}

/// Show the active document's tab. The measurements take seconds; they
/// run once per document, on a worker thread.
pub fn show(ui: &AppWindow, data: &Loaded) {
    tab_support::show_async(ui, || {
        let lang = Texts::of(ui);
        let calls = Calls::of(data);
        let (root, graph, config, report, sources) = (
            data.root.to_path_buf(),
            data.run.graph.clone(),
            data.run.config.clone(),
            data.run.report.clone(),
            data.sources.clone(),
        );
        move || {
            let mut s = QualityState::new(
                lang,
                Inputs::compute_with_report(
                    &root,
                    &graph,
                    &config,
                    &report,
                    &sources,
                    &calls.get(),
                ),
            );
            snapshot_view(&mut s);
            s
        }
    });
}

/// Snapshot mode opens a section as the web's route does:
/// `SVELO_DESKTOP_QUALITY=<section>[&query=…][&class=…][&target=…]`.
#[cfg(feature = "snapshot")]
fn snapshot_view(s: &mut QualityState) {
    let Ok(route) = std::env::var("SVELO_DESKTOP_QUALITY") else {
        return;
    };
    let mut parts = route.split('&');
    let key = parts.next().unwrap_or("");
    if let Some(&section) = Section::ALL.iter().find(|s| s.key() == key) {
        s.view.section = section;
    }
    for (name, value) in parts.filter_map(|p| p.split_once('=')) {
        match name {
            "query" => s.view.query = value.into(),
            "class" => s.view.selected = Some(value.into()),
            "target" => s.view.target = value.into(),
            _ => {}
        }
    }
}

#[cfg(not(feature = "snapshot"))]
fn snapshot_view(_: &mut QualityState) {}

/// Write the state's page into `QualityData.model`.
/// The active document's Quality tab as the export's snapshot: every
/// loaded report, with the tab's section, target and search.
pub fn export(ui: &AppWindow) -> Option<crate::export::Snapshot> {
    use crate::export::{QualityFilters, QualityInput, quality_snapshot};
    let project = ui.get_project();
    documents::with_active_state(|s: &mut QualityState| {
        let i = s.inputs.as_ref()?;
        let input = QualityInput {
            code: &i.code,
            knowledge: i.knowledge.as_ref(),
            measurements: &i.measurements,
            cohesion: &i.cohesion,
            history: &i.history,
            tests: &i.tests,
            mutations: &i.mutations,
            duplicates: &i.duplicates,
            testability: &i.testability,
        };
        let filters = QualityFilters {
            section: s.view.section.key().into(),
            target: Some(s.view.target.clone()).filter(|t| !t.is_empty()),
            query: s.view.query.clone(),
        };
        Some(quality_snapshot(&project, &input, &filters))
    })
    .flatten()
}

/// The page in the models the view shows, changed in place: a keystroke
/// in a search field redraws only the cards that changed.
pub fn push(ui: &AppWindow, s: &mut QualityState) {
    let _span = svelo_engine::self_trace::tracing::info_span!("push").entered();
    let page = s.page();
    let old = ui.global::<QualityData>().get_model();
    let mut m = page_model(&s.lang, page, &old);
    m.query = s.view.query.as_str().into();
    m.target_query = s.view.target_query.as_str().into();
    if let Some(inputs) = s.inputs.as_ref() {
        let code = &inputs.code;
        let classes = matches!(s.view.section, Section::Heatmap | Section::Classes);
        if classes && code.status != "ready" {
            m.status_reason = heatmap::gaps(&s.lang, &code.classes).into();
        }
        m.noc_unmeasured = heatmap::unmeasured(&code.classes, "noc");
        // Hidden columns `gaps` does not name: metrics that apply to no class.
        m.heat_inapplicable = (0..heatmap::METRICS.len())
            .filter(|i| !s.columns.contains(i))
            .map(|i| heatmap::METRICS[i])
            .filter(|k| !heatmap::unmeasured(&code.classes, k))
            .map(str::to_uppercase)
            .collect::<Vec<_>>()
            .join(" · ")
            .into();
        if s.view.section == Section::Testability {
            let scope = rows::scope(&inputs.source, &s.view.target);
            let cockpit = testability_cockpit::build_model(
                &s.lang,
                &s.names,
                &inputs.testability,
                &scope,
                &s.view.query,
                s.view.limit,
            );
            let total = cockpit.total_findings.max(0) as usize;
            let shown = cockpit.rows.row_count();
            let ratio = s.lang.locale().ratio(shown as i64, total as i64);
            m.status_detail = s
                .lang
                .f("{ratio} matching records", &[("ratio", ratio)])
                .into();
            m.more = shown < total;
            m.cards = sync_rows_with(&old.cards, std::iter::empty(), adopt_card);
            m.testability = cockpit;
        }
    }
    ui.global::<QualityData>().set_model(m);
}

fn page_model(lang: &Texts, p: Page, old: &QualityModel) -> QualityModel {
    let _span = svelo_engine::self_trace::tracing::info_span!("page_model").entered();
    QualityModel {
        loading: p.loading,
        section: p.section as i32,
        scope_summary: p.scope_summary.into(),
        targets: sync_rows(&old.targets, p.targets.into_iter().map(SharedString::from)),
        target_index: p.target_index as i32,
        target_note: p.target_note.into(),
        status: p.status.into(),
        status_slot: p.status_slot,
        status_detail: p.status_detail.into(),
        help: p.notes.plain_text().into(),
        heatmap: p.heatmap,
        filter: p.filter as i32,
        sort: p.sort as i32,
        level: p.level as i32,
        heat: sync_rows_with(&old.heat, p.heat.into_iter().map(heat_row), |o, n| {
            n.cells = sync_rows(&o.cells, n.cells.iter());
        }),
        heat_keys: sync_rows(
            &old.heat_keys,
            p.columns
                .iter()
                .map(|&i| SharedString::from(heatmap::METRICS[i].to_uppercase())),
        ),
        heat_help: sync_rows(
            &old.heat_help,
            p.columns
                .iter()
                .map(|&i| SharedString::from(heatmap_text::help(lang, i))),
        ),
        detail: sync_rows_with(
            &old.detail,
            p.detail.into_iter().map(card_model),
            adopt_card,
        ),
        cards: sync_rows_with(&old.cards, p.cards.into_iter().map(card_model), adopt_card),
        more: p.more,
        empty_title: p.empty.title.into(),
        empty_reason: p.empty.reason.into(),
        empty_command: p.empty.command.into(),
        ..Default::default()
    }
}

fn line_model(l: card::Line) -> QualityLine {
    QualityLine {
        kind: l.kind as i32,
        text: l.text.into(),
        node: l.node.into(),
    }
}

pub(crate) fn card_model(c: card::Card) -> QualityCard {
    QualityCard {
        key: c.key.into(),
        title: c.title.into(),
        full: c.full.into(),
        badge: c.badge.into(),
        badge_variant: c.badge_variant.into(),
        action: c.action.into(),
        pressed: c.pressed,
        items: model(c.items.into_iter().map(|i| QualityItem {
            kind: i.kind as i32,
            text: i.text.into(),
            node: i.node.into(),
            value: i.value,
            lines: model(i.lines.into_iter().map(line_model)),
        })),
        metrics: model(c.metrics.into_iter().map(SharedString::from)),
        metric_items: model(c.metric_items.into_iter().map(|m| QualityMetric {
            label: m.label.into(),
            value: m.value.into(),
        })),
        groups: model(c.groups.into_iter().map(|g| QualityGroup {
            index: g.index as i32,
            label: g.label.into(),
            files: g.files.into(),
            active: g.active,
        })),
        more_groups: c.more_groups,
    }
}

/// `new` takes over the inner models of `old`, synced to its contents.
pub(crate) fn adopt_card(old: &QualityCard, new: &mut QualityCard) {
    new.items = sync_rows_with(&old.items, new.items.iter(), |o, n| {
        n.lines = sync_rows(&o.lines, n.lines.iter());
    });
    new.metrics = sync_rows(&old.metrics, new.metrics.iter());
    new.metric_items = sync_rows(&old.metric_items, new.metric_items.iter());
    new.groups = sync_rows(&old.groups, new.groups.iter());
}

fn heat_row(r: state::HeatRow) -> QualityHeatRow {
    QualityHeatRow {
        class_id: r.class_id.into(),
        label: r.label.into(),
        file: r.file.into(),
        selected: r.selected,
        cells: model(r.cells.into_iter().map(|c| QualityCell {
            text: c.text.into(),
            state: c.state.slot(),
            tip: c.tip.into(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use slint::Model;
    use svelo_engine::analysis::{
        RULE_UNTESTED_MODULE, TESTABILITY_LIMITATION, TestabilityFinding, TestabilityReport,
    };
    use svelo_engine::core::{QualitySubAttribute, Severity};

    use super::card::{Card, MetricItem};
    use super::testability::{finding_card, summary_card};
    use super::{adopt_card, card_model};
    use crate::tab_support::Texts;
    use crate::ui::QualityMetric;

    // SPEC: R4
    #[test]
    fn card_model_and_adopt_card_map_and_sync_metric_items_and_badges() {
        let first_card = Card {
            key: "k1".into(),
            title: "Rule".into(),
            full: "Rule".into(),
            badge: "warning".into(),
            badge_variant: "warning".into(),
            metrics: vec!["WMC: 11".into()],
            metric_items: vec![
                MetricItem {
                    label: "Production modules".into(),
                    value: "8".into(),
                },
                MetricItem {
                    label: "Modules with tests".into(),
                    value: "4".into(),
                },
            ],
            ..Card::default()
        };
        let first = card_model(first_card);
        assert_eq!(first.badge, "warning");
        assert_eq!(first.badge_variant, "warning");
        let legacy: Vec<String> = first.metrics.iter().map(|s| s.to_string()).collect();
        assert_eq!(legacy, vec!["WMC: 11"]);
        let mapped: Vec<QualityMetric> = first.metric_items.iter().collect();
        assert_eq!(
            mapped,
            vec![
                QualityMetric {
                    label: "Production modules".into(),
                    value: "8".into(),
                },
                QualityMetric {
                    label: "Modules with tests".into(),
                    value: "4".into(),
                },
            ]
        );

        let updated_card = Card {
            key: "k1".into(),
            title: "Rule".into(),
            full: "Rule".into(),
            badge: "error".into(),
            badge_variant: "danger".into(),
            metric_items: vec![
                MetricItem {
                    label: "Production modules".into(),
                    value: "9".into(),
                },
                MetricItem {
                    label: "Modules with tests".into(),
                    value: "6".into(),
                },
            ],
            ..Card::default()
        };
        let mut second = card_model(updated_card);
        adopt_card(&first, &mut second);
        assert_eq!(
            second.metric_items, first.metric_items,
            "adopt_card must sync metric_items in place"
        );
        let synced: Vec<QualityMetric> = second.metric_items.iter().collect();
        assert_eq!(
            synced,
            vec![
                QualityMetric {
                    label: "Production modules".into(),
                    value: "9".into(),
                },
                QualityMetric {
                    label: "Modules with tests".into(),
                    value: "6".into(),
                },
            ]
        );
        assert_eq!(second.badge, "error");
        assert_eq!(second.badge_variant, "danger");

        let report = TestabilityReport {
            production_modules: 6,
            modules_with_tests: 3,
            untested_high_fan_in: 1,
            high_concrete_fan_out: 2,
            fan_out_buckets: Vec::new(),
            limitation: TESTABILITY_LIMITATION.into(),
            findings: Vec::new(),
        };
        let summary = card_model(summary_card(&Texts::default(), &BTreeSet::new(), &report));
        assert_eq!(summary.metric_items.row_count(), 4);
        assert_eq!(summary.badge, "");
        assert_eq!(summary.badge_variant, "");

        let finding = TestabilityFinding {
            id: "f1".into(),
            rule: RULE_UNTESTED_MODULE.into(),
            node: "a/untested.rs".into(),
            severity: Severity::Error,
            sub_attribute: QualitySubAttribute::Testability,
            message: "untested".into(),
            fingerprint: "fp1".into(),
            metric_value: None,
            metric_threshold: None,
        };
        let mapped_finding =
            card_model(finding_card(&Texts::default(), &BTreeSet::new(), &finding));
        assert_eq!(mapped_finding.title, RULE_UNTESTED_MODULE);
        assert_eq!(mapped_finding.badge, "error");
        assert_eq!(mapped_finding.badge_variant, "danger");
        assert_eq!(mapped_finding.metric_items.row_count(), 0);
    }
}
