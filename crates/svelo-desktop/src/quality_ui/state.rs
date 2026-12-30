//! All state of the Quality tab and the page it renders:
//! `engineeringUi`, `classHeatmapUi` and `renderEngineeringQuality`.

use std::collections::BTreeSet;

use super::card::{Card, Kind, Line};
use super::cohesion::Selection;
use super::empty::{self, Empty};
use super::heatmap::{self, Cohorts, Filter, METRICS, Rating, Sort};
use super::heatmap_text;
use super::inputs::Inputs;
use super::lang::{number, percent};
use super::notes::Section;
use super::rows::{self, Scope};
use super::{cards, cohesion, evidence, findings, testability};
use crate::tab_support::Texts;

/// Records per page and per "Show next 20".
pub const PAGE: usize = 20;
/// Targets listed at most in the scope picker.
const TARGETS: usize = 2000;

/// What the user chose (`engineeringUi`, `classHeatmapUi`).
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub section: Section,
    pub target: String,
    pub target_query: String,
    pub query: String,
    pub limit: usize,
    pub filter: Filter,
    pub sort: Sort,
    pub selected: Option<String>,
    pub cohesion: Selection,
    /// Imported findings: a level of [`findings::LEVELS`], `None` all.
    pub level: Option<usize>,
}

impl Default for View {
    fn default() -> Self {
        View {
            section: Section::Heatmap,
            target: String::new(),
            target_query: String::new(),
            query: String::new(),
            limit: PAGE,
            filter: Filter::All,
            sort: Sort::Priority,
            selected: None,
            cohesion: Selection::default(),
            level: None,
        }
    }
}

impl View {
    /// The World's "Class metrics": the heatmap of the whole source scope
    /// with class `id` as the search term (as the web) and its card open;
    /// the filter shows all classes, so the class stays listed.
    pub fn focus_class(&mut self, id: &str) {
        *self = View {
            query: id.to_string(),
            selected: Some(id.to_string()),
            sort: self.sort,
            cohesion: std::mem::take(&mut self.cohesion),
            ..View::default()
        };
    }
}

pub struct QualityState {
    pub lang: Texts,
    /// `None` while the analysis runs.
    pub inputs: Option<Inputs>,
    pub view: View,
    /// The source node names, the targets the tab knows.
    pub(super) names: BTreeSet<String>,
    cohorts: Cohorts,
    /// The heatmap's columns, see [`heatmap::columns`].
    pub(super) columns: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeatCell {
    pub text: String,
    pub state: Rating,
    pub tip: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeatRow {
    pub class_id: String,
    pub label: String,
    pub file: String,
    pub selected: bool,
    pub cells: Vec<HeatCell>,
}

/// Everything the window shows for the tab.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub loading: bool,
    pub section: usize,
    pub scope_summary: String,
    pub targets: Vec<String>,
    pub target_index: usize,
    pub target_note: String,
    /// "Analysis: partial" or "Import: …", its `Status::slot` and the
    /// record counts.
    pub status: String,
    pub status_slot: i32,
    pub status_detail: String,
    pub notes: Card,
    pub heatmap: bool,
    pub filter: usize,
    pub sort: usize,
    /// The level picker: 0 all, then [`findings::LEVELS`].
    pub level: usize,
    pub heat: Vec<HeatRow>,
    /// The heatmap's columns, as [`METRICS`] indices.
    pub columns: Vec<usize>,
    pub detail: Option<Card>,
    pub cards: Vec<Card>,
    pub more: bool,
    pub empty: Empty,
}

impl QualityState {
    pub fn loading(lang: Texts) -> Self {
        QualityState {
            lang,
            inputs: None,
            view: View::default(),
            names: BTreeSet::new(),
            cohorts: Cohorts::default(),
            columns: Vec::new(),
        }
    }

