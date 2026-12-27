//! Pure deterministic 5D hotspot archetype correlation (ADR 0035, R5).
//!
//! Correlates measured complexity, source size (LOC), Git churn, bus-factor-50,
//! and Git activity span together with dependency instability/cycles into
//! classified hotspot profiles without substituting `0` for unmeasured metrics.

use std::collections::BTreeSet;

use svelo_core::{
    DEEP_ANALYSIS_SCHEMA_VERSION, HotspotArchetype, HotspotDimensions, HotspotProfile,
    HotspotProfilesReport, HotspotSeverity, HotspotThresholdsConfig,
};

const UNSTABLE_INSTABILITY_CUTOFF: f32 = 0.7;
const EPISTEMIC_LIMITATION: &str = "Hotspot profiles correlate static complexity, size, dependency instability, and bounded Git history; they are review prioritisation signals, not proof of defects or team expertise.";
const SINGLE_AUTHOR_LIMITATION: &str = "Single-author repository (<= 1 distinct contributor in the analysed Git window): bus_factor_risk is suppressed and bus_factor_points contribute 0.0 to the composite score.";

/// Per-node measured inputs for 5D hotspot archetype correlation.
///
/// Every optional metric uses `None` to mean unmeasured, never zero.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HotspotInput {
    pub node: String,
    pub path: Option<String>,
    pub complexity: Option<f64>,
    pub lines: Option<u64>,
    pub churn: Option<u64>,
    pub contributors: Option<usize>,
    pub bus_factor_50: Option<u32>,
    pub active_days: Option<u32>,
    pub first_commit_ts: Option<i64>,
    pub last_commit_ts: Option<i64>,
    pub instability: Option<f32>,
    pub in_cycle: bool,
}

/// Deterministically correlate per-node measurements into 5D hotspot profiles.
pub fn classify_hotspots(
    inputs: &[HotspotInput],
    thresholds: &HotspotThresholdsConfig,
    git_available: bool,
    complexity_available: bool,
    repo_contributors: Option<usize>,
) -> HotspotProfilesReport {
    let single_author_repo = git_available && repo_contributors.is_some_and(|n| n <= 1);
    let (unmeasured_dimensions, limitations) = report_coverage(
        inputs,
        git_available,
        complexity_available,
        single_author_repo,
    );
    let mut profiles: Vec<HotspotProfile> = inputs
        .iter()
        .filter_map(|input| evaluate_node(input, thresholds, single_author_repo))
        .collect();
    profiles.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.node.cmp(&b.node))
    });
    HotspotProfilesReport {
        schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
        thresholds: thresholds.clone(),
        profiles,
        unmeasured_dimensions,
        limitations,
    }
}

fn evaluate_node(
    input: &HotspotInput,
    thresholds: &HotspotThresholdsConfig,
    single_author_repo: bool,
) -> Option<HotspotProfile> {
    let (archetypes, mut reasons) = match_archetypes(input, thresholds, single_author_repo);
    let score = composite_score(input, thresholds, single_author_repo);
    if score < thresholds.low && archetypes.is_empty() {
        return None;
    }
    let severity = severity_for(score, thresholds);
    if reasons.is_empty() {
        reasons.push(score_summary_reason(input, score));
    }
    Some(HotspotProfile {
        node: input.node.clone(),
        score,
        severity,
        archetypes,
        dimensions: HotspotDimensions {
            complexity: input.complexity,
            lines: input.lines,
            churn: input.churn,
            bus_factor_50: input.bus_factor_50,
            active_days: input.active_days,
            first_commit_ts: input.first_commit_ts,
            last_commit_ts: input.last_commit_ts,
        },
        unmeasured_dimensions: node_unmeasured_dimensions(input),
        reasons,
    })
}

fn match_archetypes(
    input: &HotspotInput,
    thresholds: &HotspotThresholdsConfig,
    single_author_repo: bool,
) -> (Vec<HotspotArchetype>, Vec<String>) {
    let mut archetypes = Vec::new();
    let mut reasons = Vec::new();
    if !single_author_repo && let Some(reason) = match_bus_factor_risk(input, thresholds) {
        archetypes.push(HotspotArchetype::BusFactorRisk);
        reasons.push(reason);
    }
    if let Some(reason) = match_chronic_hotspot(input, thresholds) {
        archetypes.push(HotspotArchetype::ChronicHotspot);
        reasons.push(reason);
    }
    if let Some(reason) = match_unstable_module(input, thresholds) {
        archetypes.push(HotspotArchetype::UnstableModule);
        reasons.push(reason);
    }
    (archetypes, reasons)
}

