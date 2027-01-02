//! Acceptance tests for Visual Cockpit v2 Ticket 01 (`SPEC: R1`, `SPEC: R2`):
//! larger typography & control-height scale across macOS/Windows/Linux,
//! Modern Glass & Depth tokens across all 4 theme families x Dark/Light,
//! primitive/chrome adoption (`widgets`, `documents_strip`, `panes`, `app`),
//! widened `rule-col-w` elision guard, and `MinimalSoftwareWindow` rendering
//! at 1480px / 960px / 500px across all 3 platforms & EN/DE.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::{Color, ComponentHandle, ModelRc, PhysicalSize, SharedString, VecModel};
use svelo_engine::analysis::RULE_HIGH_CONCRETE_FAN_OUT;

use crate::format::{self, Locale};
use crate::ui::{
    AppWindow, ArcCard, ArcChapter, ArcLevelItem, ArcLine, ArcMap, ArchitectureData,
    ArchitectureModel, Crumb, DocItem, GraphData, GraphPanels, HeaderTelemetry, KpiItem, PaneItem,
    QualityData, QualityModel, RichData, SubProjectItem, TabItem, TestabilityCockpitData,
    TestabilityRowItem, Theme, TreeRow,
};

type Rgb = (u8, u8, u8);

const TYPE_SCALE_NAMES: [&str; 11] = [
    "font-micro",
    "font-caption",
    "font-small",
    "font-body",
    "font-mono",
    "font-heading",
    "font-section",
    "font-page",
    "font-display",
    "control-h",
    "control-h-sm",
];

const TYPE_SCALE_CASES: [(i32, &str, [f32; 11]); 3] = [
    (
        0,
        "macos",
        [
            11.5, 13.0, 14.0, 15.0, 13.5, 12.5, 17.0, 20.0, 26.0, 32.0, 28.0,
        ],
    ),
    (
        1,
        "windows",
        [
            12.5, 13.5, 14.5, 15.5, 14.5, 13.0, 18.0, 22.0, 28.0, 34.0, 30.0,
        ],
    ),
    (
        2,
        "linux",
        [
            12.5, 13.5, 14.5, 15.5, 14.5, 13.0, 18.0, 22.0, 28.0, 36.0, 30.0,
        ],
    ),
];

const BASE_PALETTES: [(bool, [Rgb; 7]); 2] = [
    (
        true,
        [
            (0x07, 0x0B, 0x12),
            (0x0C, 0x14, 0x22),
            (0x0A, 0x10, 0x1B),
            (0x38, 0xBD, 0xF8),
            (0x34, 0xD3, 0x99),
            (0xF5, 0xB7, 0x49),
            (0xF8, 0x71, 0x71),
        ],
    ),
    (
        false,
        [
            (0xF4, 0xF7, 0xFA),
            (0xFF, 0xFF, 0xFF),
            (0xEB, 0xF0, 0xF6),
            (0x03, 0x69, 0xA1),
            (0x16, 0x65, 0x34),
            (0x9A, 0x55, 0x00),
            (0xB9, 0x1C, 0x1C),
        ],
    ),
];

const GLASS_TOKENS: [(&str, &str, Option<&str>, bool); 10] = [
    ("surface-card", "brush", Some("180deg"), false),
    ("surface-header", "brush", Some("180deg"), false),
    ("surface-rail", "brush", Some("180deg"), false),
    ("surface-inset", "color", None, false),
    ("specular-edge", "brush", Some("90deg"), false),
    ("glow-accent", "color", None, true),
    ("glow-success", "color", None, true),
    ("glow-warning", "color", None, true),
    ("glow-danger", "color", None, true),
    ("shadow-elevated", "color", None, true),
];

const FAMILY_TOKENS: [&str; 9] = [
    "panel", "bg", "border", "accent", "success", "warning", "danger", "shadow", "text",
];