    pub fn new(lang: Texts, inputs: Inputs) -> Self {
        let names = inputs.source.nodes.iter().map(|n| n.name.clone()).collect();
        let cohorts = Cohorts::new(&inputs.code.classes);
        let columns = heatmap::columns(&inputs.code.classes);
        let section = if inputs.code.classes.is_empty() {
            Section::Cohesion
        } else {
            Section::Heatmap
        };
        QualityState {
            lang,
            view: View {
                section,
                ..View::default()
            },
            inputs: Some(inputs),
            names,
            cohorts,
            columns,
        }
    }

    /// Render the page; may fix the selection (as the web does on render).
    pub fn page(&mut self) -> Page {
        let _span = svelo_engine::self_trace::tracing::info_span!("page").entered();
        let Some(inputs) = self.inputs.take() else {
            return Page {
                loading: true,
                ..Page::default()
            };
        };
        let page = self.render(&inputs);
        self.inputs = Some(inputs);
        page
    }

    fn render(&mut self, inputs: &Inputs) -> Page {
        let scope = rows::scope(&inputs.source, &self.view.target);
        let (total, cards, heat) = self.records(inputs, &scope);
        let (status_slot, status, status_detail) = self.status(inputs, total);
        let mut page = Page {
            section: self.view.section.index(),
            status,
            status_slot,
            status_detail,
            notes: self.notes(inputs),
            heatmap: self.view.section == Section::Heatmap,
            filter: filter_index(self.view.filter),
            sort: sort_index(self.sort(), &self.columns),
            level: self.view.level.map_or(0, |l| l + 1),
            cards,
            heat,
            columns: self.columns.clone(),
            more: self.view.limit < total,
            ..Page::default()
        };
        if total == 0 {
            page.empty = empty::of(&self.lang, inputs, self.view.section);
        }
        self.targets(inputs, &mut page);
        page.detail = self.detail(inputs);
        page
    }

