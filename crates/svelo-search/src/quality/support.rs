//! Shared helpers for `quality/*` submodules (kept in a leaf module so `quality.rs` has no
//! file cycle with its submodules).
use svelo_core::{SearchArtifact, SearchKpi, SearchQualityFinding, ServiceEvidence};

#[derive(Default)]
pub(crate) struct Part {
    pub(crate) findings: Vec<SearchQualityFinding>,
    pub(crate) kpis: Vec<SearchKpi>,
}

pub(crate) fn subject_of(a: &SearchArtifact) -> String {
    a.name.clone().unwrap_or_else(|| a.address.clone())
}

pub(crate) fn is_detail_kind(kind: &str) -> bool {
    matches!(kind, "index" | "index_template" | "component_template")
}

pub(crate) fn finding(
    rule: &str,
    scope: String,
    subject: String,
    message: String,
    evidence: Vec<ServiceEvidence>,
) -> SearchQualityFinding {
    SearchQualityFinding {
        rule: rule.into(),
        scope,
        subject,
        message,
        evidence,
        services: Vec::new(),
        diff: Vec::new(),
    }
}

pub(crate) fn kpi(
    id: &str,
    subject: Option<String>,
    value: f64,
    ratio: Option<(f64, f64)>,
) -> SearchKpi {
    SearchKpi {
        id: id.into(),
        subject,
        value,
        numerator: ratio.map(|(n, _)| n),
        denominator: ratio.map(|(_, d)| d),
    }
}
