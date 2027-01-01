//! End-to-end check of the real window on Slint's testing backend: open a
//! copy of `examples/service-shop`, wait for its analysis on the worker
//! thread, then click every view in the view bar by its label (as a user
//! would, found through the accessibility tree) and check the view opens.
//! Then edit the Architecture chapter as formatted text: a click into the
//! editor, typed keys, Enter and the bold shortcut; save it from the save
//! bar into a new `arc42.md` and see the notice.
//!
//! Slint keeps one event-loop proxy per process, and the analysis reaches
//! the window through `invoke_from_event_loop`; so this is one test that
//! walks the whole journey, not one per view. Settings go to a temporary
//! file, never to the user's.

use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Model};

use crate::documents::{self, Status, with_store};
use crate::ui::{
    AppWindow, ArchitectureData, DatabaseData, DbModel, DomainData, RichData, ScreensData,
    ServicesData, StartData,
};
use crate::{
    compare_ui, documents_ui, format, review_decisions_ui, screens_ui, settings_file, shell_ui,
};

/// The analysis of the small example takes a few seconds; a debug build
/// on a busy machine more.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Every view of the view bar: its id (`AppWindow::tab`) and English label.
const VIEWS: [(&str, &str); 13] = [
    ("start", "Start"),
    ("architecture", "Architecture"),
    ("graph", "Graph"),
    ("dsm", "Matrix"),
    ("calls", "Calls"),
    ("services", "Services"),
    ("database", "Data"),
    ("runtime", "Runtime"),
    ("screens", "Screens"),
    ("access", "Access layers"),
    ("domain", "Domain"),
    ("quality", "Quality"),
    ("security", "Security"),
];

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("target dir");
    for entry in std::fs::read_dir(from)
        .expect("example is readable")
        .flatten()
    {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            // An analysis cache left by a manual run is not part of the example.
            if entry.file_name() != ".svelo" {
                copy_dir(&path, &target);
            }
        } else {
            std::fs::copy(&path, &target).expect("file copied");
        }
    }
}

/// The view bar's tab with `label`: the visible text of the tab (each tab
/// also holds a hidden bold copy for sizing, at the same place).
fn view_tab(ui: &AppWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(ui, label)
        .find(|e| e.size().width > 0.0)
        .unwrap_or_else(|| panic!("no element labelled {label:?}"))
}

/// Status of the only open document.
fn status() -> Option<Status> {
    with_store(|s| s.docs().first().map(|d| d.status.clone()))
}

/// The views shown after each click, the chapter draft after editing and
/// the notice after saving it.
type Walk = (Vec<String>, String, String);

thread_local! {
    /// What the walk through the views found, set on the event loop.
    static OUTCOME: RefCell<Option<Result<Walk, String>>> = const { RefCell::new(None) };
    /// Edit was clicked; the next step clicks into the editor.
    static EDITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The editor was clicked into; the next step types.
    static CLICKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The views shown after each click, once clicked.
    static VIEWS_SHOWN: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    /// Interactive regression checks ran once Start and Architecture loaded.
    static REGRESSIONS_DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A key press and release, then a moment as between a person's keys
/// (pending pointer handling and timers run in it).
fn key(ui: &AppWindow, text: impl Into<slint::SharedString>) {
    let text = text.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(80));
}

fn type_text(ui: &AppWindow, text: &str) {
    for c in text.chars() {
        key(ui, c.to_string());
    }
}

/// Chapter 1 shows in its editor: click into its last block (the empty
/// one to type in after the generated text) and type there; the draft.
/// `None` while the chapter is still being written (a worker writes it).
fn edit_chapter(ui: &AppWindow) -> Option<Result<String, String>> {
    view_tab(ui, "Architecture").mock_single_click(PointerEventButton::Left);
    // Chapter 1: its editor is in view (chapter 5's map fills the page);
    // its blocks are placed by the next step.
    let d = ui.global::<ArchitectureData>();
    if d.get_model().chapter != 1 {
        d.invoke_select_chapter(1);
        return None;
    }
    ElementHandle::find_by_element_type_name(ui, "RichBlock").find(|e| e.size().width > 0.0)?;
    // The chapter opens to read; Edit opens the editor.
    if !EDITING.replace(true) {
        return click(ui, "Edit").err().map(Err);
    }
    // The click places the input at the caret on the event loop's next
    // turn, as between a person's click and key.
    if !CLICKED.replace(true) {
        return click_into_editor(ui).err().map(Err);
    }
    Some(type_into_editor(ui))
}