    /// The section's status line and "shown / total matching records".
    fn status(&self, inputs: &Inputs, total: usize) -> (i32, String, String) {
        let section = self.view.section;
        let code = source_status(inputs, section);
        let (slot, line) = section.status(&self.lang, code);
        let locale = self.lang.locale();
        let shown = total.min(self.view.limit);
        let ratio = locale.ratio(shown as i64, total as i64);
        let counts = self.lang.f("{ratio} matching records", &[("ratio", ratio)]);
        (slot, line, counts)
    }
}

/// `status` of the section's source report.
fn source_status(inputs: &Inputs, section: Section) -> Option<&str> {
    Some(match section {
        Section::Heatmap | Section::Classes | Section::Methods => &inputs.code.status,
        Section::Knowledge => &inputs.knowledge.as_ref()?.status,
        Section::Measurements => &inputs.measurements.status,
        Section::Cohesion => &inputs.cohesion.status,
        Section::History => &inputs.history.status,
        Section::Tests => &inputs.tests.status,
        Section::Mutations => &inputs.mutations.status,
        Section::Duplicates => &inputs.duplicates.status,
        Section::Findings => &inputs.findings.status,
        Section::Testability => testability::status(&inputs.testability),
    })
}

fn source_diagnostics(inputs: &Inputs, section: Section) -> (&[String], &[String]) {
    let none: &[String] = &[];
    match section {
        Section::Heatmap | Section::Classes | Section::Methods => {
            (&inputs.code.diagnostics, &inputs.code.coverage_actions)
        }
        Section::Knowledge => (
            inputs.knowledge.as_ref().map_or(none, |k| &k.diagnostics),
            none,
        ),
        Section::Measurements => (&inputs.measurements.diagnostics, none),
        Section::Cohesion => (&inputs.cohesion.diagnostics, none),
        Section::History => (&inputs.history.diagnostics, none),
        Section::Tests => (&inputs.tests.diagnostics, none),
        Section::Mutations => (&inputs.mutations.diagnostics, none),
        Section::Duplicates => (&inputs.duplicates.diagnostics, none),
        Section::Findings => (&inputs.findings.diagnostics, none),
        Section::Testability => (none, none),
    }
}

fn filter_index(f: Filter) -> usize {
    match f {
        Filter::All => 0,
        Filter::High => 1,
        Filter::Low => 2,
        Filter::Unknown => 3,
    }
}

pub fn filter_of(i: usize) -> Filter {
    [Filter::All, Filter::High, Filter::Low, Filter::Unknown][i.min(3)]
}

/// The sort picker lists "Review first", "Class name" and the `columns`.
fn sort_index(s: Sort, columns: &[usize]) -> usize {
    match s {
        Sort::Priority => 0,
        Sort::Name => 1,
        Sort::Metric(m) => columns.iter().position(|&c| c == m).map_or(0, |p| 2 + p),
    }
}

pub fn sort_of(i: usize, columns: &[usize]) -> Sort {
    match i {
        0 => Sort::Priority,
        1 => Sort::Name,
        i => columns
            .get(i - 2)
            .map_or(Sort::Priority, |&m| Sort::Metric(m)),
    }
}

impl QualityState {
    /// The section's records: total count, cards and heatmap rows (one page).
    fn records(&mut self, inputs: &Inputs, scope: &Scope) -> (usize, Vec<Card>, Vec<HeatRow>) {
        let (lang, names, v) = (&self.lang, &self.names, &self.view);
        let (q, n) = (v.query.as_str(), v.limit);
        // Count all rows, build cards for the first page only.
        macro_rules! list {
            ($rows:expr, $card:expr) => {{
                let rows = $rows;
                (
                    rows.len(),
                    rows.iter().take(n).map($card).collect(),
                    Vec::new(),
                )
            }};
        }
        match v.section {
            Section::Heatmap => {
                let rows = self.heat_rows(inputs, scope);
                let page = rows.iter().take(n).map(|r| self.heat_row(r)).collect();
                (rows.len(), Vec::new(), page)
            }
            Section::Classes => list!(rows::classes(&inputs.code.classes, scope, q), |r| {
                cards::class(lang, names, r)
            }),
            Section::Methods => list!(rows::methods(&inputs.code.methods, scope, q), |r| {
                cards::method(lang, names, r)
            }),
            Section::Knowledge => {
                let files = inputs
                    .knowledge
                    .as_ref()
                    .map_or(&[][..], |k| k.files.as_slice());
                list!(rows::knowledge(files, scope, q), |r| cards::knowledge(
                    lang, names, r
                ))
            }
            Section::Measurements => {
                list!(rows::measurements(&inputs.measurements.groups, q), |r| {
                    cards::measurement(lang, names, r)
                })
            }
            Section::Cohesion => self.cohesion_records(inputs, scope),
            Section::History => list!(
                rows::history(&inputs.history, &inputs.source, &v.target, scope, q),
                |r| evidence::history(lang, names, &inputs.history, r)
            ),
            Section::Tests => list!(
                rows::tests(&inputs.tests.tests, &inputs.source, scope, q),
                |r| evidence::test(lang, names, r)
            ),
            Section::Mutations => list!(
                rows::mutations(&inputs.mutations.files, &inputs.source, scope, q),
                |r| evidence::mutation(lang, names, r)
            ),
            Section::Duplicates => {
                list!(rows::duplicates(&inputs.duplicates.groups, scope, q), |r| {
                    evidence::duplicate(lang, names, r)
                })
            }
            Section::Findings => list!(findings::rows(&inputs.findings, scope, v.level, q), |f| {
                findings::card(lang, names, f, true)
            }),
            Section::Testability => {
                let (total, cards) =
                    testability::records(lang, names, &inputs.testability, scope, q, n);
                (total, cards, Vec::new())
            }
        }
    }

    fn cohesion_records(
        &mut self,
        inputs: &Inputs,
        scope: &Scope,
    ) -> (usize, Vec<Card>, Vec<HeatRow>) {
        let rows = rows::cohesion(&inputs.cohesion.packages, scope, &self.view.query);
        let sel = &mut self.view.cohesion;
        if !rows.iter().any(|p| Some(&p.node) == sel.package.as_ref()) {
            *sel = Selection {
                package: rows.first().map(|p| p.node.clone()),
                ..Selection::default()
            };
        }
        let cards = rows
            .iter()
            .take(self.view.limit)
            .map(|p| cohesion::card(&self.lang, &self.names, p, &self.view.cohesion))
            .collect();
        (rows.len(), cards, Vec::new())
    }