fn match_bus_factor_risk(
    input: &HotspotInput,
    thresholds: &HotspotThresholdsConfig,
) -> Option<String> {
    let complexity = input.complexity.filter(|c| c.is_finite())?;
    let bf = input.bus_factor_50?;
    if complexity < thresholds.min_complexity || bf == 0 || bf > thresholds.max_bus_factor {
        return None;
    }
    Some(format!(
        "Bus-factor risk: complexity {complexity:.1} (>= {:.1}) with bus_factor_50 {bf} (<= {})",
        thresholds.min_complexity, thresholds.max_bus_factor
    ))
}

fn match_chronic_hotspot(
    input: &HotspotInput,
    thresholds: &HotspotThresholdsConfig,
) -> Option<String> {
    let days = input.active_days?;
    let complexity = input.complexity.filter(|c| c.is_finite())?;
    let churn = input.churn?;
    if days < thresholds.min_active_days
        || complexity < thresholds.min_complexity
        || churn < u64::from(thresholds.min_churn)
    {
        return None;
    }
    Some(format!(
        "Chronic hotspot: active over {days} days (>= {}) with complexity {complexity:.1} (>= {:.1}) and {churn} commits (>= {})",
        thresholds.min_active_days, thresholds.min_complexity, thresholds.min_churn
    ))
}

fn match_unstable_module(
    input: &HotspotInput,
    thresholds: &HotspotThresholdsConfig,
) -> Option<String> {
    let lines = input.lines?;
    let churn = input.churn?;
    if lines < thresholds.min_lines || churn < u64::from(thresholds.min_churn) {
        return None;
    }
    let high_i = input
        .instability
        .filter(|i| i.is_finite() && *i >= UNSTABLE_INSTABILITY_CUTOFF);
    let structural = match (input.in_cycle, high_i) {
        (true, Some(i)) => format!("in dependency cycle and instability {i:.2} (>= 0.70)"),
        (true, None) => "in dependency cycle".into(),
        (false, Some(i)) => format!("instability {i:.2} (>= 0.70)"),
        (false, None) => return None,
    };
    Some(format!(
        "Unstable module: {lines} LOC (>= {}), {churn} commits (>= {}), {structural}",
        thresholds.min_lines, thresholds.min_churn
    ))
}

fn composite_score(
    input: &HotspotInput,
    thresholds: &HotspotThresholdsConfig,
    single_author_repo: bool,
) -> f64 {
    let c_ratio = input
        .complexity
        .map_or(0.0, |c| scaled_ratio(c, thresholds.min_complexity));
    let l_ratio = input
        .lines
        .map_or(0.0, |l| scaled_ratio(l as f64, thresholds.min_lines as f64));
    let ch_ratio = input.churn.map_or(0.0, |ch| {
        scaled_ratio(ch as f64, f64::from(thresholds.min_churn))
    });
    let days_ratio = input.active_days.map_or(0.0, |d| {
        scaled_ratio(f64::from(d), f64::from(thresholds.min_active_days))
    });
    let exposure = c_ratio.max(l_ratio).max(ch_ratio).clamp(0.0, 1.0);
    let bf_pts = if single_author_repo {
        0.0
    } else {
        bus_factor_points(input.bus_factor_50, thresholds.max_bus_factor, exposure)
    };
    let structural_pts = structural_points(input.in_cycle, input.instability, exposure);
    let raw = c_ratio * 10.0
        + l_ratio * 7.5
        + ch_ratio * 10.0
        + days_ratio * 7.5
        + bf_pts
        + structural_pts;
    (raw.clamp(0.0, 100.0) * 100.0).round() / 100.0
}

fn scaled_ratio(value: f64, cutoff: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        0.0
    } else if cutoff <= 0.0 {
        2.0
    } else {
        (value / cutoff).clamp(0.0, 2.0)
    }
}

fn bus_factor_points(bus_factor_50: Option<u32>, max_bus_factor: u32, exposure: f64) -> f64 {
    let Some(bf) = bus_factor_50 else {
        return 0.0;
    };
    if bf == 0 || max_bus_factor == 0 {
        return 0.0;
    }
    if bf <= max_bus_factor {
        15.0 * exposure
    } else if bf == max_bus_factor.saturating_add(1) {
        7.5 * exposure
    } else {
        0.0
    }
}