/// The visible button labelled `label`.
fn click(ui: &AppWindow, label: &str) -> Result<(), String> {
    ElementHandle::find_by_accessible_label(ui, label)
        .find(|e| e.size().width > 0.0)
        .ok_or_else(|| format!("no button {label:?}"))?
        .mock_single_click(PointerEventButton::Left);
    Ok(())
}

/// Save from the save bar; the project has no arc42 text, so it asks
/// where and the first answer creates `arc42.md`. The notice shown.
fn save_chapter(ui: &AppWindow) -> Result<String, String> {
    click(ui, "Save")?;
    click(ui, "arc42.md in the project folder")?;
    Ok(format!("{} {}", ui.get_notice_kind(), ui.get_notice()))
}

fn click_into_editor(ui: &AppWindow) -> Result<(), String> {
    let block = ElementHandle::find_by_element_type_name(ui, "RichBlock")
        .filter(|e| e.size().width > 0.0)
        .last()
        .ok_or("no editable block in the chapter editor")?;
    let (at, size) = (block.absolute_position(), block.size());
    let point = slint::LogicalPosition::new(at.x + 20.0, at.y + size.height - 6.0);
    for event in [
        WindowEvent::PointerMoved { position: point },
        WindowEvent::PointerPressed {
            position: point,
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: point,
            button: PointerEventButton::Left,
        },
    ] {
        ui.window().dispatch_event(event);
    }
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
    Ok(())
}

fn type_into_editor(ui: &AppWindow) -> Result<String, String> {
    // Under `ui-live` (interpreted UI) the first key after the editor opens
    // never reaches its input, with or without the click into it (measured:
    // "Neu" arrived as "eu", RichData.type saw "e", "u"); a modifier key
    // goes first, so every typed character counts. Without this line the
    // test is red under `ui-live`. The compiled build keeps no workaround, so
    // a lost first key still fails there.
    #[cfg(feature = "ui-live")]
    key(ui, Key::Shift);
    type_text(ui, "Neu");
    key(ui, Key::Return);
    // Bold: Control, which Slint reads as Command on macOS.
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    key(ui, "b");
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    type_text(ui, "x");
    Ok(ui.global::<ArchitectureData>().get_draft().to_string())
}

/// Exercise crash-prone interactive flows on the real wired window:
/// Start clicks (`memo::keep`), Split-View + Follow-Left reveals from Start
/// and Architecture, out-of-bounds `RichData::take_over`, Services highlight
/// clear, Screens↔Domain shared role sync, stale Compare/Review guards, and
/// `DatabaseData` reset on document switch.
fn exercise_regressions(ui: &AppWindow, second_project: &Path) -> Result<(), String> {
    // 1. Start clicks (memo::keep) + Split-View + Follow-Left source_graph.
    ui.invoke_navigate("start".into());
    let start = ui.global::<StartData>();
    start.invoke_pick_area(1);
    start.invoke_set_lens(1);
    start.invoke_set_kpi(1);
    ui.invoke_split_view("dsm".into());
    ui.invoke_toggle_follow();
    ui.invoke_focus_pane(1);
    start.invoke_source_graph();

    // 2. Architecture Split-View + Follow-Left reveal + RichData bounds.
    ui.invoke_focus_pane(0);
    ui.invoke_navigate("architecture".into());
    ui.invoke_focus_pane(1);
    ui.invoke_navigate("dsm".into());
    let arch = ui.global::<ArchitectureData>();
    let first_node = with_store(|s| {
        s.active()?
            .analysis
            .as_ref()?
            .run
            .graph
            .nodes
            .first()
            .map(|n| n.name.clone())
    });
    if let Some(name) = first_node {
        arch.invoke_target_reveal(name.into());
    }
    arch.invoke_card_action();
    let rich = ui.global::<RichData>();
    rich.invoke_take_over(-1);
    rich.invoke_take_over(999);

    // 3. Services highlight clear + Screens↔Domain shared role sync.
    ui.global::<ServicesData>().invoke_clear_pattern_highlight();
    ui.global::<ScreensData>().invoke_select_role(1);
    if screens_ui::shared_role() != Some(1) {
        return Err("Screens role selection did not update shared_role".into());
    }
    ui.global::<DomainData>().invoke_select_role(0);
    if screens_ui::shared_role() != Some(0) {
        return Err("Domain role selection did not update shared_role".into());
    }

    // 4. Stale Compare/Review dialog guards + DatabaseData reset on doc switch.
    review_decisions_ui::check_stale_close_invalidates_run(ui);
    let doc_0 = documents::active_id().ok_or("no active doc 0")?;
    ui.global::<DatabaseData>().set_model(DbModel {
        state: 1,
        ..Default::default()
    });
    documents_ui::open(ui, second_project.to_path_buf());
    if ui.global::<DatabaseData>().get_model().state != 0 {
        return Err("DatabaseData was not reset on document switch".into());
    }
    compare_ui::check_stale_doc_error_closes_dialog(ui, doc_0);

    // Return to Doc 0 in single-pane layout for the chapter edit + save check.
    ui.invoke_select_doc(0);
    ui.invoke_close_pane(1);
    Ok(())
}

