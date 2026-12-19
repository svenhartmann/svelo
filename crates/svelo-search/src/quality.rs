//! Elasticsearch & OpenSearch setup quality rules and KPIs (spec: `.scratch/es-quality/spec.md`)
//! plus Elastic Cloud Serverless compatibility rules. Pure over `ServiceTopology` and
//! `SearchQualityConfig`; every emitted finding id is validated against `SEARCH_RULES`.
mod analysis;
mod coupling;
mod declared;
mod drift;
mod lifecycle;
mod mapping;
mod routing;
mod serverless;
mod support;

use svelo_core::{SearchQuality, SearchQualityConfig, ServiceTopology};

/// Evaluates every enabled Elasticsearch/OpenSearch/Serverless quality rule and KPI.
pub fn search_quality(topology: &ServiceTopology, cfg: &SearchQualityConfig) -> SearchQuality {
    let m = &topology.elasticsearch;
    let diags = &topology.diagnostics;
    let parts = [
        mapping::run(m, diags, cfg),
        analysis::run(m, diags, cfg),
        drift::run(m, diags, cfg),
        lifecycle::run(m, diags, cfg),
        routing::run(m, diags, cfg),
        coupling::run(m, diags, cfg),
        declared::run(m, diags, cfg),
        serverless::run(m, diags, cfg),
    ];
    let mut findings = Vec::new();
    let mut kpis = Vec::new();
    for p in parts {
        findings.extend(
            p.findings
                .into_iter()
                .filter(|f| !cfg.disabled.iter().any(|d| d == &f.rule)),
        );
        kpis.extend(p.kpis);
    }
    findings.sort();
    kpis.sort_by(|a, b| (&a.id, &a.subject).cmp(&(&b.id, &b.subject)));
    SearchQuality { findings, kpis }
}
