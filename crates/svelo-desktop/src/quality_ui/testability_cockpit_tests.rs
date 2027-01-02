//! Acceptance tests for Ticket 07 (`SPEC: R6`): Testability Split Analytics
//! Cockpit (5-bucket Concrete Fan-Out Histogram with `>= 12` threshold marker,
//! Static Test Association Ring `tested / total` strictly without `%`/Score,
//! dense Triage Table preserving scope/search/20-per-page pagination, honest
//! inline ratio bars from `TestabilityFinding.{metric_value, metric_threshold}`
//! without desktop recomputation, clickable detail box + `Locate in graph`,
//! responsive 2-col/1-col rendering without overflow or sibling stretch,
//! Cockpit Dark/Light themes, and unique German translations).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, ModelRc, PhysicalSize, VecModel};
use svelo_engine::analysis::{
    FanOutBucket, HIGH_CONCRETE_FAN_OUT_THRESHOLD, HIGH_FAN_IN_THRESHOLD,
    RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE, TESTABILITY_LIMITATION, TestabilityFinding,
    TestabilityReport,
};
use svelo_engine::core::{QualitySubAttribute, Severity};

use super::notes::Section;
use super::rows::{self, NodeInfo, Scope, Source};
use super::state::PAGE;
use super::testability;
use super::testability_cockpit::{self, AssociationRing, HistogramBucket, TriageRow};
use crate::tab_support::{Texts, texts_check};
use crate::ui::{
    AppWindow, PaneItem, QualityData, QualityModel, TestabilityBucketItem, TestabilityCockpitData,
    TestabilityRowItem, Theme,
};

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

struct CockpitHarness {
    window: Rc<MinimalSoftwareWindow>,
    ui: AppWindow,
    platform: i32,
    family: i32,
    dark: bool,
}

impl CockpitHarness {
    fn mount(w: usize, h: usize, model: QualityModel) -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(PhysicalSize::new(w as u32, h as u32));
        ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
        let _ = slint::platform::set_platform(Box::new(Pixels));
        let _ = slint::select_bundled_translation("en");
        let ui = AppWindow::new().expect("AppWindow");
        crate::format::wire(&ui);
        let theme = ui.global::<Theme>();
        let (platform, family, dark) = (theme.get_platform(), theme.get_family(), theme.get_dark());
        ui.set_has_doc(true);
        ui.set_panes(ModelRc::new(VecModel::from(vec![PaneItem {
            id: 0,
            view: "quality".into(),
            ..Default::default()
        }])));
        ui.global::<QualityData>().set_model(model);
        ui.show().expect("shown");
        Self {
            window,
            ui,
            platform,
            family,
            dark,
        }
    }

    fn quality_model(cockpit: TestabilityCockpitData, empty_title: &str) -> QualityModel {
        let shown = cockpit.rows.row_count() as i32;
        let total = cockpit.total_findings;
        QualityModel {
            loading: false,
            section: Section::Testability.index() as i32,
            scope_summary: "All packages".into(),
            status: if cockpit.shown {
                "Analysis: ready".into()
            } else {
                "Analysis: unavailable".into()
            },
            status_slot: if cockpit.shown { 0 } else { 3 },
            status_detail: format!("{shown} / {total} matching records").into(),
            more: shown < total,
            empty_title: empty_title.into(),
            testability: cockpit,
            ..Default::default()
        }
    }

    fn frame(&self, w: usize, h: usize) -> Vec<PremultipliedRgbaColor> {
        let mut buf = vec![PremultipliedRgbaColor::default(); w * h];
        self.window.request_redraw();
        self.window.draw_if_needed(|r| {
            r.render(&mut buf, w);
        });
        buf
    }

    fn resize(&self, w: usize, h: usize) {
        self.window.set_size(PhysicalSize::new(w as u32, h as u32));
    }

    fn visible(&self, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(&self.ui, label).find(|e| e.size().width > 0.0)
    }

    fn visible_texts_below(&self, min_y: f32) -> Vec<(String, ElementHandle)> {
        ElementHandle::find_by_element_type_name(&self.ui, "Text")
            .filter(|e| e.size().width > 0.0 && e.absolute_position().y >= min_y)
            .filter_map(|e| e.accessible_label().map(|l| (l.to_string(), e)))
            .collect()
    }

    fn click(&self, label: &str, viewport_h: usize) {
        let elem = self
            .visible(label)
            .unwrap_or_else(|| panic!("expected visible element with label {label:?}"));
        let (pos, sz) = (elem.absolute_position(), elem.size());
        let center = LogicalPosition::new(pos.x + sz.width / 2.0, pos.y + sz.height / 2.0);
        assert!(
            center.y > 0.0 && center.y < viewport_h as f32,
            "target {label:?} at y={} outside viewport {viewport_h}",
            center.y
        );
        self.window
            .dispatch_event(WindowEvent::PointerMoved { position: center });
        self.window.dispatch_event(WindowEvent::PointerPressed {
            position: center,
            button: PointerEventButton::Left,
        });
        self.window.dispatch_event(WindowEvent::PointerReleased {
            position: center,
            button: PointerEventButton::Left,
        });
    }
}

impl Drop for CockpitHarness {
    fn drop(&mut self) {
        let theme = self.ui.global::<Theme>();
        theme.set_platform(self.platform);
        theme.set_family(self.family);
        theme.set_dark(self.dark);
    }
}

struct ParsedArc {
    cx: f64,
    cy: f64,
    r: f64,
    large: u8,
    end_x: f64,
    end_y: f64,
    arcs: usize,
}