/// Wait for Start and Architecture states, then run [`exercise_regressions`] once.
/// Returns `Ok(true)` once done, `Ok(false)` while still waiting for worker threads.
fn run_regressions(
    ui: &AppWindow,
    started: Instant,
    second_project: &Path,
) -> Result<bool, String> {
    if REGRESSIONS_DONE.get() {
        return Ok(true);
    }
    let ready = documents::with_active_state(|_: &mut crate::start_ui::StartState| ()).is_some()
        && documents::with_active_state(|_: &mut crate::architecture_ui::ArchitectureState| ())
            .is_some();
    if !ready {
        return if started.elapsed() < TIMEOUT {
            Ok(false)
        } else {
            Err(format!("tab states not ready after {TIMEOUT:?}"))
        };
    }
    REGRESSIONS_DONE.set(true);
    exercise_regressions(ui, second_project)?;
    Ok(false)
}

fn step_ready(
    ui: &AppWindow,
    started: Instant,
    second_project: &Path,
) -> Option<Result<Walk, String>> {
    if VIEWS_SHOWN.with_borrow(Option::is_none) {
        // SPEC: R2, R3 — eager telemetry populates on load; expanded rail is 224px wide.
        assert_eq!(ui.get_body_left(), 224.0, "ready doc keeps 224px body-left");
        let telemetry = ui.get_telemetry();
        assert!(
            telemetry.measured && telemetry.cycles_known,
            "telemetry header must populate eagerly before Start is visited: {telemetry:?}"
        );
        let views = VIEWS
            .iter()
            .map(|(_, label)| {
                view_tab(ui, label).mock_single_click(PointerEventButton::Left);
                ui.get_tab().to_string()
            })
            .collect();
        VIEWS_SHOWN.set(Some(views));
    }
    match run_regressions(ui, started, second_project) {
        Ok(false) => return None,
        Err(e) => return Some(Err(e)),
        Ok(true) => {}
    }
    let draft = match edit_chapter(ui) {
        None if started.elapsed() < TIMEOUT => return None,
        None => Err(format!("no chapter to edit after {TIMEOUT:?}")),
        Some(draft) => draft,
    };
    let views = VIEWS_SHOWN.take().unwrap_or_default();
    Some(draft.and_then(|draft| Ok((views, draft, save_chapter(ui)?))))
}

/// One step on the event loop: advance the mock clock (so the app's own
/// timers fire), then, once the analysis has landed, click through the
/// views. `None` while the analysis is still running.
fn step(ui: &AppWindow, started: Instant, second_project: &Path) -> Option<Result<Walk, String>> {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
    match status() {
        Some(Status::Loading) if started.elapsed() < TIMEOUT => None,
        Some(Status::Loading) => Some(Err(format!("analysis still loading after {TIMEOUT:?}"))),
        Some(Status::Failed(e)) => Some(Err(format!("analysis failed: {e}"))),
        None => Some(Err("no document open".into())),
        Some(Status::Ready) => step_ready(ui, started, second_project),
    }
}

/// Write a temporary `desktop.toml` with an empty session and one recent project.
fn seed_empty_session(config: &Path, recent: &Path) {
    let (mut doc, mut s) =
        crate::settings::parse("trust_project_compiler = false\n").expect("empty settings");
    s.language = "en".into();
    s.add_recent(recent);
    s.session = Some(crate::settings::Session::default());
    settings_file::save(config, &mut doc, &s).expect("write desktop.toml");
}