const CHROME_CHECKS: [(&str, &str, &[&str]); 8] = [
    (
        "ui/widgets.slint",
        "export component SearchField inherits Rectangle",
        &["Theme.surface-inset"],
    ),
    (
        "ui/widgets.slint",
        "export component StatCard inherits Rectangle",
        &[
            "background:Theme.surface-card;",
            "Theme.specular-edge",
            "height:1px;",
            "Theme.shadow-elevated",
        ],
    ),
    (
        "ui/widgets.slint",
        "export component Tab inherits Rectangle",
        &["Theme.surface-card", "Theme.shadow-elevated"],
    ),
    (
        "ui/documents_strip.slint",
        "component DocTab inherits Rectangle",
        &[
            "height:34px;",
            "Theme.surface-card",
            "Theme.shadow-elevated",
            "Theme.glow-accent",
        ],
    ),
    (
        "ui/panes.slint",
        "component ViewTabChip inherits Rectangle",
        &[
            "height:30px;",
            "Theme.surface-card",
            "Theme.shadow-elevated",
        ],
    ),
    (
        "ui/panes.slint",
        "export component PaneStrip inherits Rectangle",
        &["height:38px;"],
    ),
    (
        "ui/app.slint",
        "header := Rectangle",
        &[
            "height:48px;",
            "background:Theme.surface-header;",
            "Theme.glow-accent",
            "Theme.glow-danger",
            "Theme.glow-success",
        ],
    ),
    (
        "ui/app.slint",
        "component TelemetryPill inherits Rectangle",
        &[
            "Theme.surface-inset",
            "border-color:",
            "Theme.accent",
            "font-family:Theme.mono-family;",
        ],
    ),
];

const PILL_LOCALES: [(&str, [&str; 4]); 2] = [
    (
        "de",
        [
            "Score: 74.5",
            "Entkopplung: 81.2%",
            "Zyklen: 2",
            "LOC: 24.6k",
        ],
    ),
    (
        "en",
        [
            "Score: 74.5",
            "Decoupling: 81.2%",
            "Cycles: 2",
            "LOC: 24.6k",
        ],
    ),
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

struct Harness {
    window: Rc<MinimalSoftwareWindow>,
    ui: AppWindow,
    orig: (i32, i32, bool),
}

impl Drop for Harness {
    fn drop(&mut self) {
        let theme = self.ui.global::<Theme>();
        theme.set_platform(self.orig.0);
        theme.set_family(self.orig.1);
        theme.set_dark(self.orig.2);
        let _ = slint::select_bundled_translation("en");
        format::set_locale(&self.ui, Locale::En);
    }
}

impl Harness {
    fn open(w: usize, h: usize, view: &str, extra_tab: Option<&str>) -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(PhysicalSize::new(w as u32, h as u32));
        ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
        let _ = slint::platform::set_platform(Box::new(Pixels));
        let ui = AppWindow::new().expect("AppWindow");
        let _ = slint::select_bundled_translation("en");
        format::wire(&ui);
        format::set_locale(&ui, Locale::En);
        let theme = ui.global::<Theme>();
        let orig = (theme.get_platform(), theme.get_family(), theme.get_dark());
        let tab = |k: &str, id| TabItem {
            kind: k.into(),
            id,
            label: SharedString::new(),
        };
        let mut tabs = vec![tab(view, 1)];
        if let Some(other) = extra_tab {
            tabs.push(tab(other, 2));
        }
        let doc = DocItem {
            name: "svelo-cockpit".into(),
            path: "/tmp/svelo-cockpit".into(),
            ..Default::default()
        };
        let sub = |n: &str| SubProjectItem {
            name: n.into(),
            kind: "crate".into(),
            path: format!("crates/{n}").into(),
        };
        ui.set_docs(ModelRc::new(VecModel::from(vec![doc])));
        ui.set_active_doc(0);
        ui.set_has_doc(true);
        ui.set_project("svelo-cockpit".into());
        ui.set_tab(view.into());
        let pane = PaneItem {
            id: 1,
            view: view.into(),
            tabs: ModelRc::new(VecModel::from(tabs)),
            active: 0,
            focused: true,
        };
        ui.set_panes(ModelRc::new(VecModel::from(vec![pane])));
        let subs = vec![sub("svelo-core"), sub("svelo-desktop")];
        ui.set_sub_projects(ModelRc::new(VecModel::from(subs)));
        ui.set_telemetry(HeaderTelemetry {
            measured: true,
            score: "74.5".into(),
            decoupling: "81.2%".into(),
            cycles: 2,
            cycles_known: true,
            loc: "24.6k".into(),
        });
        ui.show().expect("shown");
        Self { window, ui, orig }
    }

    fn render(&self, w: usize, h: usize) -> Vec<Rgb> {
        self.window.set_size(PhysicalSize::new(w as u32, h as u32));
        let mut buf = vec![PremultipliedRgbaColor::default(); w * h];
        self.window.request_redraw();
        self.window.draw_if_needed(|r| {
            r.render(&mut buf, w);
        });
        buf.into_iter().map(|p| (p.red, p.green, p.blue)).collect()
    }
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
                in_str = esc || c != '"';
            } else if c == '/' && chars.peek() == Some(&'/') {
                break;
            } else {
                in_str = c == '"';
                out.push(c);
            }
        }
        out.push('\n');
    }
    out
}