fn parse_arc(path: &str) -> ParsedArc {
    let tokens: Vec<&str> = path.split_whitespace().collect();
    assert!(
        tokens.len() >= 11 && tokens[0] == "M" && tokens[3] == "A",
        "expected SVG `M x y A rx ry rot large sweep ex ey ...`, got `{path}`"
    );
    let num = |i: usize| -> f64 {
        let v: f64 = tokens[i]
            .parse()
            .unwrap_or_else(|_| panic!("bad coord `{}` in `{path}`", tokens[i]));
        assert!(v.is_finite(), "non-finite coord in `{path}`");
        v
    };
    let (mx, my, rx, ry) = (num(1), num(2), num(4), num(5));
    assert!((rx - ry).abs() < 1e-3, "arc must be circular: `{path}`");
    assert!(rx > 0.0 && rx < 50.0, "radius {rx} out of 100x100 viewbox");
    assert_eq!(tokens[8], "1", "ring arc must sweep clockwise: `{path}`");
    ParsedArc {
        cx: mx,
        cy: my + rx,
        r: rx,
        large: tokens[7].parse().expect("large-arc flag"),
        end_x: num(9),
        end_y: num(10),
        arcs: tokens.iter().filter(|&&t| t == "A").count(),
    }
}

fn sample_buckets(counts: [usize; 5]) -> Vec<FanOutBucket> {
    let defs = [
        ("0-3", 0usize, Some(3usize), false),
        ("4-7", 4, Some(7), false),
        ("8-11", 8, Some(11), false),
        ("12-15", 12, Some(15), true),
        ("16+", 16, None, true),
    ];
    defs.into_iter()
        .zip(counts)
        .map(
            |((label, min, max, exceeds_threshold), count)| FanOutBucket {
                label: label.into(),
                min,
                max,
                count,
                exceeds_threshold,
            },
        )
        .collect()
}

fn sample_finding(
    rule: &str,
    node: &str,
    message: &str,
    metric_value: Option<usize>,
    metric_threshold: Option<usize>,
) -> TestabilityFinding {
    TestabilityFinding {
        id: format!("{rule}:{node}"),
        rule: rule.into(),
        node: node.into(),
        severity: Severity::Warning,
        sub_attribute: QualitySubAttribute::Testability,
        message: message.into(),
        fingerprint: format!("fp-{node}"),
        metric_value,
        metric_threshold,
    }
}

fn sample_report(
    counts: [usize; 5],
    modules_with_tests: usize,
    untested_high_fan_in: usize,
    findings: Vec<TestabilityFinding>,
) -> TestabilityReport {
    let production_modules = counts.iter().sum();
    let high_concrete_fan_out = counts[3] + counts[4];
    TestabilityReport {
        production_modules,
        modules_with_tests,
        untested_high_fan_in,
        high_concrete_fan_out,
        fan_out_buckets: sample_buckets(counts),
        limitation: TESTABILITY_LIMITATION.into(),
        findings,
    }
}

fn sample_source(nodes_a: &[String], nodes_b: &[String]) -> Source {
    let mut nodes = vec![
        NodeInfo {
            name: "a/".into(),
            parent: None,
            module: true,
        },
        NodeInfo {
            name: "b/".into(),
            parent: None,
            module: true,
        },
    ];
    let mut files = Vec::new();
    for name in nodes_a {
        let idx = nodes.len();
        nodes.push(NodeInfo {
            name: name.clone(),
            parent: Some(0),
            module: false,
        });
        files.push((idx, format!("crates/demo/src/{name}")));
    }
    for name in nodes_b {
        let idx = nodes.len();
        nodes.push(NodeInfo {
            name: name.clone(),
            parent: Some(1),
            module: false,
        });
        files.push((idx, format!("crates/demo/src/{name}")));
    }
    Source {
        nodes,
        edges: Vec::new(),
        files,
    }
}

fn extract_tr_keys(slint: &str) -> Vec<String> {
    let mut out = Vec::new();
    for rest in slint.split("@tr(\"").skip(1) {
        let mut s = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => s.extend(chars.next()),
                c => s.push(c),
            }
        }
        if !s.is_empty() && !chars.as_str().trim_start().starts_with("=>") {
            out.push(s);
        }
    }
    out
}

fn extract_view_combobox_labels(slint: &str) -> Vec<String> {
    let start = slint
        .find("@tr(\"Class heatmap\")")
        .expect("View ComboBox model start");
    let tail = &slint[start..];
    let end = tail.find("];").expect("View ComboBox model end");
    extract_tr_keys(&tail[..end])
}

fn load_unique_de_po() -> (HashMap<String, String>, Vec<String>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui/lang/de");
    let mut parts: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("lang/de")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "po"))
        .collect();
    parts.sort();
    let unquote = |s: &str| {
        s.strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or_default()
            .replace("\\\"", "\"")
    };
    let (mut map, mut seen, mut dups) = (HashMap::new(), HashMap::new(), Vec::new());
    for part in parts {
        let text = std::fs::read_to_string(&part).expect("read po");
        let (mut ctx, mut id) = (String::new(), None::<String>);
        for line in text.lines() {
            if let Some(c) = line.strip_prefix("msgctxt ") {
                ctx = c.to_string();
            } else if let Some(rest) = line.strip_prefix("msgid ") {
                let key = format!("{ctx}\u{4}{rest}");
                if let Some(prev) = seen.insert(key, part.display().to_string()) {
                    dups.push(format!("{rest} in {prev} and {}", part.display()));
                }
                id = ctx.is_empty().then(|| unquote(rest));
                ctx.clear();
            } else if let Some(rest) = line
                .strip_prefix("msgstr ")
                .or_else(|| line.strip_prefix("msgstr[0] "))
                && let Some(k) = id.take()
            {
                map.insert(k, unquote(rest));
            }
        }
    }
    (map, dups)
}

