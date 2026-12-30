//! The Architecture tab's state ([`ArchitectureState`]) and the map of
//! its open chapter.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(test)]
use svelo_engine::core::CanonicalPath;

use svelo_engine::core::{
    Arc42Config, CallAnalysis, Config, DiagramFormat, DocLang, Graph, Report,
};
use svelo_engine::report::Arc42Document;
use svelo_engine::report::arc42_file::MARKER;

use super::visual::{self, Kind, Map, MapState, RELATIONS_PAGE};
use super::{adr_drift, catalogue, edit, fitness, goals, target};
use crate::documents::{self, DocId};
use crate::tab_support::Texts;
use crate::ui::AppWindow;
use slint::ComponentHandle;
use svelo_engine::report::package_map::{self as projection, Labels, SourceModel};

/// Everything the tab knows: the document, the source graph and its
/// projections indexes, and the reader's position.
pub struct ArchitectureState {
    pub(super) root: PathBuf,
    pub(super) graph: Graph,
    /// The arc42 document, or why it could not be written.
    pub(super) doc: Result<Arc42Document, String>,
    /// The target architecture page and whether it is open instead of a chapter.
    pub(super) target: target::TargetView,
    pub(super) target_open: bool,
    /// Fitness rule findings and whether the Fitness rules page is open.
    pub(super) fitness: Result<Vec<svelo_engine::core::Finding>, String>,
    pub(super) fitness_open: bool,
    /// Quality goal assessments and whether the Quality goals page is open.
    pub(super) goals: Vec<svelo_engine::core::GoalAssessment>,
    pub(super) goals_open: bool,
    /// ADR-to-code drift report and whether the ADR drift page is open.
    pub(super) adr_drift: svelo_engine::core::AdrDriftReport,
    pub(super) adr_open: bool,
    pub(super) model: SourceModel,
    pub(super) deps: Vec<(usize, usize)>,
    pub(super) calls: Vec<(usize, usize)>,
    pub(super) calls_status: String,
    pub(super) chapter: u8,
    /// Per map kind (dependencies, calls, cycles).
    pub(super) maps: [MapState; 3],
    /// Path of the last export, or its error.
    pub(super) saved: String,
    /// The project's own arc42 text and its chapter editor.
    pub(super) editor: edit::Editor,
    /// `[arc42]` of the project: diagram format and hidden catalogue ids.
    pub(super) format: DiagramFormat,
    pub(super) hidden: Vec<String>,
    /// The diagram view is open instead of a chapter.
    pub(super) catalogue: bool,
    /// Why the last tick could not be written.
    pub(super) figure_error: String,
    /// Package map levels in the document (`[arc42] shown_diagrams`).
    pub(super) shown: Vec<String>,
    /// What the document is written from, to write it again after a tick.
    pub(super) config: Config,
    pub(super) report: Report,
    /// The newest rewrite started on this state (0: none); only its
    /// document is kept.
    write: u64,
}

/// Numbers rewrites across all states, so a rebuilt state (0) never takes
/// the document of a rewrite started before.
static WRITES: AtomicU64 = AtomicU64::new(0);

/// Build the tab state (writes the arc42 document, runs the call analysis).
pub(super) fn build_from(
    root: &Path,
    config: &Config,
    graph: Graph,
    report: &Report,
    calls: &CallAnalysis,
    lang: DocLang,
) -> ArchitectureState {
    let _span = svelo_engine::self_trace::tracing::info_span!("build_from").entered();
    // The document is written in the window's language (ADR 0008).
    let config = &Config {
        arc42: Arc42Config {
            lang,
            ..config.arc42.clone()
        },
        ..config.clone()
    };
    let doc = svelo_engine::arc42_document(root, config, &graph, report).map_err(|e| e.to_string());
    let model = SourceModel::new(&graph);
    let chapter = match &doc {
        Ok(d) if !d.chapters.iter().any(|c| c.number == 5) => {
            d.chapters.first().map_or(5, |c| c.number)
        }
        _ => 5,
    };
    let mut state = ArchitectureState {
        root: root.to_path_buf(),
        deps: projection::dependency_edges(&model, &graph),
        calls: projection::call_edges(&graph, calls),
        calls_status: calls.status.clone(),
        target: target::build(&graph, config),
        target_open: false,
        fitness: fitness::evaluate(root, config, &graph, report),
        fitness_open: false,
        goals: goals::evaluate(root, config, &graph, report),
        goals_open: false,
        adr_drift: adr_drift::evaluate(root, config, &graph, report),
        adr_open: false,
        graph,
        doc,
        model,
        chapter,
        maps: Default::default(),
        saved: String::new(),
        editor: edit::Editor::new(0, root).with_format(config.arc42.diagram_format),
        format: config.arc42.diagram_format,
        hidden: config.arc42.hidden_diagrams.clone(),
        catalogue: false,
        figure_error: String::new(),
        shown: config.arc42.shown_diagrams.clone(),
        config: config.clone(),
        report: report.clone(),
        write: 0,
    };
    snapshot_overrides(&mut state);
    state
}

