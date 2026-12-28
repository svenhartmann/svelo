//! Path sanitization and HTML report section builders (contracts, scans,
//! evidence gaps) for the offline shareable HTML report.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use svelo_core::{
    CanonicalPath, FindingKind, GitStatus, Graph, Report, ReviewReport, ServiceEvidence,
    ServiceTopology,
};
use svelo_report::{
    HtmlContractChange, HtmlContractsInput, HtmlEvidenceGap, HtmlGraphqlLink, HtmlGraphqlSummary,
    HtmlOpenApiSummary, HtmlQualityFinding, HtmlQualityScan, HtmlScans, HtmlSecurityConfigFinding,
    HtmlSecurityScan, HtmlSecurityVuln,
};
use svelo_services::GraphqlReport;

use crate::api_contracts::{ApiContract, read_api_contracts};
use crate::effective::AnalysisRun;
use crate::quality_findings::{QualityReport, read_quality_findings};
use crate::security::{SecurityReport, read_security};

/// Strips raw and canonical workspace root prefixes from report strings so
/// exported HTML never leaks local host directory paths.
pub(super) struct PathSanitizer {
    prefixes: Vec<String>,
}

impl PathSanitizer {
    pub(super) fn new(root: &Path) -> Self {
        let mut set = BTreeSet::new();
        for candidate in [Some(root.to_path_buf()), root.canonical().ok()]
            .into_iter()
            .flatten()
        {
            let raw = candidate.to_string_lossy().into_owned();
            if !raw.is_empty() {
                let trimmed = raw.trim_end_matches(['/', '\\']).to_string();
                if !trimmed.is_empty() {
                    set.insert(format!("{trimmed}/"));
                    set.insert(format!("{trimmed}\\"));
                    set.insert(trimmed);
                }
            }
        }
        let mut prefixes: Vec<String> = set.into_iter().collect();
        prefixes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        Self { prefixes }
    }

    pub(super) fn clean(&self, text: &str) -> String {
        let mut out = text.to_string();
        for prefix in &self.prefixes {
            if out.contains(prefix) {
                out = out.replace(prefix, "");
            }
        }
        out.trim_start_matches('/').to_string()
    }

    pub(super) fn clean_vec(&self, items: Vec<String>) -> Vec<String> {
        items.into_iter().map(|s| self.clean(&s)).collect()
    }
}

pub(super) struct RawScans {
    quality: QualityReport,
    security: SecurityReport,
}

pub(super) fn sanitize_graph(view: &Graph, sanitizer: &PathSanitizer) -> Graph {
    let mut copy = view.clone();
    copy.root = String::new();
    for edge in &mut copy.edges {
        for r in &mut edge.refs {
            r.file = sanitizer.clean(&r.file);
        }
    }
    copy
}

pub(super) fn sanitize_report(report: &Report, sanitizer: &PathSanitizer) -> Report {
    let mut copy = report.clone();
    for finding in &mut copy.findings {
        finding.message = finding.message.as_ref().map(|m| sanitizer.clean(m));
        for r in &mut finding.evidence {
            r.file = sanitizer.clean(&r.file);
        }
    }
    if let Some(kpis) = &mut copy.review_kpis {
        for sdp in &mut kpis.sdp_violations {
            sdp.evidence = sdp.evidence.iter().map(|e| sanitizer.clean(e)).collect();
        }
        for leak in &mut kpis.leaks {
            leak.from_file = sanitizer.clean(&leak.from_file);
            leak.in_file = sanitizer.clean(&leak.in_file);
            leak.evidence = leak.evidence.iter().map(|e| sanitizer.clean(e)).collect();
        }
        for gap in &mut kpis.risk_gaps {
            gap.path = sanitizer.clean(&gap.path);
        }
    }
    copy
}

pub(super) fn sanitize_topology(
    mut topo: ServiceTopology,
    sanitizer: &PathSanitizer,
) -> ServiceTopology {
    topo.root = String::new();
    for s in &mut topo.services {
        s.compose_file = sanitizer.clean(&s.compose_file);
    }
    for p in &mut topo.projects {
        p.path = sanitizer.clean(&p.path);
        p.manifest = sanitizer.clean(&p.manifest);
    }
    for d in &mut topo.dependencies {
        sanitize_service_evidence(&mut d.evidence, sanitizer);
    }
    for sc in &mut topo.self_calls {
        sanitize_service_evidence(&mut sc.evidence, sanitizer);
    }
    for ds in &mut topo.datastores.nodes {
        sanitize_service_evidence(&mut ds.evidence, sanitizer);
    }
    for u in &mut topo.datastores.usages {
        sanitize_service_evidence(&mut u.evidence, sanitizer);
    }
    for tbl in &mut topo.datastores.tables {
        sanitize_service_evidence(&mut tbl.evidence, sanitizer);
    }
    for diag in &mut topo.diagnostics {
        diag.file = sanitizer.clean(&diag.file);
        diag.message = sanitizer.clean(&diag.message);
    }
    topo
}

