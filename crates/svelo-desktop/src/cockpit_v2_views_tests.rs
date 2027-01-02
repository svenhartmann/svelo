//! Acceptance tests for Cockpit v2 R3 (expandable 224px/66px sidebar rail,
//! 22px icons, Cmd+B/Ctrl+B shortcut, desktop.toml persistence, Command Palette
//! action, DE translations) and R4 (flagship views Modern Glass & Depth polish
//! across Start Bento, World-Map, Quality Goals, Testability, and Palette).

use std::path::Path;
use std::rc::Rc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ModelRc, PhysicalSize, VecModel};

use crate::command_palette::{self, Action, MAX_RESULTS, Target};
use crate::settings;
use crate::tab_support::Texts;
use crate::tab_support::texts_check::po_de;
use crate::ui::{AppWindow, DocItem};

thread_local! {
    static ACTIVE_WINDOW: std::cell::RefCell<Option<Rc<MinimalSoftwareWindow>>> =
        const { std::cell::RefCell::new(None) };
}

struct Pixels;

impl slint::platform::Platform for Pixels {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        ACTIVE_WINDOW.with(|slot| {
            slot.borrow()
                .clone()
                .ok_or_else(|| slint::PlatformError::Other("no active software window".into()))
                .map(|w| w as Rc<dyn slint::platform::WindowAdapter>)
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
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn sample_doc() -> ModelRc<DocItem> {
    ModelRc::new(VecModel::from(vec![DocItem {
        name: "soft-arch".into(),
        path: "/tmp/soft-arch".into(),
        loading: false,
        failed: false,
        dirty: false,
    }]))
}

// SPEC: R3
#[test]
fn r3_settings_persist_rail_expanded_default_true_and_keep_comments() {
    let (_, empty) = settings::parse("").expect("empty settings");
    assert!(!empty.rail_collapsed, "default must be expanded");

    let (_, invalid) = settings::parse("rail_expanded = \"yes\"\n").expect("invalid type");
    assert!(!invalid.rail_collapsed, "invalid type falls back to true");

    let raw = "# user note\ncustom_key = 42\nrail_expanded = false\n";
    let (mut doc, mut s) = settings::parse(raw).expect("parse collapsed");
    assert!(
        s.rail_collapsed,
        "rail_expanded = false sets rail_collapsed"
    );
    let out = settings::render(&mut doc, &s);
    assert!(out.contains("# user note") && out.contains("custom_key = 42"));
    assert!(out.contains("rail_expanded = false"));

    s.rail_collapsed = false;
    let out2 = settings::render(&mut doc, &s);
    assert!(out2.contains("rail_expanded = true"));
}

// SPEC: R3
#[test]
fn r3_rail_defines_expandable_224_66_widths_22px_icons_groups_and_guard_safe_cmd_k() {
    let rail = ui_file("ui/cockpit_rail.slint");
    for token in [
        "in-out property <bool> expanded: true;",
        "callback toggle-expanded();",
        "root.expanded ? 224px : 66px",
        "Theme.surface-rail",
        "width: 22px;",
        "height: 22px;",
        "Icons.panel-left",
        "@tr(\"Collapse sidebar\")",
        "@tr(\"Expand sidebar\")",
        "@tr(\"Overview\")",
        "@tr(\"Structure\")",
        "@tr(\"System\")",
        "@tr(\"Governance\")",
    ] {
        assert!(rail.contains(token), "cockpit_rail.slint missing `{token}`");
    }

    let app = ui_file("ui/app.slint");
    for token in [
        "in-out property <bool> rail-expanded: true;",
        "callback toggle-rail();",
        "root.rail-expanded && root.width >= 760px",
        "root.rail-open ? 224px : 66px",
        "@tr(\"Toggle sidebar\")",
        "@keys(Control + Shift + B)",
    ] {
        assert!(app.contains(token), "app.slint missing `{token}`");
    }

    let help = ui_file("ui/help_dialog.slint");
    assert!(
        help.contains("⇧⌘B") && help.contains("Ctrl+Shift+B"),
        "help_dialog.slint must document ⇧⌘B / Ctrl+Shift+B sidebar shortcut"
    );

    let po = po_de();
    for key in [
        "Collapse sidebar",
        "Expand sidebar",
        "Toggle sidebar",
        "Structure",
        "System",
        "Governance",
        "Navigation",
    ] {
        assert!(
            po.get(key).is_some_and(|v| !v.is_empty()),
            "missing DE translation for `{key}`"
        );
    }
}

// SPEC: R3
#[test]
fn r3_runtime_body_left_follows_expanded_collapsed_narrow_and_empty_start() {
    let win = software_window(1480, 920);
    let ui = AppWindow::new().expect("AppWindow");
    assert_eq!(ui.get_body_left(), 0.0, "EmptyStart has 0px body-left");
    assert!(ui.get_rail_expanded(), "rail starts expanded by default");

    ui.set_docs(sample_doc());
    ui.set_has_doc(true);
    assert_eq!(ui.get_body_left(), 224.0, "1480px expanded -> 224px");

    ui.set_rail_expanded(false);
    assert_eq!(ui.get_body_left(), 66.0, "1480px collapsed -> 66px");

    ui.set_rail_expanded(true);
    win.set_size(PhysicalSize::new(500, 920));
    let _ = win.draw_if_needed(|_| {});
    assert_eq!(
        ui.get_body_left(),
        66.0,
        "500px narrow auto-collapses rail visually to 66px"
    );
    assert!(
        ui.get_rail_expanded(),
        "narrow auto-collapse preserves saved rail-expanded preference"
    );
}

// SPEC: R3
#[test]
fn r3_command_palette_includes_toggle_sidebar_action_in_en_and_de() {
    let en = Texts::default();
    let de = Texts::german();
    let en_hits = command_palette::search("Toggle sidebar", &[], &en, MAX_RESULTS);
    assert_eq!(
        en_hits.first().map(|e| &e.target),
        Some(&Target::Action(Action::ToggleSidebar))
    );
    let de_hits = command_palette::search("Seitenleiste", &[], &de, MAX_RESULTS);
    assert_eq!(
        de_hits.first().map(|e| &e.target),
        Some(&Target::Action(Action::ToggleSidebar))
    );
}

// SPEC: R4
#[test]
fn r4_start_bento_and_world_adopt_cockpit_v2_glass_halo_and_empty_trend_preview() {
    let bento = ui_file("ui/start_bento.slint");
    for token in [
        "Theme.surface-card",
        "Theme.specular-edge",
        "Theme.shadow-elevated",
        "Theme.surface-inset",
        "width: 112px;",
        "height: 112px;",
        "@radial-gradient",
        "@linear-gradient(90deg,",
    ] {
        assert!(bento.contains(token), "start_bento.slint missing `{token}`");
    }

    let world = ui_file("ui/start_world.slint");
    for token in [
        "Theme.surface-card",
        "Theme.shadow-elevated",
        "@radial-gradient",
    ] {
        assert!(world.contains(token), "start_world.slint missing `{token}`");
    }

    let start = ui_file("ui/start_view.slint");
    assert!(
        start.contains("Theme.surface-card") && start.contains("Theme.specular-edge"),
        "start_view.slint world card must adopt Theme.surface-card + Theme.specular-edge"
    );
}

// SPEC: R4
#[test]
fn r4_goals_testability_and_palette_adopt_glass_depth_and_preserve_adr_0003() {
    let goals = ui_file("ui/architecture_goals.slint");
    for token in [
        "Theme.surface-card",
        "Theme.specular-edge",
        "Theme.shadow-elevated",
        "Theme.surface-inset",
    ] {
        assert!(
            goals.contains(token),
            "architecture_goals.slint missing `{token}`"
        );
    }

    let testability = ui_file("ui/testability_cockpit.slint");
    for token in [
        "Theme.surface-card",
        "Theme.specular-edge",
        "Theme.shadow-elevated",
        "Theme.surface-inset",
        "@linear-gradient(180deg,",
        "@radial-gradient",
    ] {
        assert!(
            testability.contains(token),
            "testability_cockpit.slint missing `{token}`"
        );
    }
    let assoc_start = testability
        .find("component AssociationCard")
        .expect("AssociationCard");
    let assoc_end = testability
        .find("component TriageRowView")
        .expect("TriageRowView");
    let assoc_block = &testability[assoc_start..assoc_end];
    assert!(
        !assoc_block
            .lines()
            .any(|l| l.trim_start().starts_with("text:") && l.contains('%')),
        "ADR 0003: AssociationCard must never display synthetic `%` text values"
    );

    let palette = ui_file("ui/command_palette.slint");
    for token in [
        "Theme.surface-card",
        "Theme.specular-edge",
        "Theme.shadow-elevated",
        "ESC",
    ] {
        assert!(
            palette.contains(token),
            "command_palette.slint missing `{token}`"
        );
    }
}

// SPEC: R4
#[test]
fn r4_matrix_view_adopts_start_dsm_heatmap_aesthetics_and_compact_square_mode() {
    let matrix = ui_file("ui/matrix_view.slint");
    for token in [
        "cell-intensity: [float]",
        "cell-cyclic: [bool]",
        "in-out property <bool> compact: true;",
        "Theme.surface-card",
        "Theme.specular-edge",
        "Theme.shadow-elevated",
        "Theme.surface-inset",
        "Theme.cycle.with-alpha(",
        "Theme.accent.with-alpha(",
        "@tr(\"Cyclic\")",
        "@tr(\"Coupling\")",
    ] {
        assert!(
            matrix.contains(token),
            "matrix_view.slint missing heatmap token `{token}`"
        );
    }
}

// SPEC: R4
#[test]
fn r4_hover_tip_and_file_view_render_all_class_metrics() {
    let start_data = ui_file("ui/start_data.slint");
    assert!(
        start_data.contains("metrics: string"),
        "start_data.slint StartHover missing `metrics: string`"
    );
    let start_world = ui_file("ui/start_world.slint");
    assert!(
        start_world.contains("hover.metrics"),
        "start_world.slint HoverTip must render `hover.metrics`"
    );
    let file_view = ui_file("ui/file_view.slint");
    for token in [
        "export struct FileClassMetric",
        "class-metrics: [FileClassMetric]",
        "Theme.surface-card",
        "@tr(\"Class metrics\")",
    ] {
        assert!(
            file_view.contains(token),
            "file_view.slint missing `{token}`"
        );
    }
}