/// `SVELO_DESKTOP_CHAPTER=<n>` and `SVELO_DESKTOP_ARC_SCOPE=<package>`
/// open a chapter and a building-block scope for snapshot runs.
#[cfg(feature = "snapshot")]
pub(super) fn snapshot_overrides(s: &mut ArchitectureState) {
    if let Some(n) = std::env::var("SVELO_DESKTOP_CHAPTER")
        .ok()
        .and_then(|n| n.parse().ok())
    {
        s.chapter = n;
    }
    s.catalogue = std::env::var("SVELO_DESKTOP_ARC_CATALOGUE").is_ok();
    // `SVELO_DESKTOP_ARC_TOGGLE=<id>:<0|1>@<project root>` ticks a
    // diagram off or on; only in that project, never in others the
    // snapshot run restores.
    if let Ok(spec) = std::env::var("SVELO_DESKTOP_ARC_TOGGLE")
        && let Some((tick, root)) = spec.rsplit_once('@')
        && let Some((id, on)) = tick.rsplit_once(':')
        && std::path::Path::new(root) == s.root
    {
        toggle_diagram(s, None, id, on == "1");
    }
    // `SVELO_DESKTOP_ARC_TARGET=1` opens the target architecture page;
    // `=<from>><to>[,<component>]` also selects that direction and opens
    // the component's details.
    if let Ok(spec) = std::env::var("SVELO_DESKTOP_ARC_TARGET") {
        s.target_open = true;
        let (pair, component) = spec.split_once(',').unwrap_or((&spec, ""));
        if let Some((from, to)) = pair.split_once('>') {
            s.target.selected = Some((from.into(), to.into()));
        }
        if !component.is_empty() {
            s.target.open.insert(component.into());
        }
    }
    // `SVELO_DESKTOP_ARC_GOALS=1` opens the quality goals page.
    if env_flag("SVELO_DESKTOP_ARC_GOALS") {
        s.goals_open = true;
        s.catalogue = false;
        s.target_open = false;
        s.fitness_open = false;
        s.adr_open = false;
    }
    // `SVELO_DESKTOP_ARC_ADR=1` opens the ADR drift page.
    if env_flag("SVELO_DESKTOP_ARC_ADR") {
        s.adr_open = true;
        s.catalogue = false;
        s.target_open = false;
        s.fitness_open = false;
        s.goals_open = false;
    }
    if let Ok(name) = std::env::var("SVELO_DESKTOP_ARC_SCOPE") {
        s.maps[Kind::Dependencies as usize].scope =
            s.graph.nodes.iter().position(|n| n.name == name);
    }
}

#[cfg(feature = "snapshot")]
fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.is_empty() && v != "0")
}

#[cfg(not(feature = "snapshot"))]
pub(super) fn snapshot_overrides(_: &mut ArchitectureState) {}

/// The derived visual of a chapter, as `renderArc42Derived`. Chapter 7
/// (deployment) and 4 (target model) are not native yet.
pub(super) fn derived(s: &ArchitectureState, chapter: u8) -> Option<Kind> {
    match chapter {
        5 if !s.graph.nodes.is_empty() => Some(Kind::Dependencies),
        6 if !s.calls.is_empty() => Some(Kind::Calls),
        11 if !s.graph.edges.is_empty() => Some(Kind::Cycles),
        _ => None,
    }
}