pub(super) fn sanitize_service_evidence(items: &mut [ServiceEvidence], sanitizer: &PathSanitizer) {
    for ev in items {
        ev.file = sanitizer.clean(&ev.file);
        ev.description = sanitizer.clean(&ev.description);
    }
}

pub(super) fn gather_contracts(
    root: &Path,
    topo: &ServiceTopology,
    sanitizer: &PathSanitizer,
) -> HtmlContractsInput {
    let report = read_api_contracts(root, topo);
    let openapi = report
        .contracts
        .iter()
        .map(|c| map_openapi(c, sanitizer))
        .collect();
    let graphql = report.graphql.as_ref().map(|g| map_graphql(g, sanitizer));
    HtmlContractsInput {
        openapi,
        graphql,
        data_contracts: Vec::new(),
    }
}

fn map_openapi(c: &ApiContract, sanitizer: &PathSanitizer) -> HtmlOpenApiSummary {
    let mut consumers: BTreeSet<String> = c.usages.iter().map(|u| u.consumer.clone()).collect();
    consumers.extend(c.configured_callers.iter().cloned());
    let breaking_changes = c
        .changes
        .iter()
        .filter(|ch| ch.severity.eq_ignore_ascii_case("breaking"))
        .count();
    let changes = c
        .changes
        .iter()
        .map(|ch| HtmlContractChange {
            operation: ch.operation.clone(),
            kind: ch.kind.clone(),
            severity: ch.severity.clone(),
            message: sanitizer.clean(&ch.message),
            consumers: ch.consumers.clone(),
        })
        .collect();
    HtmlOpenApiSummary {
        provider: c.provider.clone(),
        source_path: sanitizer.clean(&c.source_path),
        openapi: c.openapi.clone(),
        operations: c.operations.len(),
        consumers: consumers.into_iter().collect(),
        breaking_changes,
        comparison_status: c.comparison_status.clone(),
        changes,
    }
}

fn map_graphql(g: &GraphqlReport, sanitizer: &PathSanitizer) -> HtmlGraphqlSummary {
    HtmlGraphqlSummary {
        status: g.status.clone(),
        schemas: g.schemas.len(),
        operations: g.schemas.iter().map(|s| s.operations.len()).sum(),
        links: g
            .links
            .iter()
            .map(|l| HtmlGraphqlLink {
                consumer: l.consumer.clone(),
                provider: l.provider.clone(),
                operation: l.operation.clone(),
                file: sanitizer.clean(&l.file),
                line: l.line,
            })
            .collect(),
        unresolved: g.unresolved.len(),
        breaking_changes: g
            .changes
            .iter()
            .filter(|ch| ch.severity.eq_ignore_ascii_case("breaking"))
            .count(),
        changes: g
            .changes
            .iter()
            .map(|ch| HtmlContractChange {
                operation: ch.operation.clone(),
                kind: ch.kind.clone(),
                severity: ch.severity.clone(),
                message: sanitizer.clean(&ch.message),
                consumers: ch.consumers.clone(),
            })
            .collect(),
    }
}

pub(super) fn gather_scans(root: &Path, run: &AnalysisRun) -> RawScans {
    let quality = read_quality_findings(root, &run.config, (&run.graph, &run.source_names));
    let security = read_security(root, &run.config);
    RawScans { quality, security }
}

pub(super) fn build_scans(raw: &RawScans, sanitizer: &PathSanitizer) -> HtmlScans {
    let quality = &raw.quality;
    let security = &raw.security;
    let quality_scan = (quality.status != "not_imported").then(|| {
        let open = quality.findings.iter().filter(|f| !f.suppressed).count();
        let total = quality.findings.len();
        HtmlQualityScan {
            status: quality.status.clone(),
            tools: quality.tools.clone(),
            total,
            open,
            suppressed: total.saturating_sub(open),
            findings: quality
                .findings
                .iter()
                .map(|f| HtmlQualityFinding {
                    id: f.id.clone(),
                    tool: f.tool.clone(),
                    rule_id: f.rule_id.clone(),
                    level: f.level.clone(),
                    message: sanitizer.clean(&f.message),
                    path: f.path.as_ref().map(|p| sanitizer.clean(p)),
                    line: f.line,
                    suppressed: f.suppressed,
                })
                .collect(),
            diagnostics: quality
                .diagnostics
                .iter()
                .map(|d| sanitizer.clean(d))
                .collect(),
        }
    });
    let has_security = security.status != "not_scanned" || !security.configuration.is_empty();
    let security_scan = has_security.then(|| build_security_scan(security, sanitizer));
    HtmlScans {
        quality: quality_scan,
        security: security_scan,
    }
}

