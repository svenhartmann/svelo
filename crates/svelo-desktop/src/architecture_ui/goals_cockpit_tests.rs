//! Acceptance tests for Ticket 06 (`SPEC: R5`): Quality Goals Cockpit
//! Scorecards (ADR 0003 honest Evidence-Coverage Rings, explicit lower-is-better
//! zero-defect allowlist folding, honest bounded indicator bars, Telemetry
//! Signal LEDs `●`/`○`, responsive 2-col/1-col Slint rendering, interactive
//! zero-defect pill toggle, 4-theme matrix, and unique German translations).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, ModelRc, PhysicalSize, VecModel};
use svelo_engine::core::{
    ArchitectureGoal, Config, EvidenceSource, Finding, FindingKind, GoalAssessment,
    GoalEvidenceSource, GoalKpi, GoalStatus, GoalThresholdBreach, GoalThresholds, QualityAttribute,
    QualitySubAttribute, Ref, Report, Severity, Status, Summary,
};

use super::goals;
use super::goals_cockpit::{
    self, CockpitKpi, EvidenceRing, KpiPartition, RingTone, ZERO_DEFECT_ALLOWLIST,
};
use crate::ui::{
    AppWindow, ArcGoal, ArcGoalKpi, ArcGoalMetric, ArcGoals, ArchitectureData, ArchitectureModel,
    PaneItem, Theme,
};

