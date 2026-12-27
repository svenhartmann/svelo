//! Document tabs in the window: open a project, analyse it on a worker
//! thread, switch, close. The store itself is [`documents`]. Opening,
//! switching and closing update the recent list, the session and the
//! project's last view in the settings (`session`).
//!
//! Every tab's `show(ui, &Loaded)` runs when a document with a finished
//! analysis becomes active: after its analysis and on every switch. Tabs
//! that keep their state in [`documents`] only push it again then.

mod analysis;
mod session;
mod tabs;

use std::path::PathBuf;

use slint::SharedString;

use crate::documents::{self, Status, SubProject, with_store};
use crate::documents_set::{Target, target};
use crate::settings_view_ui;
use crate::tab_support::{Texts, model as vec_model};
use crate::ui::{AppWindow, DocItem, SubProjectItem};

pub use crate::tab_support::with_ui;
pub use session::{push_recent, save_view};

/// Register the callbacks of the document strip and of every tab.
pub fn wire(ui: &AppWindow) {
    tabs::LazyTabs::wire_tabs(ui);
    analysis::wire(ui, refresh, push_strip);
    ui.on_select_doc(with_ui(ui, |ui, i: i32| activate(ui, index(i))));
    ui.on_open_sub_project(with_ui(ui, |ui, i: i32| open_sub_project(ui, index(i))));
    let add = with_ui(ui, |ui, ()| pick_folder(ui));
    ui.on_add_doc(move || add(()));
    let strip = with_ui(ui, |ui, ()| push_strip(ui));
    documents::on_dirty_changed(move || strip(()));
    session::wire_errors(ui);
}

pub fn index(i: i32) -> usize {
    usize::try_from(i).unwrap_or(usize::MAX)
}

/// Notice 16 reads "Could not open: …" (`ui/app.slint`).
const OPEN_FAILED: i32 = 16;

/// Open a project folder, or a project set file, as the active document;
/// analyse it if it is new. A set file that is not valid is a notice.
pub fn open(ui: &AppWindow, path: PathBuf) {
    settings_view_ui::flush_typing();
    let target = match target(&path) {
        Ok(t) => t,
        Err(e) => {
            analysis::log_open_error(&path, &e);
            ui.set_notice_kind(OPEN_FAILED);
            ui.set_notice(e.into());
            return;
        }
    };
    save_view(ui);
    let (id, new, root, entry) = with_store(|s| match target {
        Target::Folder(root) => {
            let (id, new) = s.open(&root);
            (id, new, root.clone(), root)
        }
        Target::Set {
            file,
            primary,
            name,
        } => {
            let (id, new) = s.open_set(&file, &primary, &name);
            (id, new, primary, file)
        }
    });
    if new {
        session::seed_view(id, &entry);
        analysis::spawn(ui, id, root, refresh, push_strip);
    }
    session::add_recent(&entry);
    session::record_session();
    push_recent(ui);
    refresh(ui);
}

/// Show the document at tab `index`.
pub fn activate(ui: &AppWindow, index: usize) {
    // Settings text typed for the document shown so far goes to it.
    settings_view_ui::flush_typing();
    save_view(ui);
    if with_store(|s| s.activate(index)) {
        session::record_session();
        refresh(ui);
    }
}

/// Close the document at tab `index`, or every document (`None`), without
/// asking; `shell_ui` asks about unsaved changes first. The window shows
/// the next document once, not each one closed on the way.
pub fn close(ui: &AppWindow, index: Option<usize>) {
    save_view(ui);
    let docs: Vec<_> = with_store(|s| match index {
        Some(i) => s.close(i).into_iter().collect(),
        None => std::iter::from_fn(|| s.close(0)).collect(),
    });
    if docs.is_empty() {
        return;
    }
    // Drop the documents' state before the window shows the next one.
    drop(docs);
    session::record_session();
    refresh(ui);
}

fn open_sub_project(ui: &AppWindow, index: usize) {
    ui.set_projects_open(false);
    let root = with_store(|s| {
        let doc = s.active()?;
        Some(documents::project_root(&doc.root, doc.projects.get(index)?))
    });
    if let Some(root) = root {
        open(ui, root);
    }
}