fn build_security_scan(security: &SecurityReport, sanitizer: &PathSanitizer) -> HtmlSecurityScan {
    let mut by_severity = BTreeMap::new();
    for finding in &security.findings {
        *by_severity
            .entry(finding.severity.to_uppercase())
            .or_insert(0) += 1;
    }
    HtmlSecurityScan {
        status: security.status.clone(),
        scanner: security.scanner.clone(),
        scanner_version: security.scanner_version.clone(),
        scanned_at: security.scanned_at.clone(),
        packages_scanned: security.packages_scanned,
        by_severity,
        vulnerabilities: security
            .findings
            .iter()
            .map(|f| HtmlSecurityVuln {
                id: f.id.clone(),
                package: f.package.clone(),
                installed_version: f.installed_version.clone(),
                fixed_version: f.fixed_version.clone(),
                ecosystem: f.ecosystem.clone(),
                severity: f.severity.clone(),
                title: sanitizer.clean(&f.title),
                targets: f.targets.iter().map(|t| sanitizer.clean(t)).collect(),
            })
            .collect(),
        configuration: security
            .configuration
            .iter()
            .map(|c| HtmlSecurityConfigFinding {
                rule: c.rule.clone(),
                severity: c.severity.clone(),
                file: sanitizer.clean(&c.file),
                line: c.line,
                key: c.key.clone(),
                engine: c.engine.clone(),
            })
            .collect(),
        diagnostics: security
            .diagnostics
            .iter()
            .map(|d| sanitizer.clean(d))
            .collect(),
    }
}

pub(super) fn collect_evidence_gaps(
    report: &Report,
    revision: Option<&str>,
    review: Option<&ReviewReport>,
    services: Option<&ServiceTopology>,
    raw: &RawScans,
) -> Vec<HtmlEvidenceGap> {
    let mut gaps = Vec::new();
    let sem_status = report
        .semantic
        .as_ref()
        .map_or("import_only", |s| s.status.as_str());
    if sem_status != "ready" {
        gaps.push(gap(
            "import_only",
            "info",
            "coverage",
            format!(
                "Semantic dependency coverage is `{sem_status}`; runtime wiring is not covered."
            ),
        ));
    }
    if revision.is_none() || review.is_none_or(|r| r.git.status == GitStatus::Unavailable) {
        gaps.push(gap(
            "no_git_history",
            "info",
            "coverage",
            "Git history is unavailable; churn scores and commit provenance are omitted.",
        ));
    }
    if let Some(msg) = zones_gap_message(report) {
        gaps.push(gap("unmeasured_zones", "info", "coverage", msg));
    }
    if has_incomplete_cycle_sampling(report) {
        gaps.push(gap(
            "cycle_sampling_incomplete",
            "warning",
            "sampling",
            "Cycle sampling is root-limited (complete=false); cuts cover sampled cycles only.",
        ));
    }
    if raw.quality.status == "not_imported" {
        gaps.push(gap(
            "quality_not_imported",
            "info",
            "scan",
            "No SARIF quality report imported; code quality findings are not measured.",
        ));
    }
    if raw.security.status == "not_scanned" {
        gaps.push(gap(
            "security_not_scanned",
            "info",
            "scan",
            "No Trivy dependency scan imported; dependency CVEs are not measured.",
        ));
    }
    if services.is_some_and(|t| !t.complete) {
        gaps.push(gap(
            "services_incomplete",
            "warning",
            "coverage",
            "Static service topology reader reported incomplete coverage; check diagnostics.",
        ));
    }
    gaps
}

fn zones_gap_message(report: &Report) -> Option<String> {
    match report.review_kpis.as_ref().and_then(|k| k.zones.as_ref()) {
        None => Some("Martin A/I zones were not measured for this project.".to_string()),
        Some(z) if z.unmeasured > 0 => Some(format!(
            "{} module boundaries lack abstraction measurements and were left unmeasured.",
            z.unmeasured
        )),
        Some(_) => None,
    }
}

fn has_incomplete_cycle_sampling(report: &Report) -> bool {
    report
        .findings
        .iter()
        .any(|f| f.kind == FindingKind::Cycle && f.sampling.as_ref().is_some_and(|s| !s.complete))
}

fn gap(code: &str, severity: &str, category: &str, message: impl Into<String>) -> HtmlEvidenceGap {
    HtmlEvidenceGap {
        code: code.to_string(),
        severity: severity.to_string(),
        category: category.to_string(),
        message: message.into(),
    }
}
