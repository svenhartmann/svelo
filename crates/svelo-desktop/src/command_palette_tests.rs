//! Acceptance tests for R2 (Global Cmd+K / Ctrl+K Command Palette Quick Jump):
//! pure search/ranking/clamping in `crate::command_palette`, Slint overlay &
//! `app.slint` entry-point wiring, runtime view/module/action dispatch, and DE
//! localization (`shell.po`, `help.po`, `texts.slint`, `help_dialog.slint`).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, Model, PhysicalSize};
use svelo_engine::AnalysisRun;
use svelo_engine::core::{
    Config, Graph, Node, NodeId, NodeKind, Report, ReviewSources, Status as ReportStatus, Summary,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::command_palette::{
    self, Action, Category, MAX_RESULTS, ModuleEntry, Target, category_label, clamp_selection,
    modules_from_tree, search, step_selection,
};
use crate::context::Analysis;
use crate::documents::{self, Status as DocStatus, Store};
use crate::panes::VIEWS;
use crate::tab_support::{Texts, texts_check::po_de};
use crate::tree::Tree;
use crate::ui::{AppWindow, CommandPaletteData, HelpData, Theme};

const ALL_ACTIONS: [Action; 9] = [
    Action::ToggleDarkLight,
    Action::ToggleSidebar,
    Action::ThemeCockpit,
    Action::ThemeGraphite,
    Action::ThemeStandard,
    Action::ThemeSolarized,
    Action::SplitRight,
    Action::OpenProject,
    Action::MetricsHelp,
];

thread_local! {
    static ACTIVE_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct Pixels;

impl slint::platform::Platform for Pixels {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        ACTIVE_WINDOW.with(|slot| {
            let win = slot
                .borrow()
                .clone()
                .unwrap_or_else(|| MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer));
            Ok(win as Rc<dyn slint::platform::WindowAdapter>)
        })
    }
}

fn software_window(w: usize, h: usize) -> Rc<MinimalSoftwareWindow> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(w as u32, h as u32));
    ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    let _ = slint::platform::set_platform(Box::new(Pixels));
    window
}

fn ui_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../svelo-desktop-ui")
        .join(rel);
    let raw =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let (mut in_str, mut esc) = (false, false);
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if in_str {
                out.push(c);
                esc = !esc && c == '\\';
                if !esc && c == '"' {
                    in_str = false;
                }
                continue;
            }
            if c == '/' && chars.peek() == Some(&'/') {
                break;
            }
            in_str = c == '"';
            out.push(c);
        }
        out.push('\n');
    }
    out
}

fn tr_strings(clean: &str) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in clean.split("@tr(").skip(1) {
        let args = &chunk[..chunk.find(')').unwrap_or(chunk.len())];
        if args.contains("=>") {
            continue;
        }
        let Some(start) = args.find('"') else {
            continue;
        };
        let (mut buf, mut chars) = (String::new(), args[start + 1..].chars());
        while let Some(c) = chars.next() {
            if c == '\\' {
                buf.extend(chars.next());
            } else if c == '"' {
                break;
            } else {
                buf.push(c);
            }
        }
        out.push(buf);
    }
    out
}

fn sample_tree() -> Tree {
    let node = |id: u32, name: &str, kind: NodeKind, parent: Option<u32>| Node {
        id: NodeId(id),
        name: name.into(),
        kind,
        parent: parent.map(NodeId),
        lang: None,
    };
    Tree::from_graph(&Graph {
        schema_version: 1,
        root: ".".into(),
        nodes: vec![
            node(0, "core", NodeKind::Module, None),
            node(1, "core/lib.rs", NodeKind::File, Some(0)),
            node(2, "core-utils", NodeKind::Module, None),
            node(3, "core-utils/mod.rs", NodeKind::File, Some(2)),
            node(4, "my-core", NodeKind::Module, None),
            node(5, "crates", NodeKind::Module, None),
            node(6, "crates/svelo-analysis", NodeKind::Module, Some(5)),
            node(7, "crates/svelo-analysis/lib.rs", NodeKind::File, Some(6)),
        ],
        edges: Vec::new(),
        semantic: None,
        review_kpis: None,
    })
}