pub(super) fn labels(ui: &AppWindow) -> Labels {
    labels_in(&Texts::of(ui))
}

pub(super) fn labels_in(texts: &Texts) -> Labels {
    Labels {
        direct_root: texts.t("Files without a package").into(),
        direct: texts.t("direct files").into(),
        outside: texts.t("Other project packages").into(),
    }
}

/// The map of the open chapter, if it has one.
pub(super) fn current(s: &ArchitectureState, labels: &Labels) -> Option<(Kind, Map)> {
    let kind = derived(s, s.chapter)?;
    let edges = if kind == Kind::Calls {
        &s.calls
    } else {
        &s.deps
    };
    let map = visual::build(
        kind,
        &s.maps[kind as usize],
        &s.model,
        &s.graph,
        edges,
        labels,
    );
    Some((kind, map))
}

/// Show (`show`) or hide catalogue diagram `id`: writes `svelo.toml`,
/// then the document as the CLI would write it. A diagram of a chapter of
/// own text is chosen by name (`shown_diagrams`); off leaves it shown in
/// `hidden_diagrams` terms, it is only no longer expected there.
pub(super) fn toggle_diagram(
    s: &mut ArchitectureState,
    ui: Option<&AppWindow>,
    id: &str,
    show: bool,
) {
    if Arc42Config::level_of(id).is_some() {
        return toggle_level(s, ui, id, show);
    }
    let own = s.doc.as_ref().is_ok_and(|doc| {
        let chapter = doc.diagrams.iter().find(|d| d.id == id).map(|d| d.chapter);
        chapter.is_some_and(|n| !s.editor.chapter(doc, n).contains(MARKER))
    });
    let hidden = match own && !show {
        true => s.hidden.clone(),
        false => catalogue::hidden_after(&s.hidden, id, show),
    };
    let shown = match own {
        true => catalogue::hidden_after(&s.shown, id, !show),
        false => s.shown.clone(),
    };
    let lists = [
        ("hidden_diagrams", &hidden, &s.hidden),
        ("shown_diagrams", &shown, &s.shown),
    ];
    let written = lists
        .into_iter()
        .filter(|(_, new, old)| new != old)
        .try_for_each(|(key, new, _)| catalogue::write(&s.root, key, new));
    s.figure_error = written.err().unwrap_or_default();
    if s.figure_error.is_empty() {
        s.config.arc42.hidden_diagrams = hidden.clone();
        s.hidden = hidden;
        s.config.arc42.shown_diagrams = shown.clone();
        s.shown = shown;
        if let Ok(doc) = &mut s.doc {
            catalogue::place(doc, &s.config.arc42);
        }
    }
}

/// A package map level is written by the engine: list it in
/// `shown_diagrams`, then write the document again (off the UI thread).
fn toggle_level(s: &mut ArchitectureState, ui: Option<&AppWindow>, id: &str, show: bool) {
    let shown = catalogue::hidden_after(&s.shown, id, !show);
    if let Err(e) = catalogue::write(&s.root, "shown_diagrams", &shown) {
        s.figure_error = e;
        return;
    }
    s.figure_error = String::new();
    s.shown = shown;
    s.config.arc42.shown_diagrams = s.shown.clone();
    s.config.arc42.hidden_diagrams = s.hidden.clone();
    rewrite(s, ui);
}

/// After a language switch the document is written again in the window's
/// language.
pub(super) fn follow_language(s: &mut ArchitectureState, ui: &AppWindow, lang: DocLang) {
    if s.config.arc42.lang != lang {
        s.config.arc42.lang = lang;
        rewrite(s, Some(ui));
        // Drawn diagrams name their kinds in the window's language.
        if !s.editor.is_dirty() {
            s.editor.redraw();
        }
    }
}

