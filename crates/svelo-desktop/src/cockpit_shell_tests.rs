//! Acceptance tests for R2 (Mission Control Shell): Left Icon-Rail (`56px`),
//! compact Telemetry Header (`42px`–`46px`), eager telemetry population without
//! visiting Start, `body-left` / `EmptyStart` hiding, and PNG export crop wiring.

use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{Model, PhysicalSize};
use svelo_engine::AnalysisRun;
use svelo_engine::core::{
    Config, DebtDensity, DecouplingLevel, Graph, HealthIndex, HealthLevel, Report, ReviewKpis,
    ReviewSources, Status as ReportStatus, Summary,
};

use crate::context::Analysis;
use crate::documents::{self, Status as DocStatus, Store};
use crate::panes::VIEWS;
use crate::tab_support::texts_check::po_de;
use crate::ui::AppWindow;

const EXPECTED_GROUPS: &[&[&str]] = &[
    &["start", "architecture"],
    &["graph", "dsm", "calls"],
    &[
        "services", "database", "runtime", "screens", "access", "domain",
    ],
    &["quality", "security"],
];

const REMOVED_HEADER_TOKENS: &[&str] = &[
    "ViewBarTab",
    "pure function bar(",
    "m-labels",
    "tabs := HorizontalLayout",
];

const REQUIRED_HEADER_TOKENS: &[&str] = &[
    "root.analysis-busy",
    "Theme.accent",
    "Theme.danger",
    "Theme.success",
    "Theme.muted",
    "root.project",
    "root.sub-projects",
    "root.split-right()",
    "root.show-explorer",
    "root.show-details",
    "SearchField",
    "root.search(",
    "root.hits",
    "root.reveal-hit(",
    "Icons.sun",
    "Icons.moon",
    "about.show()",
];

const PILL_CONTRACTS: &[(&str, &str, &str)] = &[
    (
        "root.telemetry.score!=\"\"",
        "root.navigate(\"start\")",
        "score",
    ),
    (
        "root.telemetry.decoupling!=\"\"",
        "root.navigate(\"start\")",
        "decoupl",
    ),
    (
        "root.telemetry.cycles-known",
        "root.navigate(\"graph\")",
        "cycle",
    ),
    (
        "root.telemetry.loc!=\"\"",
        "root.navigate(\"start\")",
        "loc",
    ),
];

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

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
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

fn quoted_strings(s: &str) -> Vec<String> {
    let (mut out, mut chars) = (Vec::new(), s.chars());
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut buf = String::new();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                buf.extend(chars.next());
            } else if ch == '"' {
                break;
            } else {
                buf.push(ch);
            }
        }
        out.push(buf);
    }
    out
}

fn parse_rail_groups(body: &str) -> (Vec<Vec<String>>, usize) {
    let (mut groups, mut current, mut dividers, mut pending) =
        (Vec::new(), Vec::new(), 0usize, false);
    let mut rest = body;
    while let Some((line, tail)) = rest
        .split_once('\n')
        .or((!rest.is_empty()).then_some((rest, "")))
    {
        let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        let (found, next_rest) = if compact.contains("for") && line.contains("in [") {
            let b = rest.find('[').unwrap_or(0);
            let e = rest[b..].find(']').map_or(rest.len(), |n| b + n + 1);
            (quoted_strings(&rest[b..e]), rest.get(e..).unwrap_or(""))
        } else {
            let lit = line
                .split_once("view:")
                .and_then(|(_, after)| quoted_strings(after).into_iter().next());
            (lit.into_iter().collect(), tail)
        };
        let is_div = line.contains("Divider")
            || line.contains("Separator")
            || ((compact.contains("height:1px") || compact.contains("height:2px"))
                && !compact.contains("width:1px"));
        let mut added = false;
        for v in found {
            if VIEWS.contains(&v.as_str()) {
                if pending && !current.is_empty() {
                    groups.push(std::mem::take(&mut current));
                    dividers += 1;
                    pending = false;
                }
                current.push(v);
                added = true;
            }
        }
        if !added && !current.is_empty() && is_div {
            pending = true;
        }
        rest = next_rest;
    }
    if !current.is_empty() {
        groups.push(current);
    }
    (groups, dividers)
}