fn sample_analysis(tree: &Tree) -> Arc<Analysis> {
    let graph = tree.full.clone();
    let report = Report {
        schema_version: 1,
        summary: Summary {
            nodes: graph.nodes.len() as u32,
            edges: 0,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: ReportStatus::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: None,
    };
    Arc::new(Analysis {
        root: Path::new("/tmp/svelo-command-palette-test").to_path_buf(),
        run: AnalysisRun {
            view: graph.clone(),
            graph,
            report,
            config: Config::default(),
            warnings: Vec::new(),
            cache_hit: false,
            source_names: Default::default(),
        },
        sources: ReviewSources::default(),
    })
}

// SPEC: R2
#[test]
fn search_covers_all_13_views_actions_and_modules_deterministically() {
    let texts = Texts::default();
    let tree = sample_tree();
    let modules = modules_from_tree(&tree);
    assert_eq!(
        modules.iter().map(|m| m.node).collect::<Vec<_>>(),
        vec![0, 2, 4, 5, 6],
        "modules_from_tree must include all Module nodes and exclude File nodes"
    );

    let default_list = search("", &modules, &texts, MAX_RESULTS);
    let spaced = search("   \t ", &modules, &texts, MAX_RESULTS);
    assert_eq!(default_list, spaced, "empty/whitespace queries must match");
    assert!(!default_list.is_empty() && default_list.len() <= MAX_RESULTS);

    for view in VIEWS {
        assert!(
            default_list
                .iter()
                .any(|e| e.category == Category::View && e.target == Target::View(view)),
            "missing view `{view}` in default palette list"
        );
    }
    for action in ALL_ACTIONS {
        assert!(
            default_list
                .iter()
                .any(|e| e.category == Category::Action && e.target == Target::Action(action)),
            "missing quick action `{action:?}` in default palette list"
        );
    }

    for (q, want) in [
        ("MATRIX", Target::View("dsm")),
        ("dsm", Target::View("dsm")),
        ("DATA", Target::View("database")),
        ("database", Target::View("database")),
        ("TOGGLE DARK", Target::Action(Action::ToggleDarkLight)),
        ("cockpit", Target::Action(Action::ThemeCockpit)),
        ("graphite", Target::Action(Action::ThemeGraphite)),
        ("standard", Target::Action(Action::ThemeStandard)),
        ("solarized", Target::Action(Action::ThemeSolarized)),
        ("split right", Target::Action(Action::SplitRight)),
        ("open project", Target::Action(Action::OpenProject)),
        ("metrics", Target::Action(Action::MetricsHelp)),
        ("SVELO-ANALYSIS", Target::Module(6)),
    ] {
        let hits = search(q, &modules, &texts, MAX_RESULTS);
        assert_eq!(
            hits.first().map(|e| &e.target),
            Some(&want),
            "query `{q}` top hit mismatch: {hits:?}"
        );
    }

    let ranked = search("core", &modules, &texts, MAX_RESULTS);
    assert_eq!(ranked, search("core", &modules, &texts, MAX_RESULTS));
    let mod_targets: Vec<usize> = ranked
        .iter()
        .filter_map(|e| match e.target {
            Target::Module(n) => Some(n),
            _ => None,
        })
        .collect();
    assert_eq!(
        mod_targets,
        vec![0, 2, 4],
        "exact `core` must outrank prefix `core-utils` and substring `my-core`"
    );
}

// SPEC: R2
#[test]
fn search_handles_empty_special_chars_no_match_and_bounded_linear_scaling() {
    let texts = Texts::default();
    let modules = modules_from_tree(&sample_tree());

    assert!(search("core", &modules, &texts, 0).is_empty());
    assert!(search("", &modules, &texts, 5).len() <= 5);
    assert!(search("zzz-nonexistent-999", &modules, &texts, MAX_RESULTS).is_empty());

    for special in [".*+?()[]{}^$|\\/#@!", "🦀", "äöü", "///\\", "[a-z]+"] {
        assert!(
            search(special, &modules, &texts, MAX_RESULTS).is_empty(),
            "special query `{special}` must not panic or spuriously match"
        );
    }
    let path_hits = search("crates/svelo-analysis", &modules, &texts, MAX_RESULTS);
    assert_eq!(
        path_hits.first().map(|e| &e.target),
        Some(&Target::Module(6))
    );

    const { assert!(MAX_RESULTS > 0 && MAX_RESULTS <= 50) };
    let make = |n: usize| -> Vec<ModuleEntry> {
        (0..n)
            .map(|i| ModuleEntry {
                node: i,
                label: format!("crate-{i:04}"),
                path: format!("packages/group-{}/crate-{i:04}", i % 16),
            })
            .collect()
    };
    let (small, large) = (make(1_000), make(4_000));
    let capped = search("crate", &large, &texts, MAX_RESULTS);
    assert_eq!(capped.len(), MAX_RESULTS, "results must stay bounded");

    let (t_small, t_large) = fastest_pair(
        3,
        || {
            black_box(search("crate", &small, &texts, MAX_RESULTS));
        },
        || {
            black_box(search("crate", &large, &texts, MAX_RESULTS));
        },
    );
    assert!(t_small >= MIN_SMALL_SECS, "small CPU {t_small}s < floor");
    let ratio = t_large / t_small;
    assert!(
        ratio < 9.0,
        "4x modules must scale sub-quadratically (got ratio {ratio:.2}, small={t_small:.4}s, large={t_large:.4}s)"
    );
}

// SPEC: R2
#[test]
fn keyboard_selection_index_clamps_on_up_down_empty_and_extremes() {
    for idx in [i32::MIN, -5, -1, 0, 1, 99, i32::MAX] {
        assert_eq!(clamp_selection(idx, 0), 0, "empty list must clamp to 0");
    }
    assert_eq!(step_selection(0, -1, 0), 0);
    assert_eq!(step_selection(0, 1, 0), 0);

    assert_eq!(clamp_selection(-10, 4), 0);
    assert_eq!(clamp_selection(0, 4), 0);
    assert_eq!(clamp_selection(2, 4), 2);
    assert_eq!(clamp_selection(3, 4), 3);
    assert_eq!(clamp_selection(4, 4), 3);
    assert_eq!(clamp_selection(i32::MAX, 4), 3);

    assert_eq!(step_selection(0, -1, 4), 0, "Up at top clamps to 0");
    assert_eq!(step_selection(0, 1, 4), 1);
    assert_eq!(step_selection(2, 1, 4), 3);
    assert_eq!(step_selection(3, 1, 4), 3, "Down at bottom clamps to len-1");
    assert_eq!(step_selection(3, -1, 4), 2);
    assert_eq!(step_selection(i32::MIN, -1, 4), 0, "no i32 underflow");
    assert_eq!(step_selection(i32::MAX, 1, 4), 3, "no i32 overflow");
}

// SPEC: R2
#[test]
fn command_palette_module_has_no_shell_ui_import_and_shell_ui_wires_it() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let palette_rs = std::fs::read_to_string(src_dir.join("command_palette.rs"))
        .expect("read src/command_palette.rs");
    for line in palette_rs.lines() {
        let code = line.split("//").next().unwrap_or("");
        assert!(
            !code.contains("shell_ui"),
            "command_palette.rs must never import or reference shell_ui under deny_cycles=file: {line}"
        );
    }

    let shell_rs =
        std::fs::read_to_string(src_dir.join("shell_ui.rs")).expect("read src/shell_ui.rs");
    assert!(
        shell_rs.contains("command_palette::wire("),
        "shell_ui.rs must wire command_palette::wire(ui)"
    );
}