fn brace_block<'a>(src: &'a str, needle: &str) -> &'a str {
    let start = src
        .find(needle)
        .unwrap_or_else(|| panic!("missing `{needle}`"));
    let open = src[start..].find('{').expect("open brace") + start;
    let bytes = src.as_bytes();
    let (mut depth, mut in_str, mut i) = (0usize, false, open);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'{' if !in_str => depth += 1,
            b'}' if !in_str => {
                depth -= 1;
                if depth == 0 {
                    return &src[open + 1..i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unclosed brace after `{needle}`");
}

fn assert_header_frame(h: &Harness, w: usize, vp_h: usize, platform: i32, lang: &str) {
    let bundled = set_locale_platform(h, platform, lang);
    let _buf = h.render(w, vp_h);
    let ctx = format!("p={platform} lang={lang} w={w}");
    let strip_h = ElementHandle::find_by_element_type_name(&h.ui, "DocumentStrip")
        .find_map(|e| (e.size().height > 0.0).then(|| e.size().height))
        .unwrap_or_else(|| panic!("{ctx}: missing DocumentStrip"));
    let body_top = (vp_h as f32 - h.ui.get_content_height()).max(0.0) + h.ui.get_body_top();
    let header_h = h.ui.get_body_top() - strip_h;
    let header_top = body_top - header_h;
    let in_header = |el: &ElementHandle| {
        let (p, s) = (el.absolute_position(), el.size());
        let id = el.id();
        let probe = matches!(
            id.as_deref().and_then(|v| v.rsplit("::").next()),
            Some("m-chip" | "m-count" | "m-cmd")
        );
        !probe && s.width > 0.0 && p.y >= header_top - 0.5 && p.y < body_top - 0.5
    };
    let mut spans: Vec<(f32, f32, &str, f32)> = Vec::new();
    for kind in ["TelemetryPill", "Button", "SearchField"] {
        for el in ElementHandle::find_by_element_type_name(&h.ui, kind).filter(in_header) {
            let (p, s) = (el.absolute_position(), el.size());
            let fits =
                p.x >= -0.5 && p.x + s.width <= w as f32 + 0.5 && p.y + s.height <= body_top + 0.5;
            assert!(fits, "{ctx}: {kind} overflowed header: {p:?} {s:?}");
            spans.push((p.x, p.x + s.width, kind, s.height));
        }
    }
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    for pair in spans.windows(2) {
        assert!(pair[0].1 <= pair[1].0 + 0.5, "{ctx}: overlap {pair:?}");
    }
    for el in ElementHandle::find_by_element_type_name(&h.ui, "Text").filter(in_header) {
        let (p, s) = (el.absolute_position(), el.size());
        let fits = p.x + s.width <= w as f32 + 0.5 && p.y + s.height <= body_top + 1.0;
        assert!(fits, "{ctx}: text {:?} overflowed", el.accessible_label());
    }
    if w == 1480 {
        let active_lang = if bundled { lang } else { "en" };
        for lbl in PILL_LOCALES
            .iter()
            .find(|(l, _)| *l == active_lang)
            .unwrap()
            .1
        {
            let ok =
                ElementHandle::find_by_accessible_label(&h.ui, lbl).any(|e| e.size().width > 0.0);
            assert!(ok, "{ctx}: missing level-0 pill {lbl:?}");
        }
    }
    assert!(
        (header_h - 48.0).abs() < 0.5,
        "{ctx}: header_h={header_h:.1} != 48px"
    );
    let want_pill_h = if platform == 0 { 28.0 } else { 30.0 };
    for &(_, _, kind, ph) in &spans {
        assert!(
            kind != "TelemetryPill" || (ph - want_pill_h).abs() < 0.5,
            "{ctx}: pill h={ph:.1} != {want_pill_h}"
        );
    }
}

// SPEC: R1
#[test]
fn r1_theme_type_scale_control_heights_and_base_colors_preserved() {
    let h = Harness::open(1480, 920, "graph", None);
    let t = h.ui.global::<Theme>();
    for (platform, pname, want) in TYPE_SCALE_CASES {
        t.set_platform(platform);
        let got = [
            t.get_font_micro(),
            t.get_font_caption(),
            t.get_font_small(),
            t.get_font_body(),
            t.get_font_mono(),
            t.get_font_heading(),
            t.get_font_section(),
            t.get_font_page(),
            t.get_font_display(),
            t.get_control_h(),
            t.get_control_h_sm(),
        ];
        for ((name, g), w) in TYPE_SCALE_NAMES.iter().zip(got).zip(want) {
            assert!((g - w).abs() < 0.01, "{pname}: Theme.{name}={g}px != {w}px");
        }
    }
    let rgb = |c: Color| (c.red(), c.green(), c.blue());
    for (dark, want) in BASE_PALETTES {
        h.ui.invoke_set_look(3, dark);
        let got = [
            rgb(t.get_bg()),
            rgb(t.get_panel()),
            rgb(t.get_panel_2()),
            rgb(t.get_accent()),
            rgb(t.get_success()),
            rgb(t.get_warning()),
            rgb(t.get_danger()),
        ];
        assert_eq!(got, want, "cockpit dark={dark} base palette changed");
    }
}

// SPEC: R2
#[test]
fn r2_theme_glass_and_depth_tokens_cover_all_four_families_dark_and_light() {
    let theme_src = ui_file("ui/theme.slint");
    let props: HashMap<String, (bool, String, String)> =
        brace_block(&theme_src, "export global Theme")
            .split(';')
            .filter_map(|stmt| {
                let (lhs, rhs) = stmt.split_once(':')?;
                let norm = lhs.replace('<', " <").replace('>', "> ");
                let w: Vec<&str> = norm.split_whitespace().collect();
                let i = w.iter().position(|s| *s == "property")?;
                let ty = w.get(i + 1)?.trim_matches(['<', '>']);
                let name = (*w.get(i + 2)?).to_string();
                Some((
                    name,
                    (w[..i].contains(&"out"), ty.into(), rhs.trim().into()),
                ))
            })
            .collect();
    for (name, want_ty, grad_deg, need_alpha) in GLASS_TOKENS {
        let (is_out, ty, expr) = props
            .get(name)
            .unwrap_or_else(|| panic!("theme.slint missing Theme.{name}"));
        assert!(
            *is_out && ty == want_ty,
            "Theme.{name}: want out <{want_ty}>"
        );
        let c: String = expr.chars().filter(|ch| !ch.is_whitespace()).collect();
        if let Some(deg) = grad_deg {
            assert!(
                c.contains(&format!("@linear-gradient({deg},")),
                "Theme.{name}: {deg}"
            );
            let spec_ok = deg != "90deg" || (c.contains("transparent") && c.contains("50%"));
            assert!(spec_ok, "Theme.{name}: specular stops missing");
        }
        let hex8 = |s: &str| s.bytes().take_while(|b| b.is_ascii_hexdigit()).count() == 8;
        let alpha = expr.contains(".with-alpha(") || expr.split('#').skip(1).any(hex8);
        assert!(
            !need_alpha || alpha,
            "Theme.{name} must be translucent: {expr}"
        );
        assert!(
            expr.contains("dark"),
            "Theme.{name} must branch on dark: {expr}"
        );
        let explicit =
            expr.contains("cockpit") && expr.contains("graphite") && expr.contains("solarized");
        let derived = !expr.contains("cockpit") && FAMILY_TOKENS.iter().any(|t| expr.contains(t));
        assert!(
            explicit || derived || name == "specular-edge",
            "Theme.{name}: 4 families"
        );
    }
}

// SPEC: R2
#[test]
fn r2_primitives_tab_strips_and_header_adopt_glass_depth() {
    let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let widgets = ui_file("ui/widgets.slint");
    let btn = brace_block(&widgets, "export component Button inherits Rectangle");
    let btn_c = compact(btn);
    assert!(
        btn_c.contains("@linear-gradient(180deg,"),
        "Button primary must use 180deg gradient"
    );
    assert!(
        btn_c.contains("Theme.glow-accent"),
        "Button primary must use Theme.glow-accent shadow"
    );
    let border_stmt = btn
        .split(';')
        .find(|s| s.trim_start().starts_with("border-color:"))
        .expect("Button border-color");
    let hover = border_stmt
        .split_once("touch.has-hover")
        .map_or("", |(_, r)| r);
    assert!(
        hover.contains("Theme.accent") || hover.contains("Theme.glow-accent"),
        "Button secondary hover border glow: {border_stmt}"
    );
    let app = ui_file("ui/app.slint");
    let pill = brace_block(&app, "component TelemetryPill inherits Rectangle");
    let pill_row = compact(brace_block(pill, "row := HorizontalLayout"));
    assert!(
        pill_row.contains("Rectangle{")
            && pill_row.contains("border-radius:")
            && pill_row.contains("root.tone"),
        "TelemetryPill must render a colored indicator dot using root.tone inside row"
    );
    for (file, header, needles) in CHROME_CHECKS {
        let src = ui_file(file);
        let body = compact(brace_block(&src, header));
        for needle in needles {
            assert!(
                body.contains(needle),
                "{file} `{header}` missing `{needle}`"
            );
        }
    }
}

// SPEC: R1, R2
#[test]
fn r1_r2_runtime_header_tabs_and_chrome_fit_all_widths_platforms_and_locales() {
    let h = Harness::open(1480, 920, "graph", Some("start"));
    for (lang, _) in PILL_LOCALES {
        for platform in [0, 1, 2] {
            for (w, vp_h) in [(1480usize, 920usize), (960, 920), (500, 820)] {
                assert_header_frame(&h, w, vp_h, platform, lang);
            }
        }
    }
    let body_top = (920.0 - h.ui.get_content_height()).max(0.0) + h.ui.get_body_top();
    let (y_top, y_bot) = ((body_top - 44.0) as usize, (body_top - 4.0) as usize);
    let mut samples = BTreeSet::new();
    for family in 0..4 {
        for dark in [false, true] {
            h.ui.invoke_set_look(family, dark);
            let buf = h.render(1480, 920);
            samples.insert((buf[y_top * 1480 + 1470], buf[y_bot * 1480 + 1470]));
        }
    }
    assert!(
        samples.len() >= 6,
        "4 families x Dark/Light header surfaces must vary: {samples:?}"
    );
    for (kind, want_h) in [
        ("DocTab", 34.0_f32),
        ("PaneStrip", 38.0),
        ("ViewTabChip", 30.0),
    ] {
        let el = ElementHandle::find_by_element_type_name(&h.ui, kind)
            .find(|e| e.size().height > 0.0)
            .unwrap_or_else(|| panic!("missing {kind}"));
        assert!(
            (el.size().height - want_h).abs() < 0.5,
            "{kind} h={:.1} != {want_h}",
            el.size().height
        );
    }
}

// SPEC: R1
#[test]
fn r1_testability_rule_column_widened_and_unelided_across_platforms() {
    let mk = |rule: &str| QualityModel {
        section: 11,
        testability: TestabilityCockpitData {
            shown: true,
            rows: ModelRc::new(VecModel::from(vec![TestabilityRowItem {
                id: "r1".into(),
                rule: rule.into(),
                node: "crates/app/src/coupled.rs".into(),
                ..Default::default()
            }])),
            ..Default::default()
        },
        ..Default::default()
    };
    let (base, alt) = (
        mk(RULE_HIGH_CONCRETE_FAN_OUT),
        mk("testability-high-concrete-fan-ouW"),
    );
    let h = Harness::open(1480, 1300, "quality", None);
    h.ui.global::<QualityData>().set_model(base.clone());
    for platform in [0, 1, 2] {
        h.ui.global::<Theme>().set_platform(platform);
        for w in [1480usize, 960] {
            let buf_a = h.render(w, 1300);
            let cell = ElementHandle::find_by_accessible_label(&h.ui, RULE_HIGH_CONCRETE_FAN_OUT)
                .find(|e| e.size().width > 0.0)
                .unwrap_or_else(|| panic!("p={platform} w={w}: missing rule cell"));
            let (cp, cs) = (cell.absolute_position(), cell.size());
            h.ui.global::<QualityData>().set_model(alt.clone());
            let buf_b = h.render(w, 1300);
            h.ui.global::<QualityData>().set_model(base.clone());
            let (x0, y0) = (cp.x.floor() as usize, cp.y.floor() as usize);
            let (rw, rh) = (cs.width.floor() as usize, cs.height.floor() as usize);
            let differs = (0..rh).any(|dy| {
                let s = (y0 + dy) * w + x0;
                buf_a[s..s + rw] != buf_b[s..s + rw]
            });
            assert!(differs, "p={platform} w={w}: rule elided in {rw}px cell");
            assert!(
                cs.width >= 290.0,
                "p={platform} w={w}: rule cell width {:.1} < 290px",
                cs.width
            );
        }
    }
    let widths: Vec<u32> = ui_file("ui/testability_cockpit.slint")
        .split("rule-col-w:")
        .skip(1)
        .filter_map(|s| {
            s.trim_start()
                .split_once("px;")
                .and_then(|(n, _)| n.parse().ok())
        })
        .collect();
    assert!(
        widths.len() >= 2 && widths.iter().all(|&px| px >= 290),
        "rule-col-w must be >= 290px: {widths:?}"
    );
}

fn set_locale_platform(h: &Harness, platform: i32, lang: &str) -> bool {
    h.ui.global::<Theme>().set_platform(platform);
    // Compiled UI bundles gettext `.po` tables and must never lose them;
    // `ui-live` (interpreted Slint in CI slim/db jobs) carries no bundled `.po`.
    let bundled = if cfg!(feature = "ui-live") {
        slint::select_bundled_translation(lang).is_ok()
    } else {
        slint::select_bundled_translation(lang).unwrap_or_else(|e| panic!("locale {lang}: {e:?}"));
        true
    };
    format::set_locale(&h.ui, Locale::from_code(lang));
    bundled
}

fn sample_graph_data(lang: &str, selected_row: i32, explorer_tab: i32) -> GraphData {
    let kpi = |v: &str, l: &str| KpiItem {
        value: v.into(),
        label: l.into(),
        note: SharedString::new(),
    };
    let kpis = if lang == "de" {
        [
            ("25", "Angezeigte Module"),
            ("64", "Abhängigkeiten (angezeigte Ebene)"),
            ("0", "Zyklusgruppen (angezeigte Ebene)"),
            ("5,16", "ACD (angezeigte Ebene)"),
        ]
    } else {
        [
            ("25", "Shown modules"),
            ("64", "Dependencies (shown level)"),
            ("0", "Cycle groups (shown level)"),
            ("5.16", "ACD (shown level)"),
        ]
    };
    let row = |i: i32, label: &str| TreeRow {
        row: i,
        node: i,
        label: label.into(),
        parent: -1,
        expandable: true,
        ..Default::default()
    };
    let (sel_lbl, sel_ref) = if selected_row >= 0 {
        ("svelo-core", "crates/svelo-core")
    } else {
        ("", "")
    };
    GraphData {
        id: 1,
        rows: ModelRc::new(VecModel::from(vec![
            row(0, "svelo-core"),
            row(1, "svelo-desktop"),
        ])),
        crumbs: ModelRc::new(VecModel::from(vec![Crumb {
            node: -1,
            label: "svelo-cockpit".into(),
        }])),
        kpis: ModelRc::new(VecModel::from(
            kpis.into_iter().map(|(v, l)| kpi(v, l)).collect::<Vec<_>>(),
        )),
        selected_row,
        selected_node: selected_row,
        selected_label: sel_lbl.into(),
        reference: sel_ref.into(),
        node_total: 25,
        explorer_tab,
        cycle: -1,
        ..Default::default()
    }
}

fn sample_arch_model(ch9_title: &str, chapter: i32) -> ArchitectureModel {
    let titles = [
        "Einführung und Ziele",
        "Randbedingungen",
        "Kontextabgrenzung",
        "Lösungsstrategie",
        "Bausteinsicht",
        "Laufzeitsicht",
        "Verteilungssicht",
        "Querschnittliche Konzepte",
        ch9_title,
        "Qualitätsanforderungen",
        "Risiken und technische Schulden",
        "Glossar",
    ];
    let chapters: Vec<ArcChapter> = titles
        .iter()
        .enumerate()
        .map(|(i, t)| ArcChapter {
            number: (i + 1) as i32,
            label: format!("{:02}", i + 1).into(),
            title: (*t).into(),
        })
        .collect();
    let lvl = ArcLevelItem {
        scope: -1,
        level: 1,
        label: "Projektübersicht".into(),
        current: true,
    };
    let card = |index: i32, x: f32| ArcCard {
        index,
        x,
        y: 20.0,
        w: 220.0,
        h: 90.0,
        name1: "svelo-engine".into(),
        files: 12,
        ..Default::default()
    };
    ArchitectureModel {
        state: 1,
        chapters: ModelRc::new(VecModel::from(chapters)),
        chapter,
        chapter_title: "5. Bausteinsicht".into(),
        file: "arc42.md".into(),
        editing: true,
        map: ArcMap {
            kind: 0,
            level: 1,
            levels: ModelRc::new(VecModel::from(vec![lvl.clone()])),
            crumbs: ModelRc::new(VecModel::from(vec![lvl])),
            scopes: ModelRc::new(VecModel::from(vec![SharedString::from("Projektübersicht")])),
            total: 64,
            internal: 42,
            cycles: KpiItem {
                value: "0".into(),
                label: "Paketzyklen".into(),
                note: SharedString::new(),
            },
            cards: ModelRc::new(VecModel::from(vec![card(0, 20.0), card(1, 360.0)])),
            lines: ModelRc::new(VecModel::from(vec![ArcLine {
                path: "M 240 60 L 360 60".into(),
                count: 3,
                ..Default::default()
            }])),
            dw: 620.0,
            dh: 140.0,
            relation_total: 1,
            ..Default::default()
        },
        map_id: "packages".into(),
        map_title: "Pakete".into(),
        map_shown: true,
        missing: 1,
        ..Default::default()
    }
}

fn assert_arch_viewport(h: &Harness, platform: i32, w: usize, tab: i32) {
    let data = h.ui.global::<ArchitectureData>();
    data.set_model(sample_arch_model("Architekturentscheidungen", 5));
    data.set_chapter_tab(tab);
    let _buf = h.render(w, 920);
    let ctx = format!("p={platform} de w={w} tab={tab}");
    let body_top = h.ui.get_body_top();
    let limit = w as f32 - 12.0;
    for kind in ["Button", "FigureSwitch", "Text"] {
        for el in ElementHandle::find_by_element_type_name(&h.ui, kind) {
            let (p, s) = (el.absolute_position(), el.size());
            if s.width <= 0.0 || p.y < body_top - 0.5 {
                continue;
            }
            assert!(
                p.x + s.width <= limit,
                "{ctx}: {kind} {:?} at y={:.1} overflows right edge ({:.1} > {limit:.1})",
                el.accessible_label(),
                p.y,
                p.x + s.width
            );
        }
    }
}

// SPEC: R1
#[test]
fn r1_graph_explorer_four_tabs_fit_default_width_across_platforms_and_locales() {
    let h = Harness::open(1480, 920, "graph", None);
    h.ui.global::<GraphPanels>().set_explorer_w(250.0);
    let cases = ["en", "de"].into_iter().flat_map(|lang| {
        [0, 1, 2]
            .into_iter()
            .flat_map(move |p| [0, 3].into_iter().map(move |a| (lang, p, a)))
    });
    for (lang, platform, active) in cases {
        let data = sample_graph_data(lang, -1, active);
        h.ui.set_graph_panes(ModelRc::new(VecModel::from(vec![data])));
        set_locale_platform(&h, platform, lang);
        let _buf = h.render(1480, 920);
        let ctx = format!("p={platform} lang={lang} active={active}");
        let (left, right, body_top) = (
            h.ui.get_body_left(),
            h.ui.get_body_left() + 250.0,
            h.ui.get_body_top(),
        );
        let mut tabs: Vec<(f32, f32, f32, f32)> =
            ElementHandle::find_by_element_type_name(&h.ui, "Tab")
                .map(|e| (e.absolute_position(), e.size()))
                .filter(|(p, s)| s.width > 0.0 && p.y >= body_top - 0.5)
                .map(|(p, s)| (p.x, p.y, p.x + s.width, s.height))
                .collect();
        assert_eq!(tabs.len(), 4, "{ctx}: expected 4 explorer tabs");
        tabs.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
        for &(x0, _, x1, th) in &tabs {
            assert!(
                x0 >= left + 4.0 && x1 <= right - 4.0 && th >= 20.0,
                "{ctx}: tab [{x0:.1}..{x1:.1}] overflows 250px explorer [{left:.1}..{right:.1}]"
            );
        }
        for pair in tabs.windows(2) {
            assert!(
                (pair[0].1 - pair[1].1).abs() >= 4.0 || pair[0].2 <= pair[1].0 + 0.5,
                "{ctx}: explorer tabs overlap: {pair:?}"
            );
        }
    }
}

// SPEC: R1
#[test]
fn r1_graph_scope_bar_and_toolbar_fit_without_overflow_in_de_and_en() {
    let h = Harness::open(1480, 920, "graph", None);
    h.ui.global::<GraphPanels>().set_explorer_w(250.0);
    h.ui.global::<GraphPanels>().set_details_w(320.0);
    let cases = [(1480usize, -1i32), (1480, 0), (960, -1), (960, 0)]
        .into_iter()
        .flat_map(|(w, sel)| {
            ["de", "en"]
                .into_iter()
                .flat_map(move |lang| [0, 1, 2].into_iter().map(move |p| (w, sel, lang, p)))
        });
    for (w, sel, lang, platform) in cases {
        let data = sample_graph_data(lang, sel, 0);
        h.ui.set_graph_panes(ModelRc::new(VecModel::from(vec![data])));
        let bundled = set_locale_platform(&h, platform, lang);
        let _buf = h.render(w, 920);
        let ctx = format!("p={platform} lang={lang} w={w} sel={sel}");
        let body_top = h.ui.get_body_top();
        let graph_w = w as f32 - h.ui.get_body_left();
        let details_w = if sel >= 0 && graph_w >= 600.0 {
            if graph_w >= 900.0 { 320.0 } else { 240.0 }
        } else {
            0.0
        };
        let main_right = w as f32 - details_w;
        let required = if bundled && lang == "de" {
            ["Weitere Kennzahlen", "Wird genutzt von (0)"]
        } else {
            ["More metrics", "Used by (0)"]
        };
        for lbl in required {
            let btn = ElementHandle::find_by_accessible_label(&h.ui, lbl)
                .find(|e| e.size().width > 0.0)
                .unwrap_or_else(|| panic!("{ctx}: missing {lbl:?}"));
            let (p, s) = (btn.absolute_position(), btn.size());
            assert!(
                p.x + s.width <= main_right - 2.0,
                "{ctx}: `{lbl}` clipped at {:.1} > main_right {main_right:.1}",
                p.x + s.width
            );
        }
        for el in ElementHandle::find_by_element_type_name(&h.ui, "Button") {
            let (p, s) = (el.absolute_position(), el.size());
            if s.width <= 0.0 || p.y < body_top - 0.5 {
                continue;
            }
            let limit = if details_w > 0.0 && p.x >= main_right - 1.0 {
                w as f32 - 2.0
            } else {
                main_right - 2.0
            };
            assert!(
                p.x + s.width <= limit,
                "{ctx}: button {:?} clipped at {:.1} > {limit:.1}",
                el.accessible_label(),
                p.x + s.width
            );
        }
    }
}

// SPEC: R1
#[test]
fn r1_architecture_header_diagram_and_sidebar_fit_de_linux_960_and_1480() {
    let h = Harness::open(1480, 920, "architecture", None);
    h.ui.global::<RichData>().set_reading(true);
    let data = h.ui.global::<ArchitectureData>();
    for platform in [0, 2] {
        set_locale_platform(&h, platform, "de");
        for (w, tab) in [(960usize, 0), (960, 1), (1480, 0), (1480, 1)] {
            assert_arch_viewport(&h, platform, w, tab);
        }
        for chapter in [5, 9] {
            data.set_model(sample_arch_model("Architekturentscheidungen", chapter));
            data.set_chapter_tab(0);
            let buf_a = h.render(1480, 920);
            let sidebar_left = h.ui.get_body_left() + 16.0;
            let sidebar_right = sidebar_left + 268.0;
            let ctx = format!("p={platform} de w=1480 ch={chapter}");
            let mut ch_btns: Vec<(f32, f32, f32, f32)> =
                ElementHandle::find_by_element_type_name(&h.ui, "ChapterButton")
                    .map(|e| (e.absolute_position(), e.size()))
                    .filter(|(_, s)| s.width > 0.0)
                    .map(|(p, s)| (p.x, p.y, p.x + s.width, p.y + s.height))
                    .collect();
            ch_btns.sort_by(|a, b| a.1.total_cmp(&b.1));
            let ch9 = ch_btns
                .get(8)
                .unwrap_or_else(|| panic!("{ctx}: missing ch9"));
            assert!(
                ch9.2 <= sidebar_right - 4.0,
                "{ctx}: ch9 right {:.1} > sidebar_right {:.1}",
                ch9.2,
                sidebar_right
            );
            data.set_model(sample_arch_model("ArchitekturentscheidungXX", chapter));
            let buf_b = h.render(1480, 920);
            let (y0, y1) = (ch9.1.floor() as usize, ch9.3.ceil() as usize);
            let (in_x0, in_x1) = (
                sidebar_left as usize,
                (sidebar_right - 4.0).floor() as usize,
            );
            let (bl_x0, bl_x1) = (
                (sidebar_right - 2.0).floor() as usize,
                (sidebar_right + 16.0).ceil() as usize,
            );
            let inside_diff = (y0..y1).any(|y| {
                buf_a[y * 1480 + in_x0..y * 1480 + in_x1]
                    != buf_b[y * 1480 + in_x0..y * 1480 + in_x1]
            });
            let border_bleed = (y0..y1).any(|y| {
                buf_a[y * 1480 + bl_x0..y * 1480 + bl_x1]
                    != buf_b[y * 1480 + bl_x0..y * 1480 + bl_x1]
            });
            assert!(
                inside_diff && !border_bleed,
                "{ctx}: ch9 title elided or collided with 268px sidebar edge (inside={inside_diff}, bleed={border_bleed})"
            );
        }
    }
}