fn sample_analysis(
    nodes: u32,
    sccs: u32,
    graph_kpis: Option<ReviewKpis>,
    report_kpis: Option<ReviewKpis>,
) -> Arc<Analysis> {
    let graph = Graph {
        schema_version: 1,
        root: ".".into(),
        nodes: Vec::new(),
        edges: Vec::new(),
        semantic: None,
        review_kpis: graph_kpis,
    };
    let report = Report {
        schema_version: 1,
        summary: Summary {
            nodes,
            edges: 0,
            sccs,
            largest_scc: if sccs > 0 { 2 } else { 0 },
            layer_violations: 0,
            status: if sccs > 0 {
                ReportStatus::Fail
            } else {
                ReportStatus::Pass
            },
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: report_kpis,
    };
    Arc::new(Analysis {
        root: Path::new("/tmp/svelo-cockpit-shell-test").to_path_buf(),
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

fn full_kpis() -> ReviewKpis {
    ReviewKpis {
        health: Some(HealthIndex {
            score: Some(72.46),
            level: Some(HealthLevel::Yellow),
            trend: Some(1.4),
            ..Default::default()
        }),
        decoupling_level: Some(DecouplingLevel {
            dl: 0.75,
            independent_modules: 6,
            layers: 3,
            ..Default::default()
        }),
        debt: Some(DebtDensity {
            markers: 12,
            loc: 20_000,
            per_kloc: Some(0.6),
            ..Default::default()
        }),
        ..Default::default()
    }
}

// SPEC: R2
#[test]
fn cockpit_rail_defines_56px_four_groups_icons_a11y_tips_context_menu_and_cmd_k() {
    let clean = strip_comments(&ui_file("ui/cockpit_rail.slint"));
    let compact: String = clean.chars().filter(|c| !c.is_whitespace()).collect();
    let exported = brace_block(&clean, "export component");
    let exp_compact: String = exported.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        exp_compact.contains("width:root.expanded?224px:66px"),
        "rail must switch between 224px expanded and 66px collapsed"
    );

    let (groups, dividers) = parse_rail_groups(exported);
    let got: Vec<Vec<&str>> = groups
        .iter()
        .map(|g| g.iter().map(String::as_str).collect())
        .collect();
    let want: Vec<Vec<&str>> = EXPECTED_GROUPS.iter().map(|g| g.to_vec()).collect();
    assert_eq!(dividers, 3, "expected 3 dividers for 4 groups: {got:?}");
    assert_eq!(got, want, "rail must render all 13 VIEWS in 4 groups");

    for view in VIEWS {
        assert!(
            clean.contains(&format!("Icons.{view}")),
            "cockpit_rail.slint must use vector icon Icons.{view}"
        );
    }
    for token in [
        "Icons.command",
        "Icon",
        "Theme.accent",
        "TipArea",
        "ContextMenuArea",
        "@tr(\"Open in new tab\")",
        "@tr(\"Open to the side\")",
        "PointerEventButton.right",
    ] {
        assert!(
            clean.contains(token),
            "cockpit_rail.slint missing `{token}`"
        );
    }
    assert!(
        compact.contains("accessible-label:Views.label("),
        "cockpit_rail.slint must set accessible-label: Views.label(...)"
    );
}

// SPEC: R2
#[test]
fn app_telemetry_header_replaces_13_tab_bar_with_status_dot_pills_and_search() {
    let clean = strip_comments(&ui_file("ui/app.slint"));
    let header = brace_block(&clean, "header := Rectangle");
    let hc: String = header.chars().filter(|c| !c.is_whitespace()).collect();

    for removed in REMOVED_HEADER_TOKENS {
        assert!(
            !header.contains(removed),
            "app.slint header must remove legacy 13-tab strip token `{removed}`"
        );
    }
    let height_px: u32 = header
        .lines()
        .find_map(|l| l.trim().strip_prefix("height:"))
        .and_then(|v| v.trim().strip_suffix(';'))
        .and_then(|v| v.trim().strip_suffix("px"))
        .and_then(|n| n.parse().ok())
        .expect("header := Rectangle must declare a literal pixel `height: <N>px;`");
    assert!(
        (46..=50).contains(&height_px),
        "telemetry header height must be 46px..=50px, got {height_px}px"
    );
    for token in REQUIRED_HEADER_TOKENS {
        assert!(
            header.contains(token),
            "telemetry header in app.slint must keep `{token}`"
        );
    }
    let lower = header.to_ascii_lowercase();
    for &(guard, nav, label) in PILL_CONTRACTS {
        assert!(hc.contains(guard), "telemetry pill missing guard `{guard}`");
        assert!(
            hc.contains(nav),
            "telemetry pill missing navigation `{nav}`"
        );
        assert!(lower.contains(label), "telemetry pill missing `{label}`");
    }
}

// SPEC: R2
#[test]
fn app_body_left_rail_guard_projects_menu_and_export_crop_wiring() {
    let app = strip_comments(&ui_file("ui/app.slint"));
    let ac: String = app.chars().filter(|c| !c.is_whitespace()).collect();

    assert!(
        app.contains("cockpit_rail.slint"),
        "import cockpit_rail.slint"
    );
    assert!(
        ac.contains("outproperty<length>body-left:")
            && ac.contains("224px")
            && ac.contains("66px")
            && ac.contains("outproperty<length>body-top:"),
        "app.slint must export `out property <length> body-left` alongside body-top"
    );
    assert!(
        app.contains("HeaderTelemetry") && ac.contains("inproperty<HeaderTelemetry>telemetry"),
        "app.slint must expose HeaderTelemetry on AppWindow"
    );

    let menu = brace_block(&app, "ProjectsMenu {");
    let mc: String = menu.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        menu.contains("menu-x:") && menu.contains("menu-y:") && !mc.contains("menu-y:38px+50px"),
        "ProjectsMenu must be cleanly anchored to the compact 42px–46px header"
    );

    let export_ui =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/export_ui.rs"))
            .expect("read src/export_ui.rs");
    assert!(
        export_ui.contains("get_body_left()") && export_ui.contains("get_body_top()"),
        "export_ui.rs must pass both ui.get_body_left() and ui.get_body_top() into png::Body"
    );
}

// SPEC: R2
#[test]
fn runtime_body_left_and_eager_telemetry_populate_without_visiting_start() {
    let _window = software_window(1480, 920);
    let ui = AppWindow::new().expect("window");
    crate::format::wire(&ui);
    crate::panes_ui::wire(&ui);

    documents::with_store(|s| *s = Store::default());
    crate::documents_ui::refresh(&ui);
    assert!(!ui.get_has_doc() && ui.get_docs().row_count() == 0);
    assert_eq!(ui.get_body_left(), 0.0, "EmptyStart must set body-left = 0");
    let empty = ui.get_telemetry();
    assert!(
        !empty.measured && !empty.cycles_known && empty.score.is_empty() && empty.loc.is_empty(),
        "EmptyStart must leave telemetry unmeasured: {empty:?}"
    );

    let doc_id = documents::with_store(|s| {
        let (id, _) = s.open(Path::new("/tmp/svelo-cockpit-measured"));
        let doc = s.get_mut(id).expect("doc");
        doc.status = DocStatus::Ready;
        doc.analysis = Some(sample_analysis(10, 3, Some(full_kpis()), None));
        id
    });
    crate::documents_ui::refresh(&ui);
    assert_eq!(ui.get_body_left(), 224.0, "open doc defaults to 224px rail");
    ui.set_rail_expanded(false);
    assert_eq!(
        ui.get_body_left(),
        66.0,
        "collapsed rail sets body-left = 66"
    );
    ui.set_rail_expanded(true);
    assert_eq!(
        ui.get_body_left(),
        224.0,
        "re-expanded rail sets body-left = 224"
    );
    assert_eq!(ui.get_tab(), "graph", "Start tab was not visited");
    assert!(
        documents::with_active_state(|_: &mut crate::start_ui::StartState| ()).is_none(),
        "StartState must remain unbuilt when telemetry populates eagerly"
    );
    let t = ui.get_telemetry();
    assert!(t.measured && t.cycles_known && t.cycles == 3, "{t:?}");
    assert!(t.score.contains("72") && t.decoupling.contains("75") && t.decoupling.contains('%'));
    assert!(t.loc.contains("20") && t.loc != "0", "{t:?}");

    documents::with_store(|s| {
        let doc = s.get_mut(doc_id).expect("doc");
        doc.status = DocStatus::Loading;
        doc.analysis = None;
    });
    crate::documents_ui::refresh(&ui);
    let loading = ui.get_telemetry();
    assert!(!loading.measured && !loading.cycles_known && loading.score.is_empty());
    assert_eq!(
        ui.get_body_left(),
        224.0,
        "loading open doc keeps 224px rail"
    );

    documents::with_store(|s| *s = Store::default());
    crate::documents_ui::refresh(&ui);
    assert_eq!(ui.get_body_left(), 0.0, "closing all docs resets body-left");
}

// SPEC: R2
#[test]
fn runtime_telemetry_omits_unmeasured_and_nan_and_reads_report_fallback() {
    let _window = software_window(1480, 920);
    let ui = AppWindow::new().expect("window");
    crate::format::wire(&ui);
    crate::panes_ui::wire(&ui);

    let doc_id = documents::with_store(|s| {
        *s = Store::default();
        let (id, _) = s.open(Path::new("/tmp/svelo-cockpit-unmeasured"));
        s.get_mut(id).expect("doc").status = DocStatus::Ready;
        id
    });
    let push = |nodes, sccs, r_kpis| {
        documents::with_store(|s| {
            s.get_mut(doc_id).expect("doc").analysis =
                Some(sample_analysis(nodes, sccs, None, r_kpis));
        });
        crate::documents_ui::refresh(&ui);
        ui.get_telemetry()
    };

    let clean = push(10, 0, None);
    assert!(clean.measured && clean.cycles_known && clean.cycles == 0);
    assert!(clean.score.is_empty() && clean.decoupling.is_empty() && clean.loc.is_empty());

    let nan_kpis = ReviewKpis {
        health: Some(HealthIndex {
            score: Some(f64::NAN),
            ..Default::default()
        }),
        decoupling_level: Some(DecouplingLevel {
            dl: f64::INFINITY,
            ..Default::default()
        }),
        ..Default::default()
    };
    let bad = push(0, 0, Some(nan_kpis));
    assert!(
        !bad.measured && !bad.cycles_known && bad.score.is_empty() && bad.decoupling.is_empty()
    );

    let report_only = ReviewKpis {
        health: Some(HealthIndex {
            score: Some(88.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    let fb = push(5, 0, Some(report_only));
    assert!(fb.measured && fb.score.contains("88") && fb.cycles_known && fb.cycles == 0);
    assert!(fb.decoupling.is_empty() && fb.loc.is_empty());
}

// SPEC: R2
#[test]
fn cockpit_rail_tr_strings_have_german_translations() {
    let rail = strip_comments(&ui_file("ui/cockpit_rail.slint"));
    let po = po_de();
    let mut checked = 0usize;
    for chunk in rail.split("@tr(").skip(1) {
        let args = &chunk[..chunk.find(')').unwrap_or(chunk.len())];
        if args.contains("=>") {
            continue;
        }
        if let Some(id) = quoted_strings(args).into_iter().next() {
            assert!(
                po.get(&id).is_some_and(|s| !s.is_empty()),
                "cockpit_rail.slint @tr({id:?}) missing German translation in lang/de/*.po"
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 2,
        "expected @tr strings in cockpit_rail.slint, found {checked}"
    );
}

fn slint_prop<'a>(block: &'a str, name: &str) -> &'a str {
    let prefix = format!("{name}:");
    for stmt in block.split(';') {
        if let Some(rest) = stmt.trim().strip_prefix(&prefix) {
            return rest.trim();
        }
    }
    panic!("missing `{name}:` in block:\n{block}");
}

fn eval_header_cond(cond: &str, level: i32, platform: i32) -> bool {
    cond.split("||").any(|or_part| {
        or_part.split("&&").all(|raw| {
            let c = raw.trim();
            let (op, lhs, rhs) = ["==", "!=", "<"]
                .into_iter()
                .find_map(|op| c.split_once(op).map(|(l, r)| (op, l.trim(), r.trim())))
                .unwrap_or_else(|| panic!("unsupported condition `{c}`"));
            let lv = match lhs {
                "header.level" => level,
                "Theme.platform" => platform,
                other => panic!("unsupported lhs `{other}`"),
            };
            let rv: i32 = rhs.parse().unwrap_or_else(|_| panic!("bad int `{rhs}`"));
            match op {
                "==" => lv == rv,
                "!=" => lv != rv,
                "<" => lv < rv,
                _ => unreachable!(),
            }
        })
    })
}

fn eval_header_str(expr: &str, level: i32, platform: i32) -> String {
    let s = expr.trim();
    let (mut depth, mut nested, mut in_str) = (0usize, 0usize, false);
    let (mut q_pos, mut c_pos) = (None, None);
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'"' => in_str = !in_str,
            b'(' if !in_str => depth += 1,
            b')' if !in_str => depth = depth.saturating_sub(1),
            b'?' if !in_str && depth == 0 => {
                if q_pos.is_none() {
                    q_pos = Some(i);
                } else {
                    nested += 1;
                }
            }
            b':' if !in_str && depth == 0 && q_pos.is_some() => {
                if nested == 0 {
                    c_pos = Some(i);
                    break;
                }
                nested -= 1;
            }
            _ => {}
        }
    }
    if let (Some(q), Some(c)) = (q_pos, c_pos) {
        let branch = if eval_header_cond(&s[..q], level, platform) {
            &s[q + 1..c]
        } else {
            &s[c + 1..]
        };
        return eval_header_str(branch, level, platform);
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        return eval_header_str(inner, level, platform);
    }
    s.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(s)
        .to_string()
}

// SPEC: R2
#[test]
fn header_command_palette_never_duplicates_glyph_and_has_level1_icon() {
    let clean = strip_comments(&ui_file("ui/app.slint"));
    let header = brace_block(&clean, "header := Rectangle");
    let call_at = header
        .find("root.open-command-palette()")
        .expect("header must contain command-palette button");
    let before = &header[..call_at];
    let btn_at = before.rfind("Button {").expect("command-palette Button");
    let guard_start = before[..btn_at].rfind(['}', ';', '{']).map_or(0, |i| i + 1);
    let guard: String = before[guard_start..btn_at]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let btn = brace_block(&header[btn_at..], "Button {");
    let (icon_expr, text_expr) = (slint_prop(btn, "icon"), slint_prop(btn, "text"));

    for level in [0, 1] {
        for platform in [0, 1, 2] {
            let icon = eval_header_str(icon_expr, level, platform);
            let text = eval_header_str(text_expr, level, platform);
            assert!(
                !(icon == "Icons.command" && (text.contains('⌘') || text == "Ctrl+K")),
                "level {level} platform {platform}: Icons.command must never pair with {text:?}"
            );
            let want = match (level, platform) {
                (0, 0) => ("Icons.command", "K"),
                (0, _) => ("", "Ctrl+K"),
                _ => ("Icons.command", ""),
            };
            assert_eq!(
                (icon.as_str(), text.as_str()),
                want,
                "level {level} platform {platform}"
            );
        }
    }
    assert!(
        guard.contains("ifheader.level<2:"),
        "command button must render at levels 0 and 1, got `{guard}`"
    );

    let m_cmd = brace_block(header, "m-cmd := Button");
    assert!(header.contains("m-cmd.min-width"), "header uses m-cmd");
    let (m_icon, m_text) = (slint_prop(m_cmd, "icon"), slint_prop(m_cmd, "text"));
    for platform in [0, 1, 2] {
        let got = (
            eval_header_str(m_icon, 0, platform),
            eval_header_str(m_text, 0, platform),
        );
        let want = if platform == 0 {
            ("Icons.command", "K")
        } else {
            ("", "Ctrl+K")
        };
        assert_eq!(
            (got.0.as_str(), got.1.as_str()),
            want,
            "m-cmd platform {platform}"
        );
    }
}
