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
    AppWindow, DocItem, HeaderTelemetry, PaneItem, QualityData, QualityModel, SubProjectItem,
    TabItem, TestabilityCockpitData, TestabilityRowItem, Theme,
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
    h.ui.global::<Theme>().set_platform(platform);
    slint::select_bundled_translation(lang).unwrap_or_else(|e| panic!("locale {lang}: {e:?}"));
    format::set_locale(&h.ui, Locale::from_code(lang));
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
        for lbl in PILL_LOCALES.iter().find(|(l, _)| *l == lang).unwrap().1 {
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