fn literal_fonts(text: &str) -> Vec<String> {
    let literal_val = |rest: &str| {
        let value = rest.split(';').next().unwrap_or(rest);
        !value.contains('*')
            && value
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-')
                .any(|w| {
                    w.strip_suffix("px")
                        .is_some_and(|n| n.parse::<f32>().is_ok())
                        || w.parse::<u32>().is_ok_and(|n| n >= 100)
                })
    };
    text.lines()
        .filter(|line| {
            line.split("font-size:")
                .skip(1)
                .chain(line.split("font-weight:").skip(1))
                .any(literal_val)
        })
        .map(|line| line.trim().to_string())
        .collect()
}

// SPEC: R6
#[test]
fn histogram_buckets_project_five_buckets_threshold_marker_counts_and_empty_state() {
    let report = sample_report([12, 6, 3, 2, 1], 18, 2, Vec::new());
    let buckets: Vec<HistogramBucket> = testability_cockpit::histogram_buckets(&report);
    assert_eq!(buckets.len(), 5);
    let summary: Vec<(&str, usize, Option<usize>, usize, bool)> = buckets
        .iter()
        .map(|b| (b.label.as_str(), b.min, b.max, b.count, b.exceeds_threshold))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("0-3", 0, Some(3), 12, false),
            ("4-7", 4, Some(7), 6, false),
            ("8-11", 8, Some(11), 3, false),
            ("12-15", 12, Some(15), 2, true),
            ("16+", 16, None, 1, true),
        ]
    );
    assert!((buckets[0].bar_fill - 1.0).abs() < 1e-4);
    assert!((buckets[1].bar_fill - 0.5).abs() < 1e-4);
    assert!((buckets[2].bar_fill - 0.25).abs() < 1e-4);
    assert!((buckets[3].bar_fill - (2.0 / 12.0)).abs() < 1e-4);
    assert!((buckets[4].bar_fill - (1.0 / 12.0)).abs() < 1e-4);

    let empty_zero = sample_report([0, 0, 0, 0, 0], 0, 0, Vec::new());
    let mut legacy_empty = empty_zero.clone();
    legacy_empty.fan_out_buckets.clear();
    for candidate in [&empty_zero, &legacy_empty] {
        let out = testability_cockpit::histogram_buckets(candidate);
        assert_eq!(out.len(), 5);
        assert_eq!(
            out.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(),
            vec!["0-3", "4-7", "8-11", "12-15", "16+"]
        );
        assert!(out.iter().all(|b| b.count == 0 && b.bar_fill == 0.0));
        assert_eq!(
            out.iter().map(|b| b.exceeds_threshold).collect::<Vec<_>>(),
            vec![false, false, false, true, true]
        );
    }
}

// SPEC: R6
#[test]
fn association_ring_geometry_covers_zero_partial_full_clamped_and_forbids_percent_or_score() {
    let check_honest = |ring: &AssociationRing| {
        let lower = ring.label.to_ascii_lowercase();
        assert!(
            !ring.label.contains('%') && !lower.contains("score") && !lower.contains("pass"),
            "ADR 0003 forbids % / score / pass in association ring label: {:?}",
            ring.label
        );
    };

    let zero_zero =
        testability_cockpit::association_ring(&sample_report([0, 0, 0, 0, 0], 0, 0, Vec::new()));
    assert_eq!(
        (zero_zero.tested, zero_zero.total, zero_zero.label.as_str()),
        (0, 0, "0 / 0")
    );
    assert!(zero_zero.path.is_empty(), "0/0 must leave ring arc empty");
    check_honest(&zero_zero);

    let zero_of_ten =
        testability_cockpit::association_ring(&sample_report([10, 0, 0, 0, 0], 0, 0, Vec::new()));
    assert_eq!(zero_of_ten.label, "0 / 10");
    assert!(zero_of_ten.path.is_empty());
    check_honest(&zero_of_ten);

    for (tested, total, expected_large, expected_label) in [
        (3usize, 10usize, 0u8, "3 / 10"),
        (689, 1021, 1, "689 / 1021"),
    ] {
        let ring = testability_cockpit::association_ring(&sample_report(
            [total, 0, 0, 0, 0],
            tested,
            0,
            Vec::new(),
        ));
        assert_eq!(
            (ring.tested, ring.total, ring.label.as_str()),
            (tested, total, expected_label)
        );
        check_honest(&ring);
        let arc = parse_arc(&ring.path);
        assert_eq!((arc.arcs, arc.large), (1, expected_large));
        assert!((arc.cx - 50.0).abs() < 0.5 && (arc.cy - 50.0).abs() < 0.5);
        let angle = (tested as f64 / total as f64) * std::f64::consts::TAU;
        assert!((arc.end_x - (arc.cx + arc.r * angle.sin())).abs() < 0.25);
        assert!((arc.end_y - (arc.cy - arc.r * angle.cos())).abs() < 0.25);
    }

    for (tested, total) in [(10usize, 10usize), (15, 10)] {
        let full = testability_cockpit::association_ring(&sample_report(
            [total, 0, 0, 0, 0],
            tested,
            0,
            Vec::new(),
        ));
        check_honest(&full);
        assert_eq!(parse_arc(&full.path).arcs, 2, "full/clamped two-arc circle");
    }
}

