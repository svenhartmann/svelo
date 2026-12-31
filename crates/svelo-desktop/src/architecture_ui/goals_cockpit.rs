//! Quality Goals Cockpit Scorecard geometry and honest KPI partitioning (`SPEC: R5`, ADR 0003, ADR 0009):
//! - Evidence-Coverage Ring (`Path`) showing `present / total` evidence sources,
//!   tinted strictly by ADR 0003 goal status (`no_findings`, `findings`, `unassessed`).
//! - Explicit 14-item lower-is-better defect allowlist for folding ONLY finite `0`/`0.0`
//!   defect KPIs; higher-is-better, non-zero, unmeasured, and `NaN` KPIs stay visible.
//! - Honest bounded-only indicator bars (`bar_fill >= 0.0` only for real bounded scales;
//!   `< 0.0` omits the bar for unbounded raw counters or missing denominators).

use svelo_engine::core::{
    GoalEvidenceSource, GoalKpi, GoalStatus, GoalThresholdBreach, GoalThresholds,
};

use crate::ui::{ArcGoalKpi, ArcGoalMetric};

/// Radius of the evidence-coverage ring inside a 100 × 100 SVG viewbox.
const RING_RADIUS: f64 = 40.0;

/// Explicit allowlist of lower-is-better defect/smell KPI stems whose finite `0`/`0.0`
/// values may fold into the expandable `N defect KPIs at 0` pill (ADR 0003).
pub(super) const ZERO_DEFECT_ALLOWLIST: &[&str] = &[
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

/// ADR-0003-compliant visual tone of an evidence-coverage ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RingTone {
    NoFindings,
    Findings,
    Unassessed,
}

impl RingTone {
    pub(super) fn from_status(status: GoalStatus) -> Self {
        match status {
            GoalStatus::NoFindings => Self::NoFindings,
            GoalStatus::Findings => Self::Findings,
            GoalStatus::NoEvidence | GoalStatus::NotAssessable | GoalStatus::Unclassified => {
                Self::Unassessed
            }
        }
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::NoFindings => "no_findings",
            Self::Findings => "findings",
            Self::Unassessed => "unassessed",
        }
    }
}

/// Precomputed evidence-coverage ring for one quality goal scorecard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EvidenceRing {
    pub(super) present: usize,
    pub(super) total: usize,
    pub(super) label: String,
    pub(super) path: String,
    pub(super) tone: RingTone,
}

/// One KPI prepared for scorecard rendering (`bar_fill < 0.0` omits any bar).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CockpitKpi {
    pub(super) name: String,
    pub(super) label: String,
    pub(super) value: String,
    pub(super) bar_fill: f32,
}

/// Active visible KPIs separated from allowlisted zero-defect KPIs.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct KpiPartition {
    pub(super) active: Vec<CockpitKpi>,
    pub(super) zero_defects: Vec<CockpitKpi>,
}

/// Compute the honest `present / total` evidence-coverage ring and ADR-0003 tone.
pub(super) fn evidence_ring(sources: &[GoalEvidenceSource], status: GoalStatus) -> EvidenceRing {
    let total = sources.len();
    let present = sources.iter().filter(|s| s.present).count();
    let path = if total == 0 || present == 0 {
        String::new()
    } else {
        ring_arc_path(present as f64 / total as f64)
    };
    EvidenceRing {
        present,
        total,
        label: format!("{present}/{total}"),
        path,
        tone: RingTone::from_status(status),
    }
}

/// Clockwise SVG arc in a 100 × 100 viewbox centered at `(50, 50)`.
fn ring_arc_path(share: f64) -> String {
    let share = share.clamp(0.0, 1.0);
    if share <= 0.0 {
        return String::new();
    }
    let r = RING_RADIUS;
    let top = 50.0 - r;
    if share >= 1.0 {
        let bot = 50.0 + r;
        return format!("M 50 {top} A {r} {r} 0 1 1 50 {bot} A {r} {r} 0 1 1 50 {top}");
    }
    let angle = share * std::f64::consts::TAU;
    let x = 50.0 + r * angle.sin();
    let y = 50.0 - r * angle.cos();
    let large = u8::from(share > 0.5);
    format!("M 50 {top} A {r} {r} 0 {large} 1 {x:.2} {y:.2}")
}

/// Bare metric stem after the last `.` (empty if trailing `.`).
fn kpi_stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((_, suffix)) => suffix,
        None => name,
    }
}

/// True only for finite `0`/`0.0` KPIs whose exact stem is in [`ZERO_DEFECT_ALLOWLIST`].
pub(super) fn is_foldable_zero_defect(name: &str, value: f64) -> bool {
    value.is_finite() && value == 0.0 && ZERO_DEFECT_ALLOWLIST.contains(&kpi_stem(name))
}