// SPEC: R2
#[test]
fn command_palette_slint_defines_centered_modal_badges_keys_a11y_and_theme_fonts() {
    let clean = ui_file("ui/command_palette.slint");
    let compact: String = clean.chars().filter(|c| !c.is_whitespace()).collect();

    for token in [
        "export struct PaletteItem",
        "export global CommandPaletteData",
        "export component CommandPalette",
        "Theme.shadow",
        "CommandPaletteData.close()",
        "CommandPaletteData.query",
        "CommandPaletteData.query-changed",
        "CommandPaletteData.move-selection(-1)",
        "CommandPaletteData.move-selection(1)",
        "CommandPaletteData.execute(",
        "Key.UpArrow",
        "Key.DownArrow",
        "Key.Return",
        "Key.Escape",
        "accessible-role:",
        "accessible-label:",
        "\"view\"",
        "\"module\"",
        "\"action\"",
    ] {
        assert!(
            clean.contains(token),
            "command_palette.slint missing `{token}`"
        );
    }
    assert!(
        compact.contains("(root.width-self.width)/2")
            || compact.contains("(parent.width-self.width)/2"),
        "command_palette.slint must center its modal card horizontally"
    );
    assert!(
        clean.contains("LineInput") || clean.contains("TextInput"),
        "command_palette.slint must render a search input field"
    );
    assert!(
        compact.contains("TouchArea") && compact.contains("clicked=>"),
        "command_palette.slint must support backdrop dismiss and click selection"
    );
    for line in clean.lines() {
        for prop in ["font-size:", "font-weight:"] {
            if let Some((_, rest)) = line.split_once(prop) {
                let value = rest.split(';').next().unwrap_or(rest);
                assert!(
                    value.contains("Theme."),
                    "command_palette.slint must use Theme font tokens, found `{line}`"
                );
            }
        }
    }
}