// SPEC: R6
#[test]
fn triage_rows_use_finding_metrics_without_desktop_recomputation_and_sanitize_untrusted_text() {
    let nodes = BTreeSet::from(["b/coupled.rs".to_string(), "a/untested.rs".to_string()]);
    let fo = sample_finding(
        RULE_HIGH_CONCRETE_FAN_OUT,
        "b/coupled.rs",
        "Production module 'b/coupled.rs' has 15 concrete outgoing dependencies (>= 12).",
        Some(15),
        Some(HIGH_CONCRETE_FAN_OUT_THRESHOLD),
    );
    let fi = sample_finding(
        RULE_UNTESTED_MODULE,
        "a/untested.rs",
        "Production module 'a/untested.rs' has fan-in 6 (>= 4) with no associated test file.",
        Some(6),
        Some(HIGH_FAN_IN_THRESHOLD),
    );
    let cycle_low = sample_finding(
        RULE_UNTESTED_MODULE,
        "c/cycle.rs",
        "Production module 'c/cycle.rs' participates in a dependency cycle with no associated test file.",
        Some(1),
        Some(HIGH_FAN_IN_THRESHOLD),
    );
    let legacy_no_metrics = sample_finding(
        RULE_HIGH_CONCRETE_FAN_OUT,
        "b/coupled.rs",
        "Production module 'b/coupled.rs' has 15 concrete outgoing dependencies (>= 12).",
        None,
        None,
    );
    let zero_thr = sample_finding(
        RULE_UNTESTED_MODULE,
        "a/untested.rs",
        "fan-in 5",
        Some(5),
        Some(0),
    );

    let r_fo: TriageRow = testability_cockpit::triage_row(&Texts::default(), &nodes, &fo);
    assert_eq!(r_fo.ratio_label, "fan-out 15 / 12");
    assert!(r_fo.ratio_fill > 0.0 && r_fo.ratio_fill <= 1.0);
    assert!(r_fo.ratio_exceeds && r_fo.can_locate && r_fo.raw_node == "b/coupled.rs");
    assert_eq!(
        (r_fo.severity.as_str(), r_fo.severity_variant.as_str()),
        ("warning", "warning")
    );

    let r_fi = testability_cockpit::triage_row(&Texts::default(), &nodes, &fi);
    assert_eq!(r_fi.ratio_label, "fan-in 6 / 4");
    assert!(r_fi.ratio_fill > 0.0 && r_fi.ratio_fill <= 1.0 && r_fi.ratio_exceeds);

    let r_cyc = testability_cockpit::triage_row(&Texts::default(), &nodes, &cycle_low);
    assert_eq!(r_cyc.ratio_label, "fan-in 1 / 4");
    assert!((r_cyc.ratio_fill - 0.25).abs() < 1e-3 && !r_cyc.ratio_exceeds && !r_cyc.can_locate);

    // ADR 0002: desktop must never scrape or recompute missing metrics from finding.message.
    let r_legacy = testability_cockpit::triage_row(&Texts::default(), &nodes, &legacy_no_metrics);
    assert!(r_legacy.ratio_label.is_empty() && r_legacy.ratio_fill < 0.0);
    let r_zero = testability_cockpit::triage_row(&Texts::default(), &nodes, &zero_thr);
    assert!(r_zero.ratio_fill < 0.0 && r_zero.ratio_fill.is_finite());

    let r_de = testability_cockpit::triage_row(&Texts::german(), &nodes, &fo);
    assert_eq!(r_de.severity, "Warnung");

    let raw_node = "a/bad\nline\r\x1b[31m\u{0085}\u{2028}\u{2029}\u{202e}rs";
    let hostile = sample_finding(
        "rule\n\r\u{202e}x",
        raw_node,
        "msg\n\r\x1b[31m\u{0085}\u{2028}\u{2029}\u{202e}y",
        Some(14),
        Some(12),
    );
    let hostile_nodes = BTreeSet::from([raw_node.to_string()]);
    let r_hostile = testability_cockpit::triage_row(&Texts::default(), &hostile_nodes, &hostile);
    for ch in [
        '\n', '\r', '\x1b', '\u{0085}', '\u{2028}', '\u{2029}', '\u{202e}',
    ] {
        assert!(!r_hostile.node.contains(ch));
        assert!(!r_hostile.rule.contains(ch));
        assert!(!r_hostile.message.contains(ch));
    }
    assert_eq!(r_hostile.raw_node, raw_node);
    assert!(r_hostile.can_locate);
}

