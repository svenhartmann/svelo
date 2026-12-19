//! Engine bridge for `svelo_search::search_quality`: converts search quality findings and
//! KPIs into `check` findings, MCP `review_kpis` records, and quality goal evidence
//! (`EvidenceSource::SearchDefinitions`). Kept free of `crate::*` imports to avoid file cycles.
use std::path::Path;
use svelo_core::{
    Config, Finding, FindingKind, GoalAdvisory, GoalKpi, Ref, SearchKpi, SearchQualityConfig,
    SearchQualityFinding, ServiceTopology, Severity, SveloError, search_rule,
};

/// Evaluates `[search_quality]` against `root` (runs the static service scan) and returns
/// `FindingKind::SearchQuality` findings for `check`.
pub fn search_quality_findings(root: &Path, config: &Config) -> Vec<Finding> {
    let Ok(topology) = svelo_services::analyze_services(root) else {
        return Vec::new();
    };
    findings_from_topology(&topology, &config.search_quality)
}

/// Converts search quality findings of an already-scanned `topology` into engine `Finding`s.
pub fn findings_from_topology(
    topology: &ServiceTopology,
    cfg: &SearchQualityConfig,
) -> Vec<Finding> {
    let quality = svelo_search::search_quality(topology, cfg);
    quality
        .findings
        .iter()
        .map(|f| to_finding(f, cfg))
        .collect()
}

/// Measures Elasticsearch/OpenSearch KPIs on demand for MCP `review_kpis(measure_search=true)`.
pub fn measure_search_kpis(root: &Path, config: &Config) -> Result<Vec<SearchKpi>, SveloError> {
    let topology = svelo_services::analyze_services(root)?;
    let quality = svelo_search::search_quality(&topology, &config.search_quality);
    Ok(quality.kpis)
}

/// Builds `EvidenceSource::SearchDefinitions` snapshot for ISO 25010 quality goals (ADR 0003).
pub(crate) fn quality_goal_evidence(
    root: &Path,
    config: &Config,
) -> (String, Vec<GoalKpi>, Vec<GoalAdvisory>) {
    let Ok(topology) = svelo_services::analyze_services(root) else {
        return ("absent".into(), Vec::new(), Vec::new());
    };
    if topology.elasticsearch.artifacts.is_empty() {
        return ("absent".into(), Vec::new(), Vec::new());
    }
    let quality = svelo_search::search_quality(&topology, &config.search_quality);
    let kpis = quality
        .kpis
        .iter()
        .map(|k| GoalKpi {
            name: match &k.subject {
                Some(s) => format!("{}.{s}", k.id),
                None => k.id.clone(),
            },
            value: k.value,
        })
        .collect();
    let advisories = quality
        .findings
        .iter()
        .map(|f| GoalAdvisory {
            id: finding_id(f),
            package: f.subject.clone(),
            severity: severity_str(severity_of(&f.rule, &config.search_quality)).into(),
        })
        .collect();
    ("ready".into(), kpis, advisories)
}

pub(crate) fn finding_id(f: &SearchQualityFinding) -> String {
    if f.scope.is_empty() {
        format!("es-{}:{}", f.rule, f.subject)
    } else {
        format!("es-{}:{}/{}", f.rule, f.scope, f.subject)
    }
}

pub(crate) fn severity_of(rule: &str, cfg: &SearchQualityConfig) -> Severity {
    if cfg.errors.iter().any(|e| e == rule) {
        return Severity::Error;
    }
    search_rule(rule)
        .and_then(|r| r.severity)
        .unwrap_or(Severity::Info)
}

pub(crate) fn severity_str(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

pub(crate) fn format_message(f: &SearchQualityFinding) -> String {
    if f.diff.is_empty() {
        f.message.clone()
    } else {
        format!("{} [{}]", f.message, f.diff.join("; "))
    }
}

fn to_finding(f: &SearchQualityFinding, cfg: &SearchQualityConfig) -> Finding {
    let evidence = f
        .evidence
        .iter()
        .map(|e| Ref {
            file: e.file.clone(),
            line: e.line.unwrap_or(0),
            raw: if e.pointer.is_empty() {
                e.file.clone()
            } else {
                format!("{}: {}", e.file, e.pointer)
            },
        })
        .collect();
    Finding {
        kind: FindingKind::SearchQuality,
        id: finding_id(f),
        severity: severity_of(&f.rule, cfg),
        nodes: Vec::new(),
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
        evidence,
        message: Some(format_message(f)),
    }
}