// SPEC: R2
#[test]
fn app_slint_wires_menubar_rail_header_and_command_palette_overlay() {
    let app = ui_file("ui/app.slint");
    let ac: String = app.chars().filter(|c| !c.is_whitespace()).collect();

    for token in [
        "command_palette.slint",
        "CommandPalette",
        "CommandPaletteData",
        "PaletteItem",
        "@tr(\"Command palette…\")",
    ] {
        assert!(app.contains(token), "app.slint missing `{token}`");
    }
    assert!(
        ac.contains("@keys(Control+K)"),
        "app.slint MenuBar must bind Control+K shortcut"
    );
    assert!(
        ac.contains("ifCommandPaletteData.open:CommandPalette"),
        "app.slint must mount CommandPalette when CommandPaletteData.open"
    );
    assert!(
        app.matches("root.open-command-palette()").count() >= 3,
        "app.slint must invoke root.open-command-palette() from MenuBar, Rail, and Header"
    );
}

// SPEC: R2
#[test]
fn runtime_palette_filters_navigates_view_and_reveals_module_then_closes() {
    let _window = software_window(1480, 920);
    let ui = AppWindow::new().expect("window");
    crate::format::wire(&ui);
    command_palette::wire(&ui);

    let navigated = Rc::new(RefCell::new(Vec::<String>::new()));
    let revealed = Rc::new(RefCell::new(Vec::<i32>::new()));
    let (nav_log, rev_log) = (navigated.clone(), revealed.clone());
    ui.on_navigate(move |v| nav_log.borrow_mut().push(v.to_string()));
    ui.on_reveal_hit(move |n| rev_log.borrow_mut().push(n));

    documents::with_store(|s| *s = Store::default());
    let pal = ui.global::<CommandPaletteData>();
    ui.invoke_open_command_palette();
    assert!(pal.get_open() && pal.get_query().is_empty() && pal.get_selected() == 0);
    assert!(pal.get_items().row_count() >= VIEWS.len() + ALL_ACTIONS.len());
    pal.invoke_close();
    assert!(!pal.get_open() && navigated.borrow().is_empty());

    let tree = sample_tree();
    documents::with_store(|s| {
        let (id, _) = s.open(Path::new("/tmp/svelo-palette-ready"));
        let doc = s.get_mut(id).expect("doc");
        doc.status = DocStatus::Ready;
        doc.analysis = Some(sample_analysis(&tree));
    });

    ui.invoke_open_command_palette();
    pal.invoke_query_changed("matrix".into());
    assert_eq!(
        pal.get_items().row_data(0).map(|r| r.kind),
        Some("view".into())
    );
    pal.invoke_execute(0);
    assert_eq!(*navigated.borrow(), vec!["dsm"]);
    assert!(!pal.get_open(), "executing a view must close the palette");

    ui.invoke_open_command_palette();
    pal.invoke_query_changed("svelo-analysis".into());
    assert_eq!(
        pal.get_items().row_data(0).map(|r| r.kind),
        Some("module".into())
    );
    pal.invoke_execute(0);
    assert_eq!(*revealed.borrow(), vec![6]);
    assert!(!pal.get_open(), "executing a module must close the palette");

    ui.invoke_open_command_palette();
    let count = pal.get_items().row_count() as i32;
    pal.invoke_move_selection(-1);
    assert_eq!(pal.get_selected(), 0);
    pal.invoke_move_selection(count + 5);
    assert_eq!(pal.get_selected(), count - 1);
    pal.invoke_query_changed("zzz-no-match".into());
    assert_eq!(pal.get_items().row_count(), 0);
    assert_eq!(pal.get_selected(), 0);
    pal.invoke_execute(0);
    pal.invoke_execute(-1);
}