/// Write the document again (off the UI thread unless snapshotting).
fn rewrite(s: &mut ArchitectureState, ui: Option<&AppWindow>) {
    s.write = WRITES.fetch_add(1, Ordering::Relaxed) + 1;
    let (root, config, graph, report) = (
        s.root.clone(),
        s.config.clone(),
        s.graph.clone(),
        s.report.clone(),
    );
    let write = move || {
        svelo_engine::arc42_document(&root, &config, &graph, &report).map_err(|e| e.to_string())
    };
    match ui {
        Some(ui) if !crate::tab_support::snapshot_mode() => {
            write_later(ui, s.editor.doc, s.write, write);
        }
        _ => s.doc = write(),
    }
}

/// Run `write` on a worker thread and give its document to document `doc`
/// ([`deliver`]).
fn write_later(
    ui: &AppWindow,
    doc: DocId,
    number: u64,
    write: impl FnOnce() -> Result<Arc42Document, String> + Send + 'static,
) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let job = crate::busy::start();
        let result = write();
        drop(job);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            if deliver(doc, number, result) && documents::active_id() == Some(doc) {
                crate::tab_support::update(&ui, |_: &mut ArchitectureState, _| ());
            }
        });
    });
}

/// Give rewrite `number`'s document to document `doc`'s state, active or
/// not, if it is that state's newest rewrite; true if it took it.
fn deliver(doc: DocId, number: u64, result: Result<Arc42Document, String>) -> bool {
    documents::with_state(doc, |st: &mut ArchitectureState| {
        let took = st.write == number;
        if took {
            st.doc = result;
            // A tick since the rewrite started is in `config`, not in its document.
            if let Ok(doc) = &mut st.doc {
                catalogue::place(doc, &st.config.arc42);
            }
        }
        took
    })
    .unwrap_or(false)
}

pub(super) fn open_scope(s: &mut ArchitectureState, kind: Kind, scope: Option<usize>) {
    s.maps[kind as usize] = MapState {
        scope,
        selected: None,
        relations: RELATIONS_PAGE,
    };
}