// SPEC: R6
#[test]
fn cockpit_model_preserves_scope_search_and_twenty_per_page_pagination() {
    let nodes_a: Vec<String> = (0..13).map(|i| format!("a/untested_{i:02}.rs")).collect();
    let nodes_b: Vec<String> = (0..12).map(|i| format!("b/coupled_{i:02}.rs")).collect();
    let all_nodes: BTreeSet<String> = nodes_a.iter().chain(&nodes_b).cloned().collect();
    let mut findings = Vec::new();
    for (i, n) in nodes_a.iter().enumerate() {
        findings.push(sample_finding(
            RULE_UNTESTED_MODULE,
            n,
            &format!("Production module '{n}' has fan-in {} (>= 4).", 4 + i),
            Some(4 + i),
            Some(4),
        ));
    }
    for (i, n) in nodes_b.iter().enumerate() {
        findings.push(sample_finding(
            RULE_HIGH_CONCRETE_FAN_OUT,
            n,
            &format!(
                "Production module '{n}' has {} concrete deps (>= 12).",
                12 + i
            ),
            Some(12 + i),
            Some(12),
        ));
    }
    let report = sample_report([20, 10, 8, 7, 5], 32, 13, findings);
    let source = sample_source(&nodes_a, &nodes_b);

    let page1: TestabilityCockpitData = testability_cockpit::build_model(
        &Texts::default(),
        &all_nodes,
        &report,
        &Scope::default(),
        "",
        PAGE,
    );
    assert!(page1.shown);
    assert_eq!(
        (page1.production_modules, page1.modules_with_tests),
        (50, 32)
    );
    assert_eq!(
        (page1.untested_high_fan_in, page1.high_concrete_fan_out),
        (13, 12)
    );
    assert_eq!(page1.association_label, "32 / 50");
    assert_eq!(page1.buckets.row_count(), 5);
    assert_eq!((page1.total_findings, page1.rows.row_count()), (25, PAGE));

    let page2 = testability_cockpit::build_model(
        &Texts::default(),
        &all_nodes,
        &report,
        &Scope::default(),
        "",
        2 * PAGE,
    );
    assert_eq!((page2.total_findings, page2.rows.row_count()), (25, 25));

    let scope_a = rows::scope(&source, "a/");
    let scoped = testability_cockpit::build_model(
        &Texts::default(),
        &all_nodes,
        &report,
        &scope_a,
        "",
        PAGE,
    );
    assert_eq!(
        scoped.total_findings as usize,
        testability::rows(&report, &scope_a, "").len()
    );
    assert_eq!((scoped.total_findings, scoped.rows.row_count()), (13, 13));
    assert_eq!(scoped.production_modules, 50, "summary stays project-wide");
    let scoped_rows: Vec<TestabilityRowItem> = scoped.rows.iter().collect();
    assert!(scoped_rows.iter().all(|r| r.node.starts_with("a/")));

    let queried = testability_cockpit::build_model(
        &Texts::default(),
        &all_nodes,
        &report,
        &Scope::default(),
        "CONCRETE",
        PAGE,
    );
    assert_eq!(
        queried.total_findings as usize,
        testability::rows(&report, &Scope::default(), "CONCRETE").len()
    );
    assert_eq!((queried.total_findings, queried.rows.row_count()), (12, 12));

    let empty_report = sample_report([0, 0, 0, 0, 0], 0, 0, Vec::new());
    let empty_model = testability_cockpit::build_model(
        &Texts::default(),
        &BTreeSet::new(),
        &empty_report,
        &Scope::default(),
        "",
        PAGE,
    );
    assert!(!empty_model.shown);
    assert_eq!(empty_model.association_label, "0 / 0");
    assert!(empty_model.ring_path.is_empty());
    let empty_buckets: Vec<TestabilityBucketItem> = empty_model.buckets.iter().collect();
    assert_eq!(empty_buckets.len(), 5);
    assert!(empty_buckets.iter().all(|b| b.count == 0));
}

// SPEC: R6
#[test]
fn slint_sources_preserve_twelve_sections_theme_tokens_and_unique_de_translations() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let quality_view =
        std::fs::read_to_string(root.join("../svelo-desktop-ui/ui/quality_view.slint"))
            .expect("quality_view.slint");
    let cockpit =
        std::fs::read_to_string(root.join("../svelo-desktop-ui/ui/testability_cockpit.slint"))
            .expect("testability_cockpit.slint");
    let quality_po = std::fs::read_to_string(root.join("../svelo-desktop-ui/lang/de/quality.po"))
        .expect("quality.po");

    let labels = extract_view_combobox_labels(&quality_view);
    assert_eq!(
        labels.len(),
        12,
        "all 12 Quality sections must remain: {labels:?}"
    );
    assert_eq!(labels[10], "Imported quality findings");
    assert_eq!(labels[11], "Testability");
    assert_eq!(Section::ALL.len(), 12);
    assert_eq!(Section::Testability.index(), 11);
    assert!(quality_view.contains("TestabilityCockpit"));
    assert!(quality_view.contains("testability: TestabilityCockpitData"));

    let compact: String = cockpit.chars().filter(|c| !c.is_whitespace()).collect();
    for required in [
        "exportstructTestabilityBucketItem",
        "exportstructTestabilityRowItem",
        "exportstructTestabilityCockpitData",
        "exportcomponentTestabilityCockpit",
        "Path{",
        "Theme.mono-family",
        "Locate in graph",
    ] {
        let needle: String = required.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            compact.contains(&needle),
            "missing `{required}` in testability_cockpit.slint"
        );
    }
    assert!(
        cockpit.contains(">= 12") || cockpit.contains("≥ 12"),
        "histogram must show >= 12 threshold cue"
    );
    assert!(
        literal_fonts(&cockpit).is_empty(),
        "testability_cockpit.slint must not use literal font-size/weight: {:?}",
        literal_fonts(&cockpit)
    );

    let cockpit_keys = extract_tr_keys(&cockpit);
    assert!(!cockpit_keys.is_empty(), "cockpit UI strings must use @tr");
    for k in &cockpit_keys {
        let lower = k.to_ascii_lowercase();
        assert!(
            !k.contains('%')
                && !lower.contains("score")
                && lower != "pass"
                && !lower.contains("goal met"),
            "ADR 0003 forbids % / score / pass in testability_cockpit.slint: {k:?}"
        );
    }

    let (po, dups) = load_unique_de_po();
    assert!(
        dups.is_empty(),
        "duplicate DE msgids across lang/de/*.po: {dups:?}"
    );
    let missing: Vec<&String> = cockpit_keys
        .iter()
        .filter(|k| po.get(k.as_str()).is_none_or(String::is_empty))
        .collect();
    assert!(
        missing.is_empty(),
        "missing DE translations for testability_cockpit.slint: {missing:?}"
    );
    assert!(
        quality_po.contains("msgid \"Testability\"")
            && texts_check::po_de().contains_key(TESTABILITY_LIMITATION),
        "quality.po must cover Testability and ADR-0003 limitation"
    );
}