// SPEC: R2
#[test]
fn runtime_palette_dispatches_all_quick_actions_and_closes_overlay() {
    let _window = software_window(1480, 920);
    let ui = AppWindow::new().expect("window");
    crate::format::wire(&ui);
    command_palette::wire(&ui);
    documents::with_store(|s| *s = Store::default());

    let themes = Rc::new(RefCell::new(Vec::<(i32, bool)>::new()));
    let (splits, opens, helps) = (
        Rc::new(Cell::new(0usize)),
        Rc::new(Cell::new(0usize)),
        Rc::new(Cell::new(0usize)),
    );
    let (t_log, s_log, o_log, h_log) =
        (themes.clone(), splits.clone(), opens.clone(), helps.clone());
    ui.on_choose_theme(move |f, d| t_log.borrow_mut().push((f, d)));
    ui.on_split_right(move || s_log.set(s_log.get() + 1));
    ui.on_add_doc(move || o_log.set(o_log.get() + 1));
    ui.global::<HelpData>()
        .on_show(move || h_log.set(h_log.get() + 1));

    ui.invoke_set_look(3, true);
    let pal = ui.global::<CommandPaletteData>();
    let run_query = |q: &str| {
        ui.invoke_open_command_palette();
        pal.invoke_query_changed(q.into());
        assert!(pal.get_items().row_count() > 0, "no match for `{q}`");
        pal.invoke_execute(0);
        assert!(!pal.get_open(), "`{q}` must close the palette");
    };

    run_query("toggle dark");
    assert_eq!(
        (
            ui.global::<Theme>().get_family(),
            ui.global::<Theme>().get_dark()
        ),
        (3, false)
    );
    for (q, fam) in [
        ("graphite", 2),
        ("standard", 0),
        ("solarized", 1),
        ("cockpit", 3),
    ] {
        run_query(q);
        assert_eq!(ui.global::<Theme>().get_family(), fam, "theme `{q}`");
        assert!(
            !ui.global::<Theme>().get_dark(),
            "theme `{q}` preserves dark flag"
        );
    }
    assert_eq!(
        *themes.borrow(),
        vec![(3, false), (2, false), (0, false), (1, false), (3, false)]
    );

    run_query("split right");
    run_query("open project");
    run_query("metrics");
    assert_eq!((splits.get(), opens.get(), helps.get()), (1, 1, 1));

    command_palette::open(&ui);
    command_palette::dispatch(&ui, &Target::Action(Action::ToggleDarkLight));
    assert!(!pal.get_open() && ui.global::<Theme>().get_dark());
}