    /// The listed heatmap classes, filtered and sorted; cheap, unformatted.
    fn heat_rows<'a>(
        &self,
        inputs: &'a Inputs,
        scope: &Scope,
    ) -> Vec<&'a svelo_engine::ClassMetrics> {
        let found = rows::classes(&inputs.code.classes, scope, &self.view.query);
        heatmap::rows(&self.cohorts, found, self.view.filter, self.sort())
    }

    /// The chosen sort; one by a hidden metric sorts as "Review first".
    fn sort(&self) -> Sort {
        match self.view.sort {
            Sort::Metric(m) if !self.columns.contains(&m) => Sort::Priority,
            s => s,
        }
    }

    fn heat_row(&self, row: &svelo_engine::ClassMetrics) -> HeatRow {
        HeatRow {
            class_id: row.class_id.clone(),
            label: row
                .class_id
                .rsplit('.')
                .next()
                .unwrap_or(&row.class_id)
                .to_string(),
            file: row.file.clone(),
            selected: self.view.selected.as_deref() == Some(row.class_id.as_str()),
            cells: self
                .columns
                .iter()
                .map(|&i| self.heat_cell(row, i))
                .collect(),
        }
    }

    fn heat_cell(&self, row: &svelo_engine::ClassMetrics, i: usize) -> HeatCell {
        let a = self.cohorts.assess(row, METRICS[i]);
        HeatCell {
            text: number(&self.lang, a.value),
            state: a.state,
            tip: format!(
                "{} · {} {}",
                row.class_id,
                heatmap_text::help(&self.lang, i),
                heatmap_text::interpretation(&self.lang, &self.cohorts, row, i)
            ),
        }
    }

    /// The selected heatmap class as a class card, while it is listed.
    fn detail(&mut self, inputs: &Inputs) -> Option<Card> {
        if self.view.section != Section::Heatmap {
            return None;
        }
        let scope = rows::scope(&inputs.source, &self.view.target);
        let id = self.view.selected.clone()?;
        let listed = self
            .heat_rows(inputs, &scope)
            .iter()
            .any(|r| r.class_id == id);
        let row = inputs
            .code
            .classes
            .iter()
            .find(|r| r.class_id == id)
            .filter(|_| listed);
        if row.is_none() {
            self.view.selected = None;
        }
        row.map(|r| cards::class(&self.lang, &self.names, r))
    }

    fn targets(&self, inputs: &Inputs, page: &mut Page) {
        let lang = &self.lang;
        let query = self.view.target_query.trim().to_lowercase();
        let matching: Vec<&str> = inputs
            .source
            .nodes
            .iter()
            .map(|n| n.name.as_str())
            .filter(|n| query.is_empty() || n.to_lowercase().contains(&query))
            .collect();
        let mut shown: Vec<&str> = matching.iter().copied().take(TARGETS).collect();
        let listed = shown.len();
        let target = self.view.target.as_str();
        let retained =
            !target.is_empty() && self.names.contains(target) && !shown.contains(&target);
        if retained {
            shown.push(target);
        }
        page.targets = std::iter::once(lang.t("Entire source scope").to_string())
            .chain(shown.iter().map(|s| s.to_string()))
            .collect();
        page.target_index = shown.iter().position(|&s| s == target).map_or(0, |i| i + 1);
        page.scope_summary = if target.is_empty() {
            lang.t("All packages").into()
        } else {
            lang.f("Scope: {path}", &[("path", target.into())])
        };
        if matching.len() > TARGETS || !query.is_empty() || retained {
            page.target_note = target_note(lang, listed, matching.len(), retained);
        }
    }
}

fn target_note(lang: &Texts, listed: usize, matching: usize, retained: bool) -> String {
    let mut note = lang.f(
        "{shown} / {total} matching targets.",
        &[
            ("shown", listed.to_string()),
            ("total", matching.to_string()),
        ],
    );
    if matching > TARGETS {
        note.push(' ');
        note.push_str(lang.t("Only the first 2000 are listed. Refine the package or file search to find other targets.",
        ));
    }
    if retained {
        note.push(' ');
        note.push_str(lang.t("The current selection is also retained."));
    }
    note
}