// SPEC: R6
#[test]
fn rendered_cockpit_supports_detail_box_locate_responsive_widths_and_no_sibling_stretch() {
    let f1 = sample_finding(
        RULE_HIGH_CONCRETE_FAN_OUT,
        "crates/app/src/coupled.rs",
        "Production module 'crates/app/src/coupled.rs' has 15 concrete outgoing dependencies (>= 12), making isolated testing harder.",
        Some(15),
        Some(12),
    );
    let f2 = sample_finding(
        RULE_UNTESTED_MODULE,
        "crates/core/src/untested.rs",
        "Production module 'crates/core/src/untested.rs' has fan-in 6 (>= 4) with no associated test file.",
        Some(6),
        Some(4),
    );
    let mut report = sample_report(
        [410, 320, 196, 61, 34],
        689,
        55,
        vec![f1.clone(), f2.clone()],
    );
    report.limitation = format!(
        "{TESTABILITY_LIMITATION} {}",
        "Static test heuristics only match file naming and Rust test hints without executing tests or reading coverage counters. ".repeat(6)
    );
    let nodes = BTreeSet::from([f1.node.clone(), f2.node.clone()]);
    let cockpit = testability_cockpit::build_model(
        &Texts::default(),
        &nodes,
        &report,
        &Scope::default(),
        "",
        PAGE,
    );

    let (wide_w, wide_h) = (1480usize, 1800usize);
    let h = CockpitHarness::mount(wide_w, wide_h, CockpitHarness::quality_model(cockpit, ""));
    let located: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let spy = located.clone();
    h.ui.global::<QualityData>()
        .on_locate(move |n| spy.borrow_mut().push(n.to_string()));
    let buf = h.frame(wide_w, wide_h);

    for expected in [
        "0-3",
        "4-7",
        "8-11",
        "12-15",
        "16+",
        "410",
        "320",
        "196",
        "61",
        "34",
        "689 / 1021",
        "55",
        "crates/app/src/coupled.rs",
        "fan-out 15 / 12",
        "crates/core/src/untested.rs",
        "fan-in 6 / 4",
    ] {
        assert!(
            h.visible(expected).is_some(),
            "missing visible cockpit text {expected:?}"
        );
    }
    let hist = h.visible("0-3").expect("histogram bucket 0-3");
    let ring = h.visible("689 / 1021").expect("association ring label");
    assert!(
        ring.absolute_position().x > hist.absolute_position().x + 200.0
            && (ring.absolute_position().y - hist.absolute_position().y).abs() < 200.0,
        "1480px must render histogram + ring side-by-side in 2 columns: hist={:?} ring={:?}",
        hist.absolute_position(),
        ring.absolute_position()
    );

    // Every visible text inside the cockpit body obeys ADR 0003 (no % / Score / Pass) and stays in bounds.
    let hist_head = h
        .visible("Concrete fan-out distribution")
        .expect("histogram card heading");
    let body_top = hist_head.absolute_position().y - 8.0;
    let texts = h.visible_texts_below(body_top);
    assert!(
        texts
            .iter()
            .any(|(t, _)| t.contains(">= 12") || t.contains("≥ 12")),
        "rendered histogram must include >= 12 threshold marker"
    );
    for (txt, elem) in &texts {
        let lower = txt.to_ascii_lowercase();
        assert!(
            !txt.contains('%') && !lower.contains("score") && lower != "pass",
            "ADR 0003 forbids % / score / pass in rendered testability cockpit: {txt:?}"
        );
        let right = elem.absolute_position().x + elem.size().width;
        assert!(
            right <= wide_w as f32 - 16.0,
            "1480px overflow on {txt:?}: right={right}"
        );
    }

    // Sibling card stretch check: tall wrapped limitation on right card must not stretch left histogram card panel fill.
    let lim_elem = texts
        .iter()
        .find(|(t, _)| t.contains(TESTABILITY_LIMITATION))
        .expect("visible limitation note")
        .1
        .clone();
    let hist_bottom = (hist.absolute_position().y + hist.size().height) as usize;
    let lim_bottom = (lim_elem.absolute_position().y + lim_elem.size().height) as usize;
    assert!(
        lim_bottom > hist_bottom + 90,
        "right card limitation must exceed histogram bottom ({lim_bottom} vs {hist_bottom})"
    );
    let bg = h.ui.global::<Theme>().get_bg();
    let probe_x = (hist.absolute_position().x + 20.0) as usize;
    let probe_y = lim_bottom.saturating_sub(8);
    let px = buf[probe_y * wide_w + probe_x];
    assert_eq!(
        (px.red, px.green, px.blue),
        (bg.red(), bg.green(), bg.blue()),
        "left histogram card stretched beside tall right card at ({probe_x}, {probe_y})"
    );

    // Clickable detail box + Locate in graph.
    assert!(
        h.visible(&f1.message).is_none(),
        "detail message starts collapsed"
    );
    h.click("crates/app/src/coupled.rs", wide_h);
    h.frame(wide_w, wide_h);
    assert!(
        h.visible(&f1.message).is_some(),
        "clicking triage row opens detail box"
    );
    h.click("Locate in graph", wide_h);
    h.frame(wide_w, wide_h);
    assert_eq!(located.borrow().as_slice(), ["crates/app/src/coupled.rs"]);

    // 960px and 500px responsive overflow & narrow 1-column stack.
    for (w, h_px, expect_stack) in [(960usize, 1800usize, false), (500usize, 2200usize, true)] {
        h.resize(w, h_px);
        h.frame(w, h_px);
        let b0 = h.visible("0-3").expect("0-3 after resize");
        let rl = h.visible("689 / 1021").expect("ring after resize");
        let top = b0.absolute_position().y.min(rl.absolute_position().y) - 60.0;
        for (txt, elem) in h.visible_texts_below(top) {
            let right = elem.absolute_position().x + elem.size().width;
            assert!(
                right <= w as f32 - 8.0,
                "{w}px overflow on {txt:?}: right={right}"
            );
        }
        if expect_stack {
            assert!(
                (rl.absolute_position().x - b0.absolute_position().x).abs() < 120.0
                    && rl.absolute_position().y > b0.absolute_position().y + 40.0,
                "500px must stack histogram above ring: hist={:?} ring={:?}",
                b0.absolute_position(),
                rl.absolute_position()
            );
        }
    }
}