// SPEC: R2
#[test]
fn german_translations_cover_palette_ui_actions_categories_and_help_shortcut() {
    let po = po_de();
    let en = Texts::default();
    let de = Texts::german();

    assert_eq!(category_label(Category::View, &de), "Ansicht");
    assert_eq!(category_label(Category::Module, &de), "Modul");
    assert_eq!(category_label(Category::Action, &de), "Aktion");

    let en_list = search("", &[], &en, MAX_RESULTS);
    let de_list = search("", &[], &de, MAX_RESULTS);
    for action in ALL_ACTIONS {
        let en_lbl = &en_list
            .iter()
            .find(|e| e.target == Target::Action(action))
            .unwrap()
            .label;
        let de_lbl = &de_list
            .iter()
            .find(|e| e.target == Target::Action(action))
            .unwrap()
            .label;
        assert_ne!(
            de_lbl, en_lbl,
            "action `{action:?}` must have German translation in texts.slint + shell.po"
        );
    }
    for (q, want) in [
        ("Qualität", Target::View("quality")),
        ("Sicherheit", Target::View("security")),
        ("Rechts teilen", Target::Action(Action::SplitRight)),
        ("Projekt öffnen", Target::Action(Action::OpenProject)),
    ] {
        let hits = search(q, &[], &de, MAX_RESULTS);
        assert_eq!(
            hits.first().map(|e| &e.target),
            Some(&want),
            "DE query `{q}`"
        );
    }

    let palette_tr = tr_strings(&ui_file("ui/command_palette.slint"));
    assert!(
        !palette_tr.is_empty(),
        "command_palette.slint must contain @tr strings"
    );
    for id in palette_tr {
        assert!(
            po.get(&id).is_some_and(|s| !s.is_empty()),
            "command_palette.slint @tr({id:?}) missing German translation"
        );
    }

    let shell_po = ui_file("lang/de/shell.po");
    for key in [
        "Command palette…",
        "Module",
        "Toggle dark/light",
        "Metrics & help",
    ] {
        assert!(
            shell_po.contains(&format!("msgid \"{key}\"")),
            "shell.po missing `{key}`"
        );
        assert!(
            po.get(key).is_some_and(|s| !s.is_empty() && s != key),
            "German for `{key}`"
        );
    }

    let help_slint = ui_file("ui/help_dialog.slint");
    let help_po = ui_file("lang/de/help.po");
    assert!(
        help_slint.contains("⌘K") && help_slint.contains("Ctrl+K"),
        "help_dialog.slint must document both ⌘K and Ctrl+K command-palette shortcuts"
    );
    let shortcut_trs: Vec<String> = tr_strings(&help_slint)
        .into_iter()
        .filter(|s| {
            let low = s.to_ascii_lowercase();
            low.contains("command palette") || s.contains("⌘K") || s.contains("Ctrl+K")
        })
        .collect();
    assert!(
        !shortcut_trs.is_empty(),
        "help_dialog.slint shortcut doc must use @tr(...)"
    );
    for id in shortcut_trs {
        assert!(
            help_po.contains(&format!("msgid \"{id}\"")),
            "help.po missing `{id}`"
        );
        assert!(
            po.get(&id).is_some_and(|s| !s.is_empty() && s != &id),
            "DE for `{id}`"
        );
    }
}