fn structural_points(in_cycle: bool, instability: Option<f32>, exposure: f64) -> f64 {
    if in_cycle {
        return 15.0;
    }
    instability
        .filter(|i| i.is_finite() && *i >= UNSTABLE_INSTABILITY_CUTOFF)
        .map_or(0.0, |i| f64::from(i.clamp(0.0, 1.0)) * 15.0 * exposure)
}

fn severity_for(score: f64, thresholds: &HotspotThresholdsConfig) -> HotspotSeverity {
    if score >= thresholds.critical {
        HotspotSeverity::Critical
    } else if score >= thresholds.high {
        HotspotSeverity::High
    } else if score >= thresholds.medium {
        HotspotSeverity::Medium
    } else {
        HotspotSeverity::Low
    }
}

fn node_unmeasured_dimensions(input: &HotspotInput) -> Vec<String> {
    let mut missing = Vec::new();
    if input.active_days.is_none() {
        missing.push("active_days".into());
    }
    if input.bus_factor_50.is_none() {
        missing.push("bus_factor_50".into());
    }
    if input.churn.is_none() {
        missing.push("churn".into());
    }
    if input.complexity.is_none() {
        missing.push("complexity".into());
    }
    if input.lines.is_none() {
        missing.push("lines".into());
    }
    missing
}

fn score_summary_reason(input: &HotspotInput, score: f64) -> String {
    let mut parts = Vec::new();
    if let Some(c) = input.complexity {
        parts.push(format!("complexity {c:.1}"));
    }
    if let Some(lines) = input.lines {
        parts.push(format!("{lines} LOC"));
    }
    if let Some(churn) = input.churn {
        parts.push(format!("{churn} commits"));
    }
    if let Some(bf) = input.bus_factor_50 {
        parts.push(format!("bus_factor_50 {bf}"));
    }
    if let Some(days) = input.active_days {
        parts.push(format!("active {days}d"));
    }
    if input.in_cycle {
        parts.push("in cycle".into());
    }
    if parts.is_empty() {
        format!("Composite hotspot score {score:.1}")
    } else {
        format!("Composite hotspot score {score:.1}: {}", parts.join(", "))
    }
}

fn report_coverage(
    inputs: &[HotspotInput],
    git_available: bool,
    complexity_available: bool,
    single_author_repo: bool,
) -> (Vec<String>, Vec<String>) {
    let mut unmeasured = BTreeSet::new();
    let mut limitations = Vec::new();
    if !complexity_available
        || (!inputs.is_empty() && inputs.iter().all(|i| i.complexity.is_none()))
    {
        unmeasured.insert("complexity".into());
        limitations.push(
            "Complexity is unmeasured (no compiler/AST code metrics available); bus_factor_risk and chronic_hotspot archetypes cannot be evaluated."
                .into(),
        );
    }
    if !git_available {
        for dim in ["active_days", "bus_factor_50", "churn"] {
            unmeasured.insert(dim.into());
        }
        limitations.push(
            "Git history is unavailable; churn, bus_factor_50, and active_days remain unmeasured and Git-dependent archetypes cannot be evaluated."
                .into(),
        );
    } else if !inputs.is_empty() {
        record_partial_git_coverage(inputs, &mut unmeasured, &mut limitations);
    }
    if single_author_repo {
        limitations.push(SINGLE_AUTHOR_LIMITATION.into());
    }
    if !inputs.is_empty() && inputs.iter().all(|i| i.lines.is_none()) {
        unmeasured.insert("lines".into());
        limitations
            .push("Source line counts are unmeasured; unstable_module cannot be evaluated.".into());
    }
    limitations.push(EPISTEMIC_LIMITATION.into());
    (unmeasured.into_iter().collect(), limitations)
}

fn record_partial_git_coverage(
    inputs: &[HotspotInput],
    unmeasured: &mut BTreeSet<String>,
    limitations: &mut Vec<String>,
) {
    if inputs.iter().all(|i| i.churn.is_none()) {
        unmeasured.insert("churn".into());
    }
    if inputs.iter().all(|i| i.bus_factor_50.is_none()) {
        unmeasured.insert("bus_factor_50".into());
        limitations.push(
            "Bus-factor-50 is unmeasured (shallow, truncated, or empty Git history); bus_factor_risk cannot be evaluated."
                .into(),
        );
    }
    if inputs.iter().all(|i| i.active_days.is_none()) {
        unmeasured.insert("active_days".into());
        limitations.push(
            "Git activity span is unmeasured (shallow, truncated, or empty Git history); chronic_hotspot cannot be evaluated."
                .into(),
        );
    }
}