// SPEC: R6
#[test]
fn rendered_cockpit_renders_distinctly_in_cockpit_dark_and_light_and_handles_zero_ring() {
    let finding = sample_finding(
        RULE_HIGH_CONCRETE_FAN_OUT,
        "src/app/coupled.rs",
        "14 concrete deps (>= 12)",
        Some(14),
        Some(12),
    );
    let report = sample_report([8, 4, 2, 1, 0], 10, 0, vec![finding]);
    let nodes = BTreeSet::from(["src/app/coupled.rs".to_string()]);
    let cockpit = testability_cockpit::build_model(
        &Texts::default(),
        &nodes,
        &report,
        &Scope::default(),
        "",
        PAGE,
    );
    let (w, h_px) = (1280usize, 1000usize);
    let harness = CockpitHarness::mount(w, h_px, CockpitHarness::quality_model(cockpit, ""));

    let mut bgs = BTreeSet::new();
    for (dark, name) in [(true, "cockpit-dark"), (false, "cockpit-light")] {
        let theme = harness.ui.global::<Theme>();
        theme.set_family(3);
        theme.set_dark(dark);
        let buf = harness.frame(w, h_px);
        let bg = buf[(h_px - 4) * w + (w - 4)];
        let ink: usize = (120..800)
            .map(|y| {
                buf[y * w + 80..y * w + w - 24]
                    .iter()
                    .filter(|p| (p.red, p.green, p.blue) != (bg.red, bg.green, bg.blue))
                    .count()
            })
            .sum();
        assert!(
            ink > 500,
            "{name}: testability cockpit drew too little ink ({ink})"
        );
        bgs.insert((bg.red, bg.green, bg.blue));
    }
    assert_eq!(
        bgs.len(),
        2,
        "Cockpit Dark and Light must have distinct backgrounds: {bgs:?}"
    );

    // 0 / 0 empty state + 0 / 8 empty-ring state render without panics.
    let zero_ring = sample_report([8, 0, 0, 0, 0], 0, 0, Vec::new());
    let zero_model = testability_cockpit::build_model(
        &Texts::default(),
        &BTreeSet::new(),
        &zero_ring,
        &Scope::default(),
        "",
        PAGE,
    );
    harness
        .ui
        .global::<QualityData>()
        .set_model(CockpitHarness::quality_model(zero_model, ""));
    harness.frame(w, h_px);
    assert!(
        harness.visible("0 / 8").is_some(),
        "0 / 8 ring label must render cleanly"
    );

    let empty = sample_report([0, 0, 0, 0, 0], 0, 0, Vec::new());
    let empty_model = testability_cockpit::build_model(
        &Texts::default(),
        &BTreeSet::new(),
        &empty,
        &Scope::default(),
        "",
        PAGE,
    );
    harness
        .ui
        .global::<QualityData>()
        .set_model(CockpitHarness::quality_model(
            empty_model,
            "No production modules in this scope.",
        ));
    harness.frame(w, h_px);
    assert!(
        harness
            .visible("No production modules in this scope.")
            .is_some(),
        "0-module empty state must remain visible"
    );
}

fn assert_histogram_plot_alignment(h: &CockpitHarness, w: usize) {
    let card = ElementHandle::find_by_element_type_name(&h.ui, "HistogramCard")
        .find(|e| e.size().width > 0.0)
        .unwrap_or_else(|| panic!("{w}px: missing visible HistogramCard"));
    let (cx, cw) = (card.absolute_position().x, card.size().width);
    let (pl, pr) = (cx + 12.0, cx + cw - 12.0);
    let center_x = |e: &ElementHandle| e.absolute_position().x + e.size().width / 2.0;
    let (b0, b2, b3, b4) = (
        h.visible("0-3").expect("0-3"),
        h.visible("8-11").expect("8-11"),
        h.visible("12-15").expect("12-15"),
        h.visible("16+").expect("16+"),
    );
    let ly = b0.absolute_position().y;
    let rects: Vec<_> = ElementHandle::find_by_element_type_name(&h.ui, "Rectangle")
        .filter(|e| {
            let (p, s) = (e.absolute_position(), e.size());
            p.x >= cx && p.x <= cx + cw + 40.0 && p.y >= ly - 75.0 && p.y < ly && s.height > 0.0
        })
        .collect();
    let mut bars: Vec<(f32, f32)> = rects
        .iter()
        .filter(|e| {
            (15.0..=45.0).contains(&e.size().width) && (3.0..=47.0).contains(&e.size().height)
        })
        .map(|e| {
            (
                e.absolute_position().x,
                e.absolute_position().x + e.size().width,
            )
        })
        .collect();
    bars.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(bars.len(), 5, "{w}px: expected 5 bars, got {bars:?}");
    let (lpad, rpad) = (bars[0].0 - cx, cx + cw - bars[4].1);
    assert!(
        bars[0].0 >= pl && bars[4].1 <= pr && (lpad - rpad).abs() <= 1.0,
        "{w}px: bars overflow/asymmetric in [{cx}..{}] (plot [{pl}..{pr}]): bar0={:?} bar4={:?} pads=({lpad},{rpad})",
        cx + cw,
        bars[0],
        bars[4],
    );
    let div = rects
        .iter()
        .find(|e| (e.size().width - 1.0).abs() < 0.5 && e.size().height > 50.0)
        .unwrap_or_else(|| panic!("{w}px: missing >= 12 threshold divider"));
    let (div_cx, exp_div) = (center_x(div), pl + (pr - pl) * 0.6);
    let mid_23 = (center_x(&b2) + center_x(&b3)) / 2.0;
    assert!(
        (div_cx - exp_div).abs() <= 1.0 && (div_cx - mid_23).abs() <= 1.0,
        "{w}px: >= 12 divider shifted (div_cx={div_cx}, expected={exp_div}, mid_23={mid_23})",
    );
    assert!(
        b4.absolute_position().x + b4.size().width <= pr + 0.5,
        "{w}px: 16+ label overflows plot right {pr}: {:?}",
        (b4.absolute_position().x, b4.size().width),
    );
}