impl QualityState {
    /// `#engineering-note`: shown behind the status line's "?".
    fn notes(&self, inputs: &Inputs) -> Card {
        let (lang, section) = (&self.lang, self.view.section);
        let mut b = super::card::Builder::new(lang, &self.names, "");
        b.push(Kind::Muted, lang.t("Original analysis and imported measurements. Graph simulations do not rewrite these results.",
        ))
        .push(Kind::Text, section.description(lang));
        let (diagnostics, actions) = source_diagnostics(inputs, section);
        if !diagnostics.is_empty() || !actions.is_empty() {
            let lines = diagnostics
                .iter()
                .take(20)
                .map(|d| Line::new(Kind::Muted, d))
                .chain(actions.iter().map(|a| Line::new(Kind::Text, a)))
                .collect();
            b.details(lang.t("Measurement coverage and definitions"), lines);
        }
        let status = source_status(inputs, section);
        let missing = matches!(status, None | Some("not_imported" | "not_recorded"));
        if let Some(command) = section
            .command()
            .filter(|_| missing || section == Section::History)
        {
            b.push(Kind::Pre, command);
        }
        self.section_notes(&mut b, inputs);
        b.done()
    }

    fn section_notes(&self, b: &mut super::card::Builder, inputs: &Inputs) {
        let lang = &self.lang;
        match self.view.section {
            Section::History => history_notes(b, inputs),
            Section::Mutations => {
                let value = percent(lang, inputs.mutations.summary.killed_percent);
                b.push(
                    Kind::Text,
                    lang.f("Detected mutation ratio: {value}", &[("value", value)]),
                );
            }
            Section::Measurements => {
                let value = percent(lang, inputs.measurements.flaky_test_percent);
                b.push(
                    Kind::Text,
                    lang.f("Mixed test groups: {percent}", &[("percent", value)]),
                );
            }
            Section::Duplicates => {
                let d = &inputs.duplicates;
                let version = d
                    .producer_version
                    .clone()
                    .unwrap_or_else(|| lang.t("version unknown").into());
                let errors = lang.f(
                    "{count} reported scan errors",
                    &[("count", d.producer_errors.to_string())],
                );
                b.push(Kind::Muted, format!("CPD · {version} · {errors}"));
            }
            Section::Findings => {
                let f = &inputs.findings;
                b.push(Kind::Muted, f.tools.join(" · "));
                if let Some(path) = &f.report_path {
                    b.push(Kind::Path, path);
                }
            }
            _ => {}
        }
    }
}