/// Starting without an open project (or with a broken path) must show the
/// empty start screen with its recent projects, never the loading screen;
/// clicking a recent project opens it.
fn check_empty_start(ui: &AppWindow, config: &Path, missing: &Path, recent_label: &str) {
    shell_ui::start(ui, vec![missing.to_path_buf()], Some(config.to_path_buf()));
    assert!(
        !ui.get_has_doc(),
        "failed startup path must not show loading"
    );
    assert_eq!(ui.get_notice_kind(), 16, "unopenable path sets notice 16");
    assert_eq!(ui.get_recent().row_count(), 1, "recent list populated");
    ui.set_notice(slint::SharedString::new());

    shell_ui::start(ui, Vec::new(), Some(config.to_path_buf()));
    let _ = slint::select_bundled_translation("en");
    assert!(!ui.get_has_doc(), "empty startup must show EmptyStart");
    assert!(!ui.get_loading(), "empty startup must not be loading");
    assert_eq!(ui.get_recent().row_count(), 1, "recent project listed");
    ui.show().expect("shown");
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Analyzing architecture …")
            .all(|e| e.size().width == 0.0),
        "loading screen must not be shown without an open project"
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Recent projects")
            .any(|e| e.size().width > 0.0),
        "Recent projects heading must be visible on EmptyStart"
    );
    // SPEC: R2 — EmptyStart hides the 56px Left Icon-Rail (`body-left == 0`).
    assert_eq!(ui.get_body_left(), 0.0, "EmptyStart must set body-left = 0");
    for label in ["Graph", "Matrix", "Quality", "Security"] {
        assert!(
            ElementHandle::find_by_accessible_label(ui, label).all(|e| e.size().width == 0.0),
            "EmptyStart must hide Left Icon-Rail item {label:?}"
        );
    }
    click(ui, recent_label).expect("click recent project");
    assert!(ui.get_has_doc(), "clicking a recent project opens it");
    assert_eq!(
        ui.get_body_left(),
        224.0,
        "opening a project must expose 224px expanded rail body-left"
    );
}

/// While a job runs, the header bar and the note with the phase show;
/// without one, neither does.
fn check_progress(ui: &AppWindow) {
    let shown = |label: &str| {
        ElementHandle::find_by_accessible_label(ui, label).any(|e| e.size().width > 0.0)
    };
    let note = "Analysis running: csharp calls › run helper · 3 s";
    ui.set_analysis_busy(true);
    ui.set_analysis_activity("csharp calls › run helper · 3 s".into());
    assert!(shown("Analysis running"), "header progress bar");
    assert!(shown(note), "note names the phase");
    ui.set_analysis_busy(false);
    assert!(
        !shown("Analysis running") && !shown(note),
        "idle shows neither"
    );
}

#[test]
fn every_view_opens_from_the_view_bar_after_a_project_loads() {
    // Mock time: the simulated clicks advance Slint's clock themselves.
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: true,
    })))
    .expect("platform");

    let dir = tempfile::tempdir().expect("temp dir");
    let project = dir.path().join("service-shop");
    let second_project = dir.path().join("second-empty");
    let config = dir.path().join("desktop.toml");
    std::fs::create_dir_all(&second_project).expect("second dir");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/service-shop"),
        &project,
    );
    seed_empty_session(&config, &project);

    let ui = AppWindow::new().expect("window");
    ui.window().set_size(slint::LogicalSize::new(1480.0, 920.0));
    format::wire(&ui);
    documents_ui::wire(&ui);
    shell_ui::wire(&ui);
    review_decisions_ui::wire(&ui);
    compare_ui::wire(&ui);
    check_empty_start(
        &ui,
        &config,
        &dir.path().join("missing.svelo-set.toml"),
        "service-shop",
    );
    check_progress(&ui);
    // A shown window has the keyboard, as on screen: focused inputs keep it.
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));

    // With mock time the event loop runs no timers: a helper thread posts
    // a step every 100 ms until one reports an outcome and quits the loop.
    let started = Instant::now();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let weak = ui.as_weak();
    let ticks = {
        let done = done.clone();
        std::thread::spawn(move || {
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
                let weak = weak.clone();
                let second = second_project.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        OUTCOME.with(|o| {
                            if o.borrow().is_none() {
                                *o.borrow_mut() = step(&ui, started, &second);
                            }
                            if o.borrow().is_some() {
                                let _ = slint::quit_event_loop();
                            }
                        });
                    }
                });
            }
        })
    };
    slint::run_event_loop().expect("event loop");
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    ticks.join().expect("tick thread");

    let (shown, draft, notice) = OUTCOME
        .take()
        .expect("the check ran")
        .unwrap_or_else(|e| panic!("{e}"));
    let expected: Vec<String> = VIEWS.iter().map(|(v, _)| v.to_string()).collect();
    assert_eq!(shown, expected, "the view shown after each click");
    // Typed after the generated text: a paragraph, then a bold one.
    let end = &draft[draft.len().saturating_sub(80)..];
    assert!(draft.ends_with("\n\nNeu\n\n**x**\n"), "{end:?}");
    assert_eq!(notice, "10 arc42 chapter 1 (arc42.md)", "the saved notice");
    let saved = std::fs::read_to_string(project.join("arc42.md")).expect("arc42.md written");
    assert!(saved.contains("\n\nNeu\n\n**x**\n"), "the draft is saved");
}