const EXPECTED_ALLOWLIST: [&str; 14] = [
    "propagation_cost_max",
    "tangledness",
    "sdp_violations",
    "bus_factor_1_hotspots",
    "bus_factor_risk",
    "chronic_hotspot",
    "unstable_module",
    "high_concrete_fan_out",
    "untested_high_fan_in",
    "leaks",
    "debt_markers",
    "cycle_groups",
    "layer_violations",
    "hub_like_dependencies",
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

struct GoalsHarness {
    window: Rc<MinimalSoftwareWindow>,
    ui: AppWindow,
    platform: i32,
    family: i32,
    dark: bool,
}

impl GoalsHarness {
    fn mount(w: usize, h: usize, goals: ArcGoals) -> Self {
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
            view: "architecture".into(),
            ..Default::default()
        }])));
        ui.global::<ArchitectureData>()
            .set_model(ArchitectureModel {
                state: 1,
                goals_view: true,
                goals,
                ..Default::default()
            });
        ui.show().expect("shown");
        Self {
            window,
            ui,
            platform,
            family,
            dark,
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

impl Drop for GoalsHarness {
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

fn sources_with(present: usize, total: usize) -> Vec<GoalEvidenceSource> {
    let pool = [
        EvidenceSource::StaticAnalysis,
        EvidenceSource::TestabilitySignals,
        EvidenceSource::HotspotProfiles,
        EvidenceSource::Coverage,
        EvidenceSource::RuntimeProfile,
    ];
    (0..total)
        .map(|i| GoalEvidenceSource {
            source: pool[i % pool.len()],
            present: i < present,
        })
        .collect()
}

fn kpi(name: &str, value: f64) -> GoalKpi {
    GoalKpi {
        name: name.into(),
        value,
    }
}

fn sample_goal_assessment(
    goal: &str,
    status: GoalStatus,
    kpis: Vec<GoalKpi>,
    sources: Vec<GoalEvidenceSource>,
) -> GoalAssessment {
    GoalAssessment {
        goal: goal.into(),
        priority: String::new(),
        attribute: None,
        sub_attribute: None,
        scope: Vec::new(),
        status,
        findings: Vec::new(),
        finding_count_by_severity: BTreeMap::new(),
        kpis,
        evidence_sources: sources,
        threshold_breaches: Vec::new(),
        gaps: Vec::new(),
    }
}

fn cockpit_fixture() -> (Config, Vec<GoalAssessment>, Report) {
    let mut cfg = Config::default();
    cfg.architecture.goals = vec![
        ArchitectureGoal {
            name: "Modular core".into(),
            priority: "P1".into(),
            attribute: Some(QualityAttribute::Maintainability),
            sub_attribute: Some(QualitySubAttribute::Modularity),
            scope: vec!["crates/svelo-core/**".into()],
            scenario: "Keep domain modules decoupled".into(),
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Low latency".into(),
            priority: "P0".into(),
            attribute: Some(QualityAttribute::PerformanceEfficiency),
            sub_attribute: Some(QualitySubAttribute::TimeBehaviour),
            enforce: true,
            thresholds: GoalThresholds {
                max_p95_latency_ms: Some(250.0),
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    let mut g1 = sample_goal_assessment(
        "Modular core",
        GoalStatus::NoFindings,
        vec![
            kpi("propagation_cost_max", 0.25),
            kpi("testability_signals.production_modules", 42.0),
            kpi("testability_signals.modules_with_tests", 0.0),
            kpi("review.tangledness", 0.0),
            kpi("sdp_violations", 0.0),
            kpi("cycle_groups", 0.0),
        ],
        sources_with(4, 5),
    );
    g1.gaps
        .push("No runtime trace imported (.svelo/runtime.json)".into());
    let mut g2 = sample_goal_assessment(
        "Low latency",
        GoalStatus::Findings,
        vec![kpi("runtime_profile.p95_latency_ms", 420.5)],
        sources_with(2, 5),
    );
    g2.findings.push("layer-1".into());
    g2.threshold_breaches.push(GoalThresholdBreach {
        metric: "p95_latency_ms".into(),
        actual: 420.5,
        limit: 250.0,
        message: "p95 latency above threshold".into(),
    });
    let finding = Finding {
        kind: FindingKind::LayerViolation,
        id: "layer-1".into(),
        severity: Severity::Error,
        message: Some("Domain imports infrastructure".into()),
        evidence: vec![Ref {
            file: "src/domain/order.rs".into(),
            line: 42,
            raw: "use crate::infra::db;".into(),
        }],
        nodes: vec!["src/domain/order.rs".into()],
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    };
    let report = Report {
        schema_version: 1,
        summary: Summary {
            nodes: 10,
            edges: 12,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 1,
            status: Status::Fail,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: BTreeMap::new(),
        findings: vec![finding],
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: None,
    };
    (cfg, vec![g1, g2], report)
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

fn find_kpi<'a>(rows: &'a [CockpitKpi], name: &str) -> &'a CockpitKpi {
    rows.iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("missing KPI {name}"))
}

// SPEC: R5
#[test]
fn evidence_ring_geometry_covers_empty_zero_partial_and_full_ratios() {
    let empty: EvidenceRing = goals_cockpit::evidence_ring(&[], GoalStatus::NoEvidence);
    assert_eq!(
        (empty.present, empty.total, empty.label.as_str()),
        (0, 0, "0/0")
    );
    assert!(empty.path.is_empty(), "0/0 must produce an empty ring arc");
    assert_eq!(empty.tone, RingTone::Unassessed);

    let zero = goals_cockpit::evidence_ring(&sources_with(0, 5), GoalStatus::NoFindings);
    assert_eq!(
        (zero.present, zero.total, zero.label.as_str()),
        (0, 5, "0/5")
    );
    assert!(zero.path.is_empty(), "0/5 must produce an empty ring arc");
    assert_eq!(zero.tone, RingTone::NoFindings);

    for (present, total, expected_large, expected_label) in [(2, 5, 0u8, "2/5"), (4, 5, 1u8, "4/5")]
    {
        let ring =
            goals_cockpit::evidence_ring(&sources_with(present, total), GoalStatus::NoFindings);
        assert_eq!(
            (ring.present, ring.total, ring.label.as_str()),
            (present, total, expected_label)
        );
        let arc = parse_arc(&ring.path);
        assert_eq!((arc.arcs, arc.large), (1, expected_large));
        assert!((arc.cx - 50.0).abs() < 0.5 && (arc.cy - 50.0).abs() < 0.5);
        let angle = (present as f64 / total as f64) * std::f64::consts::TAU;
        assert!((arc.end_x - (arc.cx + arc.r * angle.sin())).abs() < 0.25);
        assert!((arc.end_y - (arc.cy - arc.r * angle.cos())).abs() < 0.25);
    }

    let full = goals_cockpit::evidence_ring(&sources_with(5, 5), GoalStatus::Findings);
    assert_eq!(
        (full.present, full.total, full.label.as_str()),
        (5, 5, "5/5")
    );
    let full_arc = parse_arc(&full.path);
    assert_eq!(full_arc.arcs, 2, "5/5 must draw a full two-arc circle");
    assert!((full_arc.cx - 50.0).abs() < 0.5 && (full_arc.cy - 50.0).abs() < 0.5);
}

// SPEC: R5
#[test]
fn evidence_ring_tones_follow_adr0003_status_and_never_claim_pass() {
    let cases = [
        (GoalStatus::NoFindings, RingTone::NoFindings, "no_findings"),
        (GoalStatus::Findings, RingTone::Findings, "findings"),
        (GoalStatus::NoEvidence, RingTone::Unassessed, "unassessed"),
        (
            GoalStatus::NotAssessable,
            RingTone::Unassessed,
            "unassessed",
        ),
        (GoalStatus::Unclassified, RingTone::Unassessed, "unassessed"),
    ];
    for (status, expected_tone, expected_str) in cases {
        let ring = goals_cockpit::evidence_ring(&sources_with(5, 5), status);
        assert_eq!(ring.tone, expected_tone, "status {status:?}");
        assert_eq!(ring.tone.as_str(), expected_str, "status {status:?}");
        let lower = ring.tone.as_str().to_ascii_lowercase();
        assert!(
            !lower.contains("pass") && !lower.contains("goal") && !lower.contains("score"),
            "ADR 0003 forbids pass/score tone: {lower}"
        );
        assert!(
            !ring.label.contains('%'),
            "evidence coverage label must show present/total, never %: {}",
            ring.label
        );
    }
}

// SPEC: R5
#[test]
fn allowlist_folds_only_finite_zero_lower_is_better_defect_kpis() {
    let got: BTreeSet<&str> = ZERO_DEFECT_ALLOWLIST.iter().copied().collect();
    let want: BTreeSet<&str> = EXPECTED_ALLOWLIST.into_iter().collect();
    assert_eq!(got, want, "allowlist must match the exact 14 defect KPIs");

    for stem in EXPECTED_ALLOWLIST {
        let prefixed = format!("source.{stem}");
        for name in [stem, prefixed.as_str()] {
            assert!(
                goals_cockpit::is_foldable_zero_defect(name, 0.0),
                "{name} at 0.0"
            );
            assert!(
                goals_cockpit::is_foldable_zero_defect(name, -0.0),
                "{name} at -0.0"
            );
            for bad in [0.001, 1.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                assert!(
                    !goals_cockpit::is_foldable_zero_defect(name, bad),
                    "{name} at {bad:?} must NOT fold"
                );
            }
        }
    }

    let mixed: Vec<GoalKpi> = EXPECTED_ALLOWLIST
        .iter()
        .map(|s| kpi(&format!("src.{s}"), 0.0))
        .chain([
            kpi("sdp_violations", 2.0),
            kpi("review.tangledness", f64::NAN),
        ])
        .collect();
    let part: KpiPartition = goals_cockpit::partition_kpis(&mixed, None, &[]);
    assert_eq!(part.zero_defects.len(), 14);
    assert_eq!(part.active.len(), 2);
    assert_eq!(part.active[0].name, "sdp_violations");
    assert_eq!(part.active[1].name, "review.tangledness");
    assert_eq!(part.active[1].value, "—");
}

// SPEC: R5
#[test]
fn higher_is_better_nan_and_lookalike_zero_kpis_stay_visible() {
    let higher_is_better = [
        "modules_with_tests",
        "testability_signals.modules_with_tests",
        "production_modules",
        "testability_signals.production_modules",
        "coverage",
        "coverage.coverage_percent",
        "decoupling_level",
        "review.decoupling_level",
        "mutation.killed_percent",
    ];
    let lookalikes = [
        "my_tangledness",
        "tangledness_score",
        "leaks_prevented",
        "debt_markers_delta",
        "cycle_groups_limit",
        "tangledness.",
        "",
        "zone_of_pain",
        "tests",
        "runs",
        "contracts",
    ];
    let mut input = Vec::new();
    for name in higher_is_better.into_iter().chain(lookalikes) {
        assert!(
            !goals_cockpit::is_foldable_zero_defect(name, 0.0),
            "{name:?} at 0.0 must stay visible"
        );
        input.push(kpi(name, 0.0));
    }
    input.push(kpi("coverage.coverage_percent", f64::NAN));
    input.push(kpi("hotspot_profiles.bus_factor_1_hotspots", f64::NAN));

    let part = goals_cockpit::partition_kpis(&input, None, &[]);
    assert!(
        part.zero_defects.is_empty(),
        "none of higher-is-better, lookalikes, or NaN may fold: {:?}",
        part.zero_defects
    );
    assert_eq!(part.active.len(), input.len());
}

// SPEC: R5
#[test]
fn bar_fill_appears_for_bounded_shares_tested_ratio_and_configured_limits() {
    let shares = goals_cockpit::partition_kpis(
        &[
            kpi("propagation_cost_max", 0.25),
            kpi("review.tangledness", 0.15),
            kpi("decoupling_level", 0.75),
            kpi("coverage.coverage_percent", 82.5),
            kpi("mutation.killed_percent", 64.0),
            kpi("measurement_runs.flaky_test_percent", 12.5),
            kpi("testability_signals.modules_with_tests", 21.0),
            kpi("testability_signals.production_modules", 28.0),
        ],
        None,
        &[],
    );
    for (name, expected) in [
        ("propagation_cost_max", 0.25_f32),
        ("review.tangledness", 0.15_f32),
        ("decoupling_level", 0.75_f32),
        ("coverage.coverage_percent", 0.825_f32),
        ("mutation.killed_percent", 0.64_f32),
        ("measurement_runs.flaky_test_percent", 0.125_f32),
        ("testability_signals.modules_with_tests", 0.75_f32),
    ] {
        let row = find_kpi(&shares.active, name);
        assert!(
            (row.bar_fill - expected).abs() < 1e-3,
            "{name}: {}",
            row.bar_fill
        );
    }
    assert!(find_kpi(&shares.active, "testability_signals.production_modules").bar_fill < 0.0);

    let thresholds = GoalThresholds {
        max_p95_latency_ms: Some(250.0),
        max_bus_factor_1_hotspots: Some(5),
        ..Default::default()
    };
    let breach = GoalThresholdBreach {
        metric: "unpinned_images".into(),
        actual: 6.0,
        limit: 4.0,
        message: "too many unpinned images".into(),
    };
    let bounded = goals_cockpit::partition_kpis(
        &[
            kpi("runtime_profile.p95_latency_ms", 125.0),
            kpi("hotspot_profiles.bus_factor_1_hotspots", 3.0),
            kpi("portability_signals.unpinned_images", 6.0),
        ],
        Some(&thresholds),
        &[breach],
    );
    assert!(
        (find_kpi(&bounded.active, "runtime_profile.p95_latency_ms").bar_fill - 0.5).abs() < 1e-3
    );
    assert!(
        (find_kpi(&bounded.active, "hotspot_profiles.bus_factor_1_hotspots").bar_fill - 0.6).abs()
            < 1e-3
    );
    assert!(
        (find_kpi(&bounded.active, "portability_signals.unpinned_images").bar_fill - 1.0).abs()
            < 1e-3
    );
}

// SPEC: R5
#[test]
fn bar_fill_is_omitted_for_unbounded_raw_counts_missing_totals_and_non_finite() {
    let raw_counts = [
        kpi("testability_signals.modules_with_tests", 0.0),
        kpi("coverage.line_coverage", f64::NAN),
        kpi("propagation_cost_max", f64::INFINITY),
        kpi("sdp_violations", 3.0),
        kpi("debt_markers", 17.0),
        kpi("cycle_groups", 2.0),
        kpi("layer_violations", 4.0),
        kpi("hub_like_dependencies", 5.0),
        kpi("leaks", 2.0),
        kpi("hotspot_profiles.bus_factor_1_hotspots", 3.0),
        kpi("testability_signals.untested_high_fan_in", 7.0),
        kpi("testability_signals.high_concrete_fan_out", 9.0),
        kpi("runtime_profile.p95_latency_ms", 180.0),
        kpi("runtime_profile.spans", 12_000.0),
        kpi("test_results.tests", 450.0),
    ];
    let unbounded = goals_cockpit::partition_kpis(&raw_counts, None, &[]);
    assert_eq!(unbounded.active.len(), raw_counts.len());
    for row in &unbounded.active {
        assert!(
            row.bar_fill < 0.0,
            "unbounded or non-finite KPI {} must not show a bar (got {})",
            row.name,
            row.bar_fill
        );
    }
}

// SPEC: R5
#[test]
fn build_model_populates_cockpit_ring_kpis_signal_leds_and_preserves_adr0003() {
    let (cfg, assessments, report) = cockpit_fixture();
    let model: ArcGoals = goals::build_model(&cfg, &assessments, &report);
    assert_eq!(model.goals.row_count(), 2);

    let g0: ArcGoal = model.goals.row_data(0).expect("goal 0");
    assert_eq!((g0.evidence_present, g0.evidence_total), (4, 5));
    assert_eq!(g0.ring_tone, "no_findings");
    assert_eq!(parse_arc(&g0.ring_path).large, 1);

    let active0: Vec<ArcGoalMetric> = g0.active_kpis.iter().collect();
    let active0_labels: Vec<&str> = active0.iter().map(|k| k.label.as_str()).collect();
    assert_eq!(
        active0_labels,
        [
            "Propagation cost max",
            "Production modules",
            "Modules with tests"
        ]
    );
    assert!((active0[0].bar_fill - 0.25).abs() < 1e-3);
    assert!(active0[1].bar_fill < 0.0, "production_modules has no bar");
    assert!((active0[2].bar_fill - 0.0).abs() < 1e-3, "0/42 ratio");

    let zero0: Vec<ArcGoalKpi> = g0.zero_kpis.iter().collect();
    let zero0_labels: Vec<&str> = zero0.iter().map(|k| k.label.as_str()).collect();
    assert_eq!(
        zero0_labels,
        ["Tangledness", "Sdp violations", "Cycle groups"]
    );

    let legacy_src: Vec<String> = g0.evidence_sources.iter().map(|s| s.to_string()).collect();
    assert!(legacy_src.iter().any(|s| s.starts_with("● ")));
    assert!(legacy_src.iter().any(|s| s.starts_with("○ ")));
    assert!(
        legacy_src
            .iter()
            .all(|s| !s.contains('✓') && !s.contains('–'))
    );

    let g1: ArcGoal = model.goals.row_data(1).expect("goal 1");
    assert_eq!((g1.evidence_present, g1.evidence_total), (2, 5));
    assert_eq!(g1.ring_tone, "findings");
    assert_eq!(parse_arc(&g1.ring_path).large, 0);
    assert_eq!(
        (g1.threshold_breaches.row_count(), g1.findings.row_count()),
        (1, 1)
    );
    let active1: Vec<ArcGoalMetric> = g1.active_kpis.iter().collect();
    assert_eq!(active1.len(), 1);
    assert!(
        (active1[0].bar_fill - 1.0).abs() < 1e-3,
        "420.5/250 clamped"
    );
}

// SPEC: R5
#[test]
fn goals_slint_and_po_define_cockpit_scorecards_leds_and_unique_de_translations() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let slint =
        std::fs::read_to_string(root.join("../svelo-desktop-ui/ui/architecture_goals.slint"))
            .expect("read architecture_goals.slint");
    let compact: String = slint.chars().filter(|c| !c.is_whitespace()).collect();

    for required in [
        "exportstructArcGoalMetric",
        "ring-path:string",
        "ring-tone:string",
        "evidence-present:int",
        "evidence-total:int",
        "active-kpis:[ArcGoalMetric]",
        "zero-kpis:[ArcGoalKpi]",
        "bar-fill>=0",
        "Path{",
        "BreachBox",
        "FindingBox",
    ] {
        assert!(
            compact.contains(required),
            "missing `{required}` in architecture_goals.slint"
        );
    }
    assert!(
        slint.contains('●') && slint.contains('○'),
        "must use ● / ○ Telemetry Signal LEDs"
    );
    assert!(
        !slint.contains("\"✓\"") && !slint.contains("\"–\""),
        "legacy ✓/– source markers must be removed from architecture_goals.slint"
    );
    assert!(
        slint.contains("Absence of findings does not prove the absence of defects."),
        "ADR 0003 disclaimer must be preserved"
    );

    let keys = extract_tr_keys(&slint);
    for k in &keys {
        let lower = k.to_ascii_lowercase();
        assert!(
            lower != "pass" && !lower.contains("goal met"),
            "ADR 0003 forbids {k:?}"
        );
    }
    let (po, dups) = load_unique_de_po();
    assert!(
        dups.is_empty(),
        "duplicate DE msgids across lang/de/*.po: {dups:?}"
    );
    let missing: Vec<&String> = keys
        .iter()
        .filter(|k| po.get(k.as_str()).is_none_or(String::is_empty))
        .collect();
    assert!(
        missing.is_empty(),
        "missing DE translations for architecture_goals.slint: {missing:?}"
    );
}

// SPEC: R5
#[test]
fn rendered_cockpit_cards_layout_responsive_and_toggle_zero_defect_pill() {
    let (cfg, assessments, report) = cockpit_fixture();
    let built = goals::build_model(&cfg, &assessments, &report);
    let (wide_w, wide_h) = (1480usize, 2000usize);
    let h = GoalsHarness::mount(wide_w, wide_h, built);
    h.frame(wide_w, wide_h);

    let g1 = h.visible("Modular core").expect("goal 1 visible");
    let g2 = h.visible("Low latency").expect("goal 2 visible");
    assert!(
        g2.absolute_position().x > g1.absolute_position().x + 200.0
            && (g2.absolute_position().y - g1.absolute_position().y).abs() < 40.0,
        "wide viewport must arrange scorecards in 2 columns: g1={:?} g2={:?}",
        g1.absolute_position(),
        g2.absolute_position()
    );

    for expected in [
        "4/5",
        "2/5",
        "●",
        "○",
        "No findings from the available sources. Absence of findings does not prove the absence of defects.",
        "p95 latency above threshold",
        "Domain imports infrastructure",
        "Modules with tests",
    ] {
        assert!(
            h.visible(expected).is_some(),
            "expected visible text {expected:?}"
        );
    }

    // Folded zero-defect KPIs start collapsed behind the clickable `N defect KPIs at 0` pill.
    for folded in ["Tangledness", "Sdp violations", "Cycle groups"] {
        assert!(h.visible(folded).is_none(), "{folded} must start collapsed");
    }
    h.click("3 defect KPIs at 0", wide_h);
    h.frame(wide_w, wide_h);
    for folded in ["Tangledness", "Sdp violations", "Cycle groups"] {
        assert!(
            h.visible(folded).is_some(),
            "{folded} must expand on pill click"
        );
    }
    h.click("3 defect KPIs at 0", wide_h);
    h.frame(wide_w, wide_h);
    for folded in ["Tangledness", "Sdp violations", "Cycle groups"] {
        assert!(
            h.visible(folded).is_none(),
            "{folded} must collapse on second click"
        );
    }

    let (narrow_w, narrow_h) = (760usize, 2400usize);
    h.resize(narrow_w, narrow_h);
    h.frame(narrow_w, narrow_h);
    let n1 = h.visible("Modular core").expect("narrow goal 1");
    let n2 = h.visible("Low latency").expect("narrow goal 2");
    assert!(
        (n2.absolute_position().x - n1.absolute_position().x).abs() < 20.0
            && n2.absolute_position().y > n1.absolute_position().y + 80.0,
        "narrow viewport must stack scorecards in 1 column: n1={:?} n2={:?}",
        n1.absolute_position(),
        n2.absolute_position()
    );
}

// SPEC: R5
#[test]
fn rendered_cockpit_cards_render_distinctly_across_all_four_theme_families_light_and_dark() {
    let (cfg, assessments, report) = cockpit_fixture();
    let built = goals::build_model(&cfg, &assessments, &report);
    let (w, h) = (1280usize, 1200usize);
    let harness = GoalsHarness::mount(w, h, built);

    let looks = [
        (0, false, "standard-light"),
        (0, true, "standard-dark"),
        (1, false, "solarized-light"),
        (1, true, "solarized-dark"),
        (2, false, "graphite-light"),
        (2, true, "graphite-dark"),
        (3, false, "cockpit-light"),
        (3, true, "cockpit-dark"),
    ];
    let mut backgrounds = BTreeSet::new();
    for (family, dark, name) in looks {
        let theme = harness.ui.global::<Theme>();
        theme.set_family(family);
        theme.set_dark(dark);
        let buf = harness.frame(w, h);
        let bg = buf[(h - 4) * w + (w - 4)];
        let ink: usize = (140..900)
            .map(|y| {
                buf[y * w + 320..y * w + w - 24]
                    .iter()
                    .filter(|p| (p.red, p.green, p.blue) != (bg.red, bg.green, bg.blue))
                    .count()
            })
            .sum();
        assert!(
            ink > 500,
            "{name}: cockpit scorecards drew too little ink ({ink})"
        );
        backgrounds.insert((bg.red, bg.green, bg.blue));
    }
    assert_eq!(
        backgrounds.len(),
        looks.len(),
        "all 4 theme families × Light/Dark must render distinct theme backgrounds: {backgrounds:?}"
    );
}

fn overflow_and_column_balance_fixture() -> ArcGoals {
    let mut cfg = Config::default();
    let specs = [
        ("G0 graph", "high-priority", true, "Left row 0"),
        ("G1 images", "high-priority", true, "Right row 0"),
        ("G2 modular", "high", false, "Left row 1"),
        ("G3 latency", "high-priority", true, "Right row 1"),
    ];
    let mut assessments = Vec::new();
    for (name, prio, enforce, scenario) in specs {
        let mut g = ArchitectureGoal {
            name: name.into(),
            enforce,
            ..Default::default()
        };
        (g.priority, g.scenario) = (prio.into(), scenario.into());
        cfg.architecture.goals.push(g);
        assessments.push(sample_goal_assessment(
            name,
            GoalStatus::NotAssessable,
            vec![kpi("propagation_cost_max", 0.25)],
            sources_with(4, 5),
        ));
    }
    goals::build_model(&cfg, &assessments, &cockpit_fixture().2)
}

fn asymmetric_sibling_height_fixture() -> ArcGoals {
    let goal = |n: &str| ArchitectureGoal {
        name: n.into(),
        ..Default::default()
    };
    let mut cfg = Config::default();
    cfg.architecture.goals = vec![goal("Compact sibling"), goal("Tall sibling")];
    let mut short = sample_goal_assessment(
        "Compact sibling",
        GoalStatus::NoFindings,
        vec![kpi("propagation_cost_max", 0.2)],
        sources_with(2, 2),
    );
    short.gaps.push("Compact card footer".into());
    let zeros = [
        "review.tangledness",
        "sdp_violations",
        "cycle_groups",
        "layer_violations",
    ]
    .map(|n| kpi(n, 0.0))
    .to_vec();
    let mut tall = sample_goal_assessment(
        "Tall sibling",
        GoalStatus::Findings,
        zeros,
        sources_with(2, 2),
    );
    let mut report = cockpit_fixture().2;
    let mut base_f = report.findings[0].clone();
    report.findings.clear();
    for i in 0..10 {
        base_f.id = format!("tall-finding-{i}");
        tall.findings.push(base_f.id.clone());
        report.findings.push(base_f.clone());
    }
    goals::build_model(&cfg, &[short, tall], &report)
}

// SPEC: R5
#[test]
fn goals_960px_fits_without_overflow_and_wide_two_col_keeps_equal_widths() {
    let h = GoalsHarness::mount(960, 1600, overflow_and_column_balance_fixture());
    h.frame(960, 1600);
    let pos = |l| {
        h.visible(l)
            .unwrap_or_else(|| panic!("missing {l}"))
            .absolute_position()
    };
    let wid = |l| {
        h.visible(l)
            .unwrap_or_else(|| panic!("missing {l}"))
            .size()
            .width
    };
    for label in ["Edit in Settings", "Unassessed", "Right row 0"] {
        let right = pos(label).x + wid(label);
        assert!(
            right <= 944.0,
            "{label} clipped at 960px: right={right} > 944.0"
        );
    }
    let (g0, g1) = (pos("G0 graph"), pos("G1 images"));
    assert!(
        (g1.x - g0.x).abs() < 20.0 && g1.y > g0.y + 80.0,
        "960px must stack 1-col: {g0:?} {g1:?}"
    );

    h.resize(1480, 2000);
    h.frame(1480, 2000);
    let (w0, w1, w3) = (pos("G0 graph"), pos("G1 images"), pos("G3 latency"));
    assert!(
        w1.x > w0.x + 200.0 && (w1.x - w3.x).abs() < 2.0,
        "aligned 2-col: {w0:?} {w1:?} {w3:?}"
    );
    let (s2, s3) = (wid("Left row 1"), wid("Right row 1"));
    assert!(
        (s2 - s3).abs() < 2.0,
        "2-col cards must keep equal 50/50 widths: {s2} vs {s3}"
    );
    let left_of = |l: &str| {
        ElementHandle::find_by_accessible_label(&h.ui, l)
            .find(|e| e.size().width > 0.0 && e.absolute_position().x < w1.x)
            .unwrap_or_else(|| panic!("missing left-col {l:?}"))
            .absolute_position()
    };
    let (src0, src1, enf) = (
        left_of("Static analysis"),
        left_of("Testability signals"),
        left_of("Enforced"),
    );
    assert!(
        (src1.x - src0.x).abs() < 10.0 && src1.y > src0.y + 10.0,
        "tight 1-col sources: {src0:?} {src1:?}"
    );
    assert!(
        enf.x < w0.x - 40.0,
        "tight Enforced below ring+title: {enf:?} vs {w0:?}"
    );
}

// SPEC: R5
#[test]
fn two_col_row_keeps_short_sibling_card_at_natural_height_beside_tall_neighbor() {
    let (w, h_px) = (1480usize, 2200usize);
    let h = GoalsHarness::mount(w, h_px, asymmetric_sibling_height_fixture());
    let buf = h.frame(w, h_px);
    let bot = |l| {
        let e = h.visible(l).unwrap_or_else(|| panic!("missing {l}"));
        (e.absolute_position().y + e.size().height) as usize
    };
    let (footer_bottom, tall_bottom) = (bot("• Compact card footer"), bot("tall-finding-9"));
    assert!(
        tall_bottom > footer_bottom + 400,
        "tall sibling must exceed short sibling"
    );
    let title = h
        .visible("Compact sibling")
        .expect("title")
        .absolute_position();
    let accent = h.ui.global::<Theme>().get_accent();
    let is_accent = |p: PremultipliedRgbaColor| {
        (p.red, p.green, p.blue) == (accent.red(), accent.green(), accent.blue())
    };
    let (probe_y, x0) = ((title.y + 16.0) as usize, title.x as usize);
    let bar_x = (x0.saturating_sub(110)..x0.saturating_sub(60))
        .find(|&x| is_accent(buf[probe_y * w + x]))
        .expect("expected left accent bar on compact card");
    let accent_end = |f: &[PremultipliedRgbaColor]| {
        (probe_y..h_px)
            .rev()
            .find(|&y| is_accent(f[y * w + bar_x]))
            .unwrap_or(0)
    };
    let before = accent_end(&buf);
    assert!(
        before <= footer_bottom + 35,
        "short card stretched: accent_end={before}, footer={footer_bottom}, tall={tall_bottom}"
    );
    h.click("4 defect KPIs at 0", h_px);
    let after = accent_end(&h.frame(w, h_px));
    assert!(
        after <= footer_bottom + 35,
        "sibling pill expand stretched short card: after={after}, footer={footer_bottom}"
    );
}
