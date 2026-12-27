//! Background document analysis worker, run-generation tracking, and
//! re-analysis wiring for `documents_ui`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use slint::ComponentHandle;
use svelo_engine::{Level, analyze_run_quiet, collect_review_sources, load_config};

use crate::context::Analysis;
use crate::documents::{self, DocId, Status, SubProject, with_store};
use crate::documents_set;
use crate::reanalyze_ui;
use crate::tab_support::{self, Shared, Topology, with_ui};
use crate::ui::AppWindow;

/// Register re-analysis triggers: manual retry, file watcher, and background
/// rust-analyzer completion.
pub(super) fn wire(ui: &AppWindow, on_active: fn(&AppWindow), on_inactive: fn(&AppWindow)) {
    let again = with_ui(ui, move |ui, ()| {
        if let Some((id, root)) = reanalyze_ui::admit(ui) {
            spawn(ui, id, root, on_active, on_inactive);
        }
    });
    ui.on_analyze_again(move || again(()));
    reanalyze_ui::watch(ui);
    // The window opens without waiting for rust-analyzer. Once its run for
    // a root is done, that root's documents are analysed again; the views
    // keep showing the first analysis meanwhile.
    let weak = ui.as_weak();
    svelo_engine::index_rust_in_background(move |root| {
        let (weak, root) = (weak.clone(), root.to_path_buf());
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let docs = with_store(|s| {
                s.docs()
                    .iter()
                    .map(|d| (d.id, d.root.clone()))
                    .collect::<Vec<_>>()
            });
            for (id, _) in docs.into_iter().filter(|(_, r)| *r == root) {
                spawn(&ui, id, root.clone(), on_active, on_inactive);
            }
        });
    });
}

pub(super) fn log_open_error(path: &Path, err: &str) {
    svelo_engine::self_trace::tracing::error!(path = %path.display(), "open failed: {err}");
}

/// The analysis of one document, as the CLI runs it, plus the monorepo's
/// sub-projects. Blocking: runs on a worker thread.
pub(super) fn analyze(
    root: &Path,
    set: Option<&Path>,
    topology: &Shared<Topology>,
) -> Result<(Analysis, Vec<SubProject>), String> {
    let loaded = load_config(None, root).map_err(|e| e.to_string())?;
    let run = analyze_run_quiet(root, &loaded, Level::Module).map_err(|e| e.to_string())?;
    // Git evidence for review priorities; without it the churn component
    // is zero, as in the CLI.
    let named = (&run.graph, &run.source_names);
    let sources = collect_review_sources(root, &run.config, named, &run.config.review.git_since)
        .unwrap_or_default();
    // Read once per document; the Services tab reuses the same slot.
    let projects = match (&*tab_support::topology(topology, root, set), set) {
        (Ok(_), Some(set)) => svelo_engine::read_project_set(set)
            .map(|s| documents_set::members(&s.projects))
            .unwrap_or_default(),
        (Ok(t), None) => documents::build_units(t),
        (Err(_), _) => Vec::new(),
    };
    let analysis = Analysis {
        root: root.to_path_buf(),
        run,
        sources,
    };
    Ok((analysis, projects))
}

/// Numbers analysis runs across all documents.
static RUNS: AtomicU64 = AtomicU64::new(0);

/// The newest analysis run started for a document; only its result is
/// kept (a run started before the Rust index was done may finish last).
pub(super) struct Run(u64);

impl Run {
    /// Number a new analysis run of document `id`; it is now the newest.
    pub(super) fn start(id: DocId) -> u64 {
        let run = RUNS.fetch_add(1, Ordering::Relaxed) + 1;
        documents::set_state(id, Run(run));
        run
    }

    /// Give analysis `run`'s result to document `id`; whether `id` is the
    /// active document, `None` if the result was dropped.
    pub(super) fn land(
        id: DocId,
        run: u64,
        result: Result<(Analysis, Vec<SubProject>), String>,
    ) -> Option<bool> {
        if documents::with_state(id, |r: &mut Run| r.0) != Some(run) {
            return None;
        }
        Some(with_store(|s| {
            let Some(doc) = s.get_mut(id) else {
                return false;
            };
            match result {
                Ok((analysis, projects)) => {
                    if doc.analysis.is_some() {
                        doc.forget_derived();
                    }
                    doc.analysis = Some(Arc::new(analysis));
                    doc.projects = projects;
                    doc.status = Status::Ready;
                }
                Err(e) => {
                    svelo_engine::self_trace::tracing::error!("analysis failed: {e}");
                    doc.status = Status::Failed(e);
                }
            }
            s.active().is_some_and(|d| d.id == id)
        }))
    }
}

/// Analyse document `id` on a worker; the newest run's result lands.
pub(super) fn spawn(
    ui: &AppWindow,
    id: DocId,
    root: PathBuf,
    on_active: fn(&AppWindow),
    on_inactive: fn(&AppWindow),
) {
    let run = Run::start(id);
    let topology = Shared::<Topology>::new();
    documents::set_state(id, topology.clone());
    let weak = ui.as_weak();
    let name = "desktop: analyze project";
    let at = root.clone();
    let set = documents_set::active_set_of(id);
    let work = tab_support::traced(&at, name, move || analyze(&root, set.as_deref(), &topology));
    std::thread::spawn(move || {
        // Taken first, so edits during the analysis count as changes.
        let baseline = reanalyze_ui::fingerprint(&at);
        let result = guarded(work);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                finished(&ui, id, run, (result, baseline), on_active, on_inactive);
            }
        });
    });
}

/// Run a document's analysis on its worker thread. A panic becomes the
/// document's error, so it leaves "Loading" either way.
pub(super) fn guarded<T>(analyze: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    tab_support::catch(analyze).and_then(|r| r)
}

type Landing = (Result<(Analysis, Vec<SubProject>), String>, Option<String>);

fn finished(
    ui: &AppWindow,
    id: DocId,
    run: u64,
    (result, baseline): Landing,
    on_active: fn(&AppWindow),
    on_inactive: fn(&AppWindow),
) {
    let Some(active) = Run::land(id, run, result) else {
        return;
    };
    reanalyze_ui::landed(ui, id, baseline);
    if active {
        on_active(ui);
    } else {
        on_inactive(ui);
    }
    #[cfg(feature = "snapshot")]
    if with_store(|s| s.docs().iter().all(|d| d.status != Status::Loading)) {
        crate::snapshot::schedule(ui);
    }
}