fn history_notes(b: &mut super::card::Builder, inputs: &Inputs) {
    let lang = b.lang;
    let h = &inputs.history;
    b.push(Kind::Muted, lang.f("{count} recent snapshots shown; full measurements are stored in .svelo/quality-history.",
        &[("count", h.records.len().to_string())],
    ));
    let mut lines = Vec::new();
    if let Some(l) = &h.latest {
        lines.push(Line::new(
            Kind::Path,
            format!(
                "Source SHA256: {} · Config SHA256: {}",
                l.source_sha256, l.config_sha256
            ),
        ));
        for a in &l.analyzers {
            let version = a
                .version
                .clone()
                .unwrap_or_else(|| lang.t("version unknown").into());
            let project = a.project.clone().unwrap_or_default();
            lines.push(Line::new(
                Kind::Path,
                format!("{} · {} · {version} · {project}", a.language, a.backend),
            ));
        }
    }
    for r in &h.records {
        let commit = r.git_commit.as_deref().unwrap_or("no Git commit");
        lines.push(Line::new(
            Kind::Path,
            format!(
                "{} · {commit} · {} · {}",
                r.tag.as_deref().unwrap_or(""),
                r.path,
                r.source_sha256
            ),
        ));
    }
    b.details(lang.t("Snapshot provenance"), lines);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality_ui::heatmap::tests::class;
    use crate::quality_ui::inputs::Inputs;

    fn inputs(classes: Vec<svelo_engine::ClassMetrics>) -> Inputs {
        let root = std::path::Path::new("/nonexistent-svelo-root");
        let graph = svelo_engine::core::GraphBuilder::new().build(root.display().to_string());
        let config = svelo_engine::core::Config::default();
        let sources = svelo_engine::core::ReviewSources::default();
        let calls = svelo_engine::analyze_calls(root, &config);
        let mut i = Inputs::compute(root, &graph, &config, &sources, &calls);
        i.code.status = "partial".into();
        i.code.classes = classes;
        i
    }

    fn classes(n: usize) -> Vec<svelo_engine::ClassMetrics> {
        (0..n)
            .map(|i| {
                class(
                    &format!("rust:a/f{i:02}.rs::C"),
                    &format!("a/f{i:02}.rs"),
                    None,
                    None,
                )
            })
            .collect()
    }

    #[test]
    fn heatmap_pages_twenty_and_counts_all() {
        let mut s = QualityState::new(Texts::default(), inputs(classes(25)));
        let page = s.page();
        assert!(page.heatmap);
        assert_eq!(page.status, "Analysis: partial");
        assert_eq!(page.status_detail, "20 / 25 matching records");
        assert_eq!(page.status_slot, 1);
        assert_eq!(page.heat.len(), 20);
        assert_eq!(page.heat[0].label, "rs::C");
        assert_eq!(page.heat[0].cells[0].text, "—");
        assert!(page.more);
        s.view.limit += PAGE;
        let page = s.page();
        assert_eq!((page.heat.len(), page.more), (25, false));
        assert_eq!(page.scope_summary, "All packages");
        assert_eq!(page.targets[0], "Entire source scope");
    }

    /// A metric measured for no class is no column and no sort option;
    /// without any measured metric all columns stay.
    #[test]
    fn metrics_measured_for_no_class_are_no_columns() {
        let mut rows = classes(3);
        rows[0].wmc = crate::quality_ui::heatmap::tests::count(Some(7), "ready");
        let mut s = QualityState::new(Texts::default(), inputs(rows));
        let page = s.page();
        assert_eq!(page.columns, [4], "only WMC has a value");
        assert_eq!(page.heat[0].cells.len(), 1);
        assert_eq!(page.heat[0].cells[0].text, "7");
        // Sort options: "Review first", "Class name", "WMC".
        s.view.sort = sort_of(2, &page.columns);
        assert_eq!(s.view.sort, Sort::Metric(4));
        assert_eq!(s.page().sort, 2);
        assert_eq!(sort_of(3, &page.columns), Sort::Priority);
        s.view.sort = Sort::Metric(0);
        assert_eq!(s.page().sort, 0, "a hidden metric sorts as Review first");

        let mut s = QualityState::new(Texts::default(), inputs(classes(3)));
        assert_eq!(s.page().columns, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn without_classes_the_tab_opens_on_cohesion_and_explains_the_import() {
        let mut s = QualityState::new(Texts::default(), inputs(Vec::new()));
        assert_eq!(s.view.section, Section::Cohesion);
        s.view.section = Section::Tests;
        let page = s.page();
        assert_eq!(page.status, "Import: not imported");
        assert_eq!(page.status_slot, 4);
        assert_eq!(page.empty.title, "No test results imported.");
        assert!(page.empty.command.starts_with("svelo test-evidence"));
        assert!(
            page.notes
                .items
                .iter()
                .any(|i| i.kind == Kind::Pre && i.text.starts_with("svelo test-evidence"))
        );
    }

    #[test]
    fn a_selected_class_shows_its_card_until_it_leaves_the_list() {
        let mut s = QualityState::new(Texts::default(), inputs(classes(3)));
        s.view.selected = Some("rust:a/f01.rs::C".into());
        let page = s.page();
        assert_eq!(
            page.detail.as_ref().map(|c| c.title.as_str()),
            Some("rust:a/f01.rs::C")
        );
        assert!(page.heat[1].selected);
        s.view.query = "f02".into();
        assert!(s.page().detail.is_none());
        assert_eq!(s.view.selected, None);
    }

    /// The World's "Class metrics": the heatmap of the whole source scope,
    /// searched for the class, with its card open.
    #[test]
    fn focus_class_opens_the_heatmap_on_the_class() {
        let mut s = QualityState::new(Texts::default(), inputs(classes(30)));
        s.view.section = Section::Cohesion;
        s.view.target = "b".into();
        s.view.filter = Filter::High;
        s.view.limit = 3 * PAGE;
        s.view.focus_class("rust:a/f27.rs::C");
        assert_eq!(s.view.filter, Filter::All);
        assert_eq!(s.view.limit, PAGE);
        let page = s.page();
        assert!(page.heatmap);
        assert_eq!(
            page.detail.as_ref().map(|c| c.title.as_str()),
            Some("rust:a/f27.rs::C")
        );
        let selected: Vec<_> = page.heat.iter().filter(|r| r.selected).collect();
        assert_eq!(selected.len(), 1, "the class is a listed, marked row");
        assert_eq!(selected[0].class_id, "rust:a/f27.rs::C");
    }

    #[test]
    fn the_quality_tab_lists_imported_findings_with_level_filter_and_search() {
        let (root, run) = crate::quality_ui::findings::tests::imported_fixture("tab");
        let sources = svelo_engine::core::ReviewSources::default();
        let calls = svelo_engine::analyze_calls(&root, &run.config);
        let inputs = Inputs::compute(&root, &run.graph, &run.config, &sources, &calls);
        let mut s = QualityState::new(Texts::default(), inputs);
        s.view.section = Section::Findings;
        let page = s.page();
        // The out-of-project warning makes the import partial.
        assert_eq!(page.status, "Import: partial");
        assert_eq!(page.status_detail, "3 / 3 matching records");
        let titles: Vec<_> = page.cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "E1 · Lint · error",
                "N1 · Lint · note",
                "W1 · Lint · warning"
            ]
        );
        let first = &page.cards[0];
        assert!(
            first
                .items
                .iter()
                .any(|i| i.kind == Kind::Path && i.text == "src/app/service.py:4")
        );
        assert!(
            first
                .items
                .iter()
                .any(|i| i.kind == Kind::Link && i.node == "https://example.test/rules/E1")
        );
        assert!(first.items.iter().any(|i| i.kind == Kind::Locate));
        assert!(
            page.cards[2]
                .items
                .iter()
                .any(|i| i.text == "Source freshness unknown")
        );
        s.view.level = Some(1);
        let page = s.page();
        assert_eq!((page.level, page.cards.len()), (2, 1));
        s.view.level = None;
        s.view.query = "N1 found".into();
        assert_eq!(s.page().cards.len(), 1);
        std::fs::write(root.join("src/app/service.py"), "changed\n").unwrap();
        let inputs = Inputs::compute(&root, &run.graph, &run.config, &sources, &calls);
        let mut s = QualityState::new(Texts::default(), inputs);
        s.view.section = Section::Findings;
        let page = s.page();
        assert!(
            page.cards[0]
                .items
                .iter()
                .any(|i| i.text.starts_with("Source changed since import"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn without_an_import_the_section_names_the_cli_command() {
        let root = std::path::Path::new("/nonexistent-svelo-root");
        let graph = svelo_engine::core::GraphBuilder::new().build(root.display().to_string());
        let config = svelo_engine::core::Config::default();
        let calls = svelo_engine::analyze_calls(root, &config);
        let sources = svelo_engine::core::ReviewSources::default();
        let mut s = QualityState::new(
            Texts::german(),
            Inputs::compute(root, &graph, &config, &sources, &calls),
        );
        s.view.section = Section::Findings;
        let page = s.page();
        assert_eq!(page.empty.command, "svelo quality . --report results.sarif");
        assert_ne!(page.empty.title, "No quality findings imported.", "German");
    }
}