/// Partition KPIs into always-visible active rows (with honest bounded-only `bar_fill`)
/// and folded zero-defect rows from [`ZERO_DEFECT_ALLOWLIST`].
pub(super) fn partition_kpis(
    kpis: &[GoalKpi],
    thresholds: Option<&GoalThresholds>,
    breaches: &[GoalThresholdBreach],
) -> KpiPartition {
    let prod_modules = kpis
        .iter()
        .find(|k| kpi_stem(&k.name) == "production_modules" && k.value.is_finite() && k.value > 0.0)
        .map(|k| k.value);
    let mut part = KpiPartition::default();
    for k in kpis {
        let label = humanize_kpi_label(&k.name);
        let value = format_number(k.value);
        if is_foldable_zero_defect(&k.name, k.value) {
            part.zero_defects.push(CockpitKpi {
                name: k.name.clone(),
                label,
                value,
                bar_fill: -1.0,
            });
        } else {
            let bar_fill = metric_bar_fill(&k.name, k.value, prod_modules, thresholds, breaches);
            part.active.push(CockpitKpi {
                name: k.name.clone(),
                label,
                value,
                bar_fill,
            });
        }
    }
    part
}

/// Honest fill in `[0.0, 1.0]` only when a real bounded scale exists; `-1.0` otherwise.
fn metric_bar_fill(
    name: &str,
    value: f64,
    prod_modules: Option<f64>,
    thresholds: Option<&GoalThresholds>,
    breaches: &[GoalThresholdBreach],
) -> f32 {
    if !value.is_finite() || value < 0.0 {
        return -1.0;
    }
    let stem = kpi_stem(name);
    if matches!(
        stem,
        "propagation_cost_max"
            | "propagation_cost"
            | "system_propagation_cost"
            | "tangledness"
            | "decoupling_level"
    ) {
        return value.clamp(0.0, 1.0) as f32;
    }
    if stem.ends_with("_percent") || matches!(stem, "coverage" | "coverage_percent") {
        return (value / 100.0).clamp(0.0, 1.0) as f32;
    }
    if stem == "modules_with_tests" {
        return prod_modules.map_or(-1.0, |total| (value / total).clamp(0.0, 1.0) as f32);
    }
    let limit = thresholds
        .and_then(|t| configured_limit(stem, t))
        .or_else(|| breach_limit(name, stem, breaches))
        .filter(|&l| l.is_finite() && l > 0.0);
    limit.map_or(-1.0, |l| (value / l).clamp(0.0, 1.0) as f32)
}

fn configured_limit(stem: &str, t: &GoalThresholds) -> Option<f64> {
    match stem {
        "findings" => t.max_findings.map(|v| v as f64),
        "tests_failed" => t.max_failed_tests.map(|v| v as f64),
        "p95_latency_ms" => t.max_p95_latency_ms,
        "n_plus_one" => t.max_n_plus_one.map(|v| v as f64),
        "breaking_changes" => t.max_breaking_changes.map(|v| v as f64),
        "bus_factor_1_hotspots" => t.max_bus_factor_1_hotspots.map(|v| v as f64),
        "unpinned_images" => t.max_unpinned_images.map(|v| v as f64),
        _ => None,
    }
}

fn breach_limit(name: &str, stem: &str, breaches: &[GoalThresholdBreach]) -> Option<f64> {
    breaches.iter().find_map(|b| {
        let matches = b.metric == name
            || b.metric == stem
            || kpi_stem(&b.metric) == stem
            || b.metric.strip_prefix("max_") == Some(stem)
            || b.metric.strip_prefix("min_") == Some(stem);
        (matches && b.limit.is_finite() && b.limit > 0.0).then_some(b.limit)
    })
}

pub(super) fn to_metric_rows(rows: &[CockpitKpi]) -> Vec<ArcGoalMetric> {
    rows.iter()
        .map(|k| ArcGoalMetric {
            label: k.label.as_str().into(),
            value: k.value.as_str().into(),
            bar_fill: k.bar_fill,
        })
        .collect()
}

pub(super) fn to_zero_rows(rows: &[CockpitKpi]) -> Vec<ArcGoalKpi> {
    rows.iter()
        .map(|k| ArcGoalKpi {
            label: k.label.as_str().into(),
            value: k.value.as_str().into(),
        })
        .collect()
}

pub(super) fn humanize_kpi_label(name: &str) -> String {
    let tail = name
        .rsplit_once('.')
        .map(|(_, suffix)| suffix)
        .filter(|suffix| !suffix.is_empty())
        .unwrap_or(name);
    humanize_snake(tail)
}

pub(super) fn humanize_snake(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, ch) in s.chars().enumerate() {
        if ch == '_' {
            out.push(' ');
        } else if i == 0 {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn format_number(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    if (v - v.round()).abs() < 1e-9 {
        return format!("{v:.0}");
    }
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