/// The tab state of the small layered fixture `py-layers`; with `dir`, its
/// analysis but the arc42 text of the project `dir`.
#[cfg(test)]
pub(super) fn fixture_state(dir: Option<&Path>) -> ArchitectureState {
    // One copy per test process: the state keeps its root, and the analysis
    // cache must not land in the source tree.
    static COPY: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let copy = COPY.get_or_init(|| crate::config_editor::tests::fixture("py-layers"));
    let root = copy.path().canonical().expect("fixture");
    let loaded = svelo_engine::load_config(None, &root).expect("config");
    let run = svelo_engine::analyze_run_quiet(&root, &loaded, svelo_engine::Level::Module)
        .expect("analysis");
    let calls = svelo_engine::analyze_calls(&root, &run.config);
    build_from(
        dir.unwrap_or(&root),
        &run.config,
        run.graph,
        &run.report,
        &calls,
        DocLang::De,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::report::diagram_section;

    /// Two ticks in quick succession whose first write finishes last,
    /// another project tab active meanwhile, then a re-analysis.
    #[test]
    fn only_the_newest_rewrite_lands_in_its_document_active_or_not() {
        let mut state = fixture_state(None);
        let (a, _) = documents::with_store(|s| s.open(&state.root));
        state.editor.doc = a;
        rewrite(&mut state, None);
        let older = state.write;
        rewrite(&mut state, None);
        let newer = state.write;
        let base = state.doc.clone().expect("document");
        let written = |scope: &str| {
            Ok(Arc42Document {
                scope: scope.into(),
                ..base.clone()
            })
        };
        documents::set_state(a, state);
        let other = tempfile::tempdir().expect("temp dir");
        documents::with_store(|s| s.open(other.path()));
        let scope = || {
            documents::with_state(a, |s: &mut ArchitectureState| {
                s.doc.as_ref().map(|d| d.scope.clone()).unwrap_or_default()
            })
        };
        assert!(deliver(a, newer, written("newer")), "not the active tab");
        assert!(!deliver(a, older, written("older")), "older, finished last");
        assert_eq!(scope().as_deref(), Some("newer"));
        // A re-analysis builds the state again.
        let mut rebuilt = fixture_state(None);
        rebuilt.editor.doc = a;
        documents::set_state(a, rebuilt);
        assert!(!deliver(a, newer, written("stale")), "started before it");
        assert_ne!(scope().as_deref(), Some("stale"));
    }

    /// What a map level shows is what its tick writes into the document:
    /// the same boxes with the same labels, overview and package level.
    #[test]
    fn a_ticked_map_level_writes_the_boxes_the_map_shows() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/py-layers");
        let root = dir.path();
        // py-layers: svelo.toml and src/<package>/<file>.py.
        std::fs::copy(fixture.join("svelo.toml"), root.join("svelo.toml")).expect("copy");
        for package in std::fs::read_dir(fixture.join("src"))
            .expect("src")
            .flatten()
        {
            let target = root.join("src").join(package.file_name());
            std::fs::create_dir_all(&target).expect("package dir");
            for file in std::fs::read_dir(package.path())
                .expect("package")
                .flatten()
            {
                std::fs::copy(file.path(), target.join(file.file_name())).expect("copy");
            }
        }
        let loaded = svelo_engine::load_config(None, root).expect("config");
        let run = svelo_engine::analyze_run_quiet(root, &loaded, svelo_engine::Level::Module)
            .expect("analysis");
        let calls = svelo_engine::analyze_calls(root, &run.config);
        let mut config = run.config.clone();
        config.arc42.shown_diagrams = vec!["building-blocks@app".into()];
        let mut s = build_from(root, &config, run.graph, &run.report, &calls, DocLang::De);
        let labels = Labels::of(DocLang::De);
        let app = s.graph.nodes.iter().position(|n| n.name == "app");
        assert!(app.is_some(), "the fixture has a package app");
        for (scope, id) in [(None, "building-blocks"), (app, "building-blocks@app")] {
            s.maps[Kind::Dependencies as usize].scope = scope;
            let (_, map) = current(&s, &labels).expect("chapter 5 map");
            let shown: Vec<&str> = map.shown.nodes.iter().map(|n| n.label.as_str()).collect();
            let doc = s.doc.as_ref().expect("document");
            let diagram = doc.diagrams.iter().find(|d| d.id == id).expect(id);
            let written: Vec<&str> = diagram.elements.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(written, shown, "{id}");
            let mut written: Vec<(String, String, usize)> = diagram
                .relations
                .iter()
                .map(|r| (r.from.clone(), r.to.clone(), r.count))
                .collect();
            let mut shown: Vec<(String, String, usize)> = map
                .shown
                .edges
                .iter()
                .map(|e| (format!("e{}", e.from), format!("e{}", e.to), e.count))
                .collect();
            written.sort();
            shown.sort();
            assert_eq!(written, shown, "{id}");
        }
    }

    /// A rewrite (language switch) starts, a diagram is ticked off, then
    /// the rewrite's document, written before the tick, arrives.
    #[test]
    fn a_rewrite_finished_after_a_tick_keeps_the_tick() {
        let mut state = fixture_state(None);
        rewrite(&mut state, None);
        let number = state.write;
        let before = state.doc.clone().expect("document");
        let diagram = before
            .diagrams
            .iter()
            .find(|d| d.shown && Arc42Config::level_of(&d.id).is_none())
            .expect("a shown catalogue diagram")
            .clone();
        // The tick writes svelo.toml: not into the fixture.
        let dir = tempfile::tempdir().expect("temp dir");
        state.root = dir.path().to_path_buf();
        let (a, _) = documents::with_store(|s| s.open(dir.path()));
        state.editor.doc = a;
        toggle_diagram(&mut state, None, &diagram.id, false);
        assert_eq!(state.figure_error, "");
        documents::set_state(a, state);
        assert!(deliver(a, number, Ok(before)), "newest rewrite");
        documents::with_state(a, |s: &mut ArchitectureState| {
            let doc = s.doc.as_ref().expect("document");
            let d = doc.diagrams.iter().find(|d| d.id == diagram.id).unwrap();
            assert!(!d.shown, "{} shown again", d.id);
            let section = diagram_section(&diagram, s.format);
            assert!(doc.chapters.iter().all(|c| !c.markdown.contains(&section)));
        })
        .expect("state");
    }
}
