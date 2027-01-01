//! Testability Split Analytics Cockpit view-model and vector geometry
//! (`SPEC: R6`, ADR 0002, ADR 0003, ADR 0009):
//! - Projects the 5 fixed Concrete Fan-Out buckets from `TestabilityReport`
//!   with normalized bar fills and `>= 12` threshold markers.
//! - Computes the clockwise SVG `Path` for the Static Test Association Ring
//!   (`modules_with_tests / production_modules`, strictly without `%` or score).
//! - Builds dense, sanitized Triage Table rows directly from
//!   `TestabilityFinding.{metric_value, metric_threshold}` (zero desktop
//!   metric recomputation) while preserving active scope, search, and pagination.

use std::collections::BTreeSet;

use svelo_engine::analysis::{
    FanOutBucket, RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE, TestabilityFinding,
    TestabilityReport,
};
use svelo_engine::core::Severity;
use svelo_engine::core::display::one_line;

use super::rows::Scope;
use super::testability;
use crate::tab_support::{Texts, model};
use crate::ui::{TestabilityBucketItem, TestabilityCockpitData, TestabilityRowItem};

/// Radius of the static test-association ring inside a 100 × 100 SVG viewbox.
const RING_RADIUS: f64 = 40.0;

/// One Concrete Fan-Out histogram bar prepared for Slint rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct HistogramBucket {
    pub label: String,
    pub min: usize,
    pub max: Option<usize>,
    pub count: usize,
    pub exceeds_threshold: bool,
    pub bar_fill: f32,
}

/// Precomputed static test-association ring (`tested / total`, no `%` or score).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociationRing {
    pub tested: usize,
    pub total: usize,
    pub label: String,
    pub path: String,
}

/// One sanitized triage-table row with honest ratio bar data from the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct TriageRow {
    pub id: String,
    pub rule: String,
    pub node: String,
    pub raw_node: String,
    pub message: String,
    pub severity: String,
    pub severity_variant: String,
    pub ratio_label: String,
    pub ratio_fill: f32,
    pub ratio_exceeds: bool,
    pub can_locate: bool,
}

/// Project the 5 fixed Concrete Fan-Out buckets and relative bar fills (`[0.0, 1.0]`).
pub fn histogram_buckets(report: &TestabilityReport) -> Vec<HistogramBucket> {
    let fallback;
    let source: &[FanOutBucket] = if report.fan_out_buckets.len() == 5 {
        &report.fan_out_buckets
    } else {
        fallback = FanOutBucket::empty_set();
        &fallback
    };
    let max_count = source.iter().map(|b| b.count).max().unwrap_or(0);
    source
        .iter()
        .map(|b| {
            let bar_fill = if max_count == 0 {
                0.0
            } else {
                (b.count as f32 / max_count as f32).clamp(0.0, 1.0)
            };
            HistogramBucket {
                label: b.label.clone(),
                min: b.min,
                max: b.max,
                count: b.count,
                exceeds_threshold: b.exceeds_threshold,
                bar_fill,
            }
        })
        .collect()
}

/// Compute the honest `tested / total` static test-association ring (ADR 0003).
pub fn association_ring(report: &TestabilityReport) -> AssociationRing {
    let tested = report.modules_with_tests;
    let total = report.production_modules;
    let path = if total == 0 || tested == 0 {
        String::new()
    } else {
        ring_arc_path(tested as f64 / total as f64)
    };
    AssociationRing {
        tested,
        total,
        label: format!("{tested} / {total}"),
        path,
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

/// Convert one [`TestabilityFinding`] into a sanitized triage row without
/// recomputing or scraping metrics on the desktop side (ADR 0002).
pub fn triage_row(
    lang: &Texts,
    nodes: &BTreeSet<String>,
    finding: &TestabilityFinding,
) -> TriageRow {
    let (ratio_label, ratio_fill, ratio_exceeds) = ratio_parts(finding);
    TriageRow {
        id: finding.id.clone(),
        rule: one_line(&finding.rule).into_owned(),
        node: one_line(&finding.node).into_owned(),
        raw_node: finding.node.clone(),
        message: one_line(&finding.message).into_owned(),
        severity: severity_label(lang, finding.severity).into(),
        severity_variant: severity_variant(finding.severity).into(),
        ratio_label,
        ratio_fill,
        ratio_exceeds,
        can_locate: nodes.contains(&finding.node),
    }
}

fn ratio_parts(finding: &TestabilityFinding) -> (String, f32, bool) {
    let (Some(value), Some(threshold)) = (finding.metric_value, finding.metric_threshold) else {
        return (String::new(), -1.0, false);
    };
    if threshold == 0 {
        return (String::new(), -1.0, false);
    }
    let kind = match finding.rule.as_str() {
        RULE_HIGH_CONCRETE_FAN_OUT => "fan-out",
        RULE_UNTESTED_MODULE => "fan-in",
        _ => "metric",
    };
    let fill = (value as f64 / threshold as f64).clamp(0.0, 1.0) as f32;
    (
        format!("{kind} {value} / {threshold}"),
        fill,
        value >= threshold,
    )
}

fn severity_label(lang: &Texts, severity: Severity) -> &str {
    match severity {
        Severity::Error => lang.t("error"),
        Severity::Warning => lang.t("warning"),
        Severity::Info => lang.t("note"),
    }
}

fn severity_variant(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "danger",
        Severity::Warning => "warning",
        Severity::Info => "accent",
    }
}

/// Build the Slint view-model for `Section::Testability` preserving active
/// scope, search query, and `limit` pagination while keeping the upper Bento
/// analytics row honestly project-wide.
pub fn build_model(
    lang: &Texts,
    nodes: &BTreeSet<String>,
    report: &TestabilityReport,
    scope: &Scope,
    query: &str,
    limit: usize,
) -> TestabilityCockpitData {
    let buckets = histogram_buckets(report);
    let ring = association_ring(report);
    let matched = testability::rows(report, scope, query);
    let total_findings = matched.len();
    let rows = matched
        .into_iter()
        .take(limit)
        .map(|f| to_row_item(triage_row(lang, nodes, f)));
    TestabilityCockpitData {
        shown: report.production_modules > 0,
        production_modules: clamp_i32(report.production_modules),
        modules_with_tests: clamp_i32(report.modules_with_tests),
        untested_high_fan_in: clamp_i32(report.untested_high_fan_in),
        high_concrete_fan_out: clamp_i32(report.high_concrete_fan_out),
        association_label: ring.label.into(),
        ring_path: ring.path.into(),
        limitation: one_line(lang.t(&report.limitation)).as_ref().into(),
        buckets: model(buckets.into_iter().map(to_bucket_item)),
        rows: model(rows),
        total_findings: clamp_i32(total_findings),
        filtered: !scope.all() || !query.trim().is_empty(),
    }
}

fn to_bucket_item(b: HistogramBucket) -> TestabilityBucketItem {
    TestabilityBucketItem {
        label: b.label.into(),
        count: clamp_i32(b.count),
        bar_fill: b.bar_fill,
        exceeds_threshold: b.exceeds_threshold,
    }
}

fn to_row_item(r: TriageRow) -> TestabilityRowItem {
    TestabilityRowItem {
        id: r.id.into(),
        rule: r.rule.into(),
        node: r.node.into(),
        raw_node: r.raw_node.into(),
        message: r.message.into(),
        severity: r.severity.into(),
        severity_variant: r.severity_variant.into(),
        ratio_label: r.ratio_label.into(),
        ratio_fill: r.ratio_fill,
        ratio_exceeds: r.ratio_exceeds,
        can_locate: r.can_locate,
    }
}

fn clamp_i32(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}