// SPEC: R6
#[test]
fn histogram_bars_and_threshold_divider_align_symmetrically_within_padded_plot() {
    let report = sample_report([410, 320, 196, 61, 34], 689, 55, Vec::new());
    let cockpit = testability_cockpit::build_model(
        &Texts::default(),
        &BTreeSet::new(),
        &report,
        &Scope::default(),
        "",
        PAGE,
    );
    let h = CockpitHarness::mount(1480, 1000, CockpitHarness::quality_model(cockpit, ""));
    for w in [500usize, 700, 760, 960, 1480] {
        h.resize(w, 1000);
        h.frame(w, 1000);
        assert_histogram_plot_alignment(&h, w);
    }
}

fn assert_triage_rule_not_elided(
    h: &CockpitHarness,
    alt_model: &QualityModel,
    base_model: &QualityModel,
    platform: i32,
    w: usize,
) {
    let buf_a = h.frame(w, 1000);
    let cell = h
        .visible(RULE_HIGH_CONCRETE_FAN_OUT)
        .unwrap_or_else(|| panic!("p={platform} w={w}: missing visible rule cell"));
    let (cp, cs) = (cell.absolute_position(), cell.size());
    let (x0, y0, rw, rh) = (
        cp.x.floor() as usize,
        cp.y.floor() as usize,
        cs.width.floor() as usize,
        cs.height.floor() as usize,
    );
    h.ui.global::<QualityData>().set_model(alt_model.clone());
    let buf_b = h.frame(w, 1000);
    h.ui.global::<QualityData>().set_model(base_model.clone());
    let _ = h.frame(w, 1000);

    let differs = (0..rh).any(|dy| {
        let start = (y0 + dy) * w + x0;
        buf_a[start..start + rw]
            .iter()
            .zip(&buf_b[start..start + rw])
            .any(|(a, b)| (a.red, a.green, a.blue) != (b.red, b.green, b.blue))
    });
    assert!(
        differs,
        "p={platform} w={w}: rule `{RULE_HIGH_CONCRETE_FAN_OUT}` elided in {rw}px cell (0 differing pixels vs mutated tail)"
    );
    let min_mono_w =
        RULE_HIGH_CONCRETE_FAN_OUT.len() as f32 * if platform == 0 { 11.0 } else { 12.0 } * 0.62;
    assert!(
        cs.width >= min_mono_w,
        "p={platform} w={w}: rule cell {:.1}px < {min_mono_w:.1}px mono min for `{RULE_HIGH_CONCRETE_FAN_OUT}`",
        cs.width
    );
    if w >= 960 {
        let hdr = h.visible("Rule").expect("Rule column header");
        let (hp, hs) = (hdr.absolute_position(), hdr.size());
        assert!(
            (hp.x - cp.x).abs() <= 0.5 && (hs.width - cs.width).abs() <= 0.5,
            "p={platform} w={w}: Rule header ({:.1},{:.1}) != cell ({:.1},{:.1})",
            hp.x,
            hs.width,
            cp.x,
            cs.width
        );
        let node = h.visible("crates/app/src/coupled_module.rs").expect("node");
        let ratio = h.visible("fan-out 15 / 12").expect("ratio");
        assert!(
            node.size().width >= 200.0
                && node.absolute_position().x + node.size().width < cp.x
                && cp.x + cs.width < ratio.absolute_position().x,
            "p={platform} w={w}: crowded/overlapping triage columns"
        );
    }
    let top = h.visible("0-3").expect("0-3").absolute_position().y - 60.0;
    for (txt, elem) in h.visible_texts_below(top) {
        let right = elem.absolute_position().x + elem.size().width;
        assert!(
            right <= w as f32 - 8.0,
            "p={platform} w={w}: overflow on {txt:?}: right={right:.1}"
        );
    }
}

// SPEC: R6
#[test]
fn triage_rule_column_fits_full_rule_id_without_truncation_across_platforms_and_widths() {
    let node = "crates/app/src/coupled_module.rs";
    let f1 = sample_finding(
        RULE_HIGH_CONCRETE_FAN_OUT,
        node,
        "15 concrete deps (>= 12)",
        Some(15),
        Some(12),
    );
    let mut f1_alt = f1.clone();
    f1_alt.rule = "testability-high-concrete-fan-ouW".into();
    let f2 = sample_finding(
        RULE_UNTESTED_MODULE,
        "crates/core/src/untested.rs",
        "fan-in 6 (>= 4)",
        Some(6),
        Some(4),
    );
    let nodes = BTreeSet::from([node.to_string(), f2.node.clone()]);
    let mk = |first: TestabilityFinding| {
        let r = sample_report([40, 20, 10, 5, 2], 50, 4, vec![first, f2.clone()]);
        let c = testability_cockpit::build_model(
            &Texts::default(),
            &nodes,
            &r,
            &Scope::default(),
            "",
            PAGE,
        );
        CockpitHarness::quality_model(c, "")
    };
    let (base_model, alt_model) = (mk(f1), mk(f1_alt));
    let h = CockpitHarness::mount(1480, 1000, base_model.clone());
    crate::platform::apply(&h.ui);
    for platform in [0, 1, 2] {
        h.ui.global::<Theme>().set_platform(platform);
        for w in [1480usize, 960, 800] {
            h.resize(w, 1000);
            assert_triage_rule_not_elided(&h, &alt_model, &base_model, platform, w);
        }
    }
}