fn pick_folder(ui: &AppWindow) {
    let start = with_store(|s| s.active().map(|d| d.root.clone()));
    let mut dialog = rfd::FileDialog::new().set_title(ui.get_open_title().as_str());
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    if let Some(dir) = dialog.pick_folder() {
        open(ui, dir);
    }
}

fn push_strip(ui: &AppWindow) {
    let (items, active) = with_store(|s| {
        let items: Vec<DocItem> = s
            .docs()
            .iter()
            .map(|d| DocItem {
                name: d.name.as_str().into(),
                path: d.root.display().to_string().into(),
                loading: d.status == Status::Loading,
                failed: matches!(d.status, Status::Failed(_)),
                dirty: d.is_dirty(),
            })
            .collect();
        (items, s.active_index())
    });
    ui.set_docs(vec_model(items));
    ui.set_active_doc(active.map_or(-1, |i| i as i32));
}

/// Show the active document: strip, header, status and every tab.
pub fn refresh(ui: &AppWindow) {
    tabs::reset_shown();
    push_strip(ui);
    ui.set_projects_open(false);
    let doc = with_store(|s| {
        s.active().map(|d| {
            let projects: Vec<SubProject> = d.projects.clone();
            (
                d.id,
                d.name.clone(),
                d.root.clone(),
                d.status.clone(),
                d.analysis.clone(),
                projects,
            )
        })
    });
    let Some((id, name, root, status, analysis, projects)) = doc else {
        tabs::reset_empty(ui);
        ui.set_has_doc(false);
        ui.set_loading(false);
        ui.set_error(SharedString::new());
        ui.set_status(SharedString::new());
        ui.set_root_path(SharedString::new());
        ui.set_project(SharedString::new());
        ui.set_sub_projects(vec_model(Vec::new()));
        return;
    };
    let key = (id, documents::generation(id));
    ui.set_has_doc(true);
    ui.set_project(name.into());
    ui.set_root_path(root.display().to_string().into());
    ui.set_status(root.display().to_string().into());
    ui.set_loading(status == Status::Loading);
    ui.set_error(match status {
        Status::Failed(e) => e.into(),
        _ => SharedString::new(),
    });
    let texts = Texts::of(ui);
    ui.set_sub_projects(vec_model(projects.into_iter().map(|p| SubProjectItem {
        name: p.name.into(),
        kind: texts.t(&p.kind).into(),
        path: p.path.into(),
    })));
    tabs::restore_view(ui);
    if let Some(analysis) = analysis {
        tabs::show_tabs(ui, key, &analysis.loaded());
    } else {
        tabs::reset_empty(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::analysis::{Run, analyze, guarded};
    use super::session::session_of;
    use super::tabs::*;
    use super::*;
    use std::path::Path;
    use std::sync::Arc;
    use svelo_engine::core::CanonicalPath;
    use svelo_engine::{Level, analyze_run_quiet, load_config};

    use crate::documents::DocId;
    use crate::panes::Layout;
    use crate::tab_support::Shared;

    /// A panicking analysis still ends in a result, so the document leaves
    /// "Loading" and shows the panic as its error.
    #[test]
    fn a_panicking_analysis_becomes_the_error() {
        let result: Result<(), String> = guarded(|| panic!("parser blew up"));
        assert_eq!(result, Err("parser blew up".to_string()));
    }

    /// The Rust index starts a second analysis while the first runs; the
    /// first, without rust-analyzer data, finishes last.
    #[test]
    fn only_the_newest_analysis_lands_in_its_document() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (id, _) = with_store(|s| s.open(dir.path()));
        let first = Run::start(id);
        let second = Run::start(id);
        assert_eq!(Run::land(id, second, Err("second".into())), Some(true));
        assert_eq!(Run::land(id, first, Err("first".into())), None, "older run");
        let status = with_store(|s| s.get_mut(id).map(|d| d.status.clone()));
        assert_eq!(status, Some(Status::Failed("second".into())));
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/es-set")
            .join(name)
            .canonical()
            .expect("fixture")
    }

    #[test]
    fn a_set_file_is_a_set_and_a_folder_a_folder() {
        let (set, infra) = (fixture("search.svelo-set.toml"), fixture("infra"));
        assert_eq!(target(&infra), Ok(Target::Folder(infra.clone())));
        assert_eq!(
            target(&set),
            Ok(Target::Set {
                file: set,
                primary: infra,
                name: "search".into()
            })
        );
    }

    #[test]
    fn a_broken_set_file_is_an_error_text_not_a_crash() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bad = dir.path().join("bad.svelo-set.toml");
        std::fs::write(&bad, "projects = 3").expect("write");
        let Err(text) = target(&bad) else {
            panic!("expected an error");
        };
        assert!(!text.is_empty());
        assert!(target(&dir.path().join("missing.svelo-set.toml")).is_err());
    }

    #[test]
    fn the_analysis_of_a_set_lists_its_members_as_projects() {
        let (set, infra) = (fixture("search.svelo-set.toml"), fixture("infra"));
        let (_, projects) = analyze(&infra, Some(&set), &Shared::new()).expect("analysis");
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["infra", "adapter"]);
        assert_eq!(
            documents::project_root(&infra, &projects[1]),
            fixture("adapter")
        );
    }

    #[test]
    fn the_session_and_recent_list_keep_the_set_file() {
        let (set, infra) = (fixture("search.svelo-set.toml"), fixture("infra"));
        let mut s = documents::Store::default();
        s.open_set(&set, &infra, "search");
        s.open(&infra);
        let session = session_of(&s);
        assert_eq!(session.documents, [set, infra]);
        assert_eq!(session.active, 1);
    }

    /// A set file that cannot be opened must not say "Could not save the changes".
    #[test]
    fn an_open_error_has_its_own_notice_text() {
        assert_ne!(OPEN_FAILED, 2, "2 is the save error");
        let slint = include_str!("../../svelo-desktop-ui/ui/app.slint");
        let line = format!(
            "root.notice-kind == {OPEN_FAILED} {{ return @tr(\"Could not open: {{}}\", root.notice); }}"
        );
        assert!(slint.contains(&line), "{line}");
    }

    #[test]
    fn the_open_error_notice_has_german_text() {
        let de = crate::tab_support::texts_check::po_de();
        let text = de.get("Could not open: {}").map_or("", String::as_str);
        assert!(text.contains("{}") && !text.is_empty(), "{text:?}");
    }

    #[test]
    fn an_analysis_error_stays_the_error() {
        let result: Result<(), String> = guarded(|| Err("no config".into()));
        assert_eq!(result, Err("no config".to_string()));
    }

    /// Guard: "Analyze again" (a second landed analysis) drops the shared flow, so Screens, Domain
    /// and Access recompute it from the changed sources; there is no separate staleness check.
    #[test]
    fn a_new_analysis_drops_the_shared_flow() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (id, _) = with_store(|s| s.open(dir.path()));
        let runs = std::cell::Cell::new(0);
        let flow = || {
            let slot = Shared::<Arc<Result<svelo_engine::core::UiFlow, String>>>::active();
            slot.get_or_init(|| {
                runs.set(runs.get() + 1);
                Arc::new(Err("flow".into()))
            });
        };
        for _ in 0..2 {
            let run = Run::start(id);
            let analysis = analyze(dir.path(), None, &Shared::new()).expect("analysis");
            assert_eq!(Run::land(id, run, Ok(analysis)), Some(true));
            flow();
            flow();
        }
        assert_eq!(runs.get(), 2, "once per analysis");
    }

    /// Regression: `StartState::push` calls `memo::keep` -> `panes_ui::change` ->
    /// `panes_ui::sync` while `RefCell<StartState>` is mutably borrowed.
    /// `LazyTabs::claim_visible` must only claim each visible tab once per
    /// `(DocId, generation)` so `on_sync` never re-enters an already-shown tab.
    #[test]
    fn lazy_tabs_claim_each_kind_once_per_document_generation() {
        LAZY_SHOWN.with_borrow_mut(|s| *s = LazyShown::default());
        let doc_a = DocId::default();
        let mut layout = Layout::default();
        layout.navigate("start");

        assert_eq!(LazyTabs::claim_visible((doc_a, 0), &layout), vec!["start"]);
        // Re-syncing the same layout (e.g. memo::keep updating tab.world) must not re-claim.
        assert!(LazyTabs::claim_visible((doc_a, 0), &layout).is_empty());

        // Switching to a new lazy tab claims only that tab; returning to start is a no-op.
        layout.navigate("services");
        assert_eq!(
            LazyTabs::claim_visible((doc_a, 0), &layout),
            vec!["services"]
        );
        layout.navigate("start");
        assert!(LazyTabs::claim_visible((doc_a, 0), &layout).is_empty());

        // Database and Elasticsearch share one show pair.
        layout.navigate("database");
        assert_eq!(
            LazyTabs::claim_visible((doc_a, 0), &layout),
            vec!["database"]
        );
        layout.navigate("elasticsearch");
        assert!(LazyTabs::claim_visible((doc_a, 0), &layout).is_empty());

        // A new generation (re-analysis) re-claims the currently visible tab.
        layout.navigate("start");
        assert_eq!(LazyTabs::claim_visible((doc_a, 1), &layout), vec!["start"]);
    }

    #[test]
    fn lazy_tabs_claim_visible_handles_split_panes_doc_switch_and_non_lazy_tabs() {
        LAZY_SHOWN.with_borrow_mut(|s| *s = LazyShown::default());
        let doc_a = DocId::default();
        let doc_b = with_store(|s| s.open(Path::new("/tmp/svelo-lazy-test-b")).0);
        let mut layout = Layout::default();
        layout.navigate("graph");
        assert!(LazyTabs::claim_visible((doc_a, 0), &layout).is_empty());

        layout.navigate("database");
        let _ = layout.split_right(Some("elasticsearch"), None);
        assert_eq!(
            LazyTabs::claim_visible((doc_a, 0), &layout),
            vec!["database"]
        );

        let _ = layout.split_right(Some("quality"), None);
        assert_eq!(
            LazyTabs::claim_visible((doc_a, 0), &layout),
            vec!["quality"]
        );

        // Switching document resets claimed tabs and claims all visible lazy tabs once.
        let claimed = LazyTabs::claim_visible((doc_b, 0), &layout);
        assert_eq!(claimed, vec!["database", "quality"]);
    }

    #[test]
    fn index_converts_non_negative_and_rejects_negative() {
        assert_eq!(index(0), 0);
        assert_eq!(index(7), 7);
        assert_eq!(index(-1), usize::MAX);
    }

    #[test]
    fn documents_ui_and_submodules_keep_non_child_fan_out_below_twelve() {
        use std::collections::{BTreeMap, HashSet};
        use svelo_engine::core::NodeKind;

        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let loaded = load_config(None, crate_dir).expect("desktop config");
        let run = analyze_run_quiet(crate_dir, &loaded, Level::File).expect("file graph");
        let nodes: BTreeMap<_, _> = run.graph.nodes.iter().map(|n| (n.id, n)).collect();
        let mut out: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
        for edge in &run.graph.edges {
            let (Some(from), Some(to)) = (nodes.get(&edge.from), nodes.get(&edge.to)) else {
                continue;
            };
            if from.id == to.id || from.kind != NodeKind::File || to.kind != NodeKind::File {
                continue;
            }
            let prefix = format!("{}/", from.name.trim_end_matches(".rs"));
            let is_test = to.name.ends_with("_tests.rs")
                || to.name.ends_with("_check.rs")
                || to.name.contains("/tests/");
            if !to.name.starts_with(&prefix) && !is_test {
                out.entry(from.name.as_str()).or_default().insert(&to.name);
            }
        }
        let targets: Vec<&str> = run
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::File)
            .map(|n| n.name.as_str())
            .filter(|p| {
                let rel = p.strip_prefix("src/").unwrap_or(p);
                (rel == "documents_ui.rs" || rel.starts_with("documents_ui/"))
                    && !rel.ends_with("_tests.rs")
            })
            .collect();
        assert!(!targets.is_empty(), "expected documents_ui files in graph");
        for file in targets {
            let rel = file.strip_prefix("src/").unwrap_or(file);
            let extra = usize::from(
                std::fs::read_to_string(crate_dir.join("src").join(rel))
                    .unwrap_or_default()
                    .contains("svelo_engine"),
            );
            let fan_out = out.get(file).map_or(0, HashSet::len) + extra;
            assert!(
                fan_out < 12,
                "{file} non-child fan_out={fan_out} must be < 12"
            );
        }
    }
}
