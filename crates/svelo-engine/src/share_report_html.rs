//! Deterministic offline HTML report assembler (`svelo report --format html`,
//! Desktop File → Export → Interactive HTML report…, ADR 0030).
//!
//! Gathers all local analysis artefacts (`run.view`, DSM layout, SCCs, review
//! priorities, service topology, contracts, quality/security scans, structured
//! evidence gaps), strips accidental local root prefixes, and hands the
//! normalized view to [`svelo_report::render_html_report`]. Never invokes
//! `SystemTime::now()` or any network call.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;

use svelo_analysis::{analyze_review, compute_metrics, dsm_layout, find_sccs};
use svelo_core::{
    CallAnalysis, CanonicalPath, Cut, DeadCodeReport, DocLang, FindingKind, GitStatus, Graph,
    HotspotProfilesReport, LoopDepthReport, Report, ReviewReport, ReviewSources,
    ServiceCouplingReport, ServiceTopology, ServicesConfig, SveloError, aggregate,
};
use svelo_report::{
    HtmlContractChange, HtmlContractsInput, HtmlEvidenceGap, HtmlGraphqlLink, HtmlGraphqlSummary,
    HtmlOpenApiSummary, HtmlQualityFinding, HtmlQualityScan, HtmlReportInput, HtmlScans,
    HtmlSecurityConfigFinding, HtmlSecurityScan, HtmlSecurityVuln, render_html_report,
};

use crate::api_contracts::{ApiContractReport, read_api_contracts};
use crate::effective::AnalysisRun;
use crate::quality_findings::{QualityReport, read_quality_findings};
use crate::security::{SecurityReport, read_security};

/// Assemble and render the self-contained interactive HTML report for `run`.
pub fn share_report_html(
    root: &Path,
    run: &AnalysisRun,
    initial_lang: DocLang,
) -> Result<String, SveloError> {
    let sanitizer = PathSanitizer::new(root);
    let view = sanitize_graph(&run.view, &sanitizer);
    let report = sanitize_report(&run.report, &sanitizer);
    let (dsm_order, cyclic_set) = dsm_layout(&view);
    let cyclic_edges: BTreeSet<_> = cyclic_set.into_iter().collect();
    let sccs: Vec<_> = find_sccs(&view)
        .into_iter()
        .map(|s| (s.id, s.node_ids))
        .collect();
    let gathered = DeepBundle::gather(root, run, &view, &sanitizer);
    let revision = crate::snapshot::git_sha(root);
    let commit_date = git_commit_date(root);
    let evidence_gaps = collect_evidence_gaps(
        &report,
        revision.as_deref(),
        gathered.review.as_ref(),
        gathered.services.as_ref(),
        &gathered.quality,
        &gathered.security,
    );
    let project = project_basename(root);
    let scope = format!(
        "source roots {}, modules at depth {}",
        run.config.project.source_roots.join(", "),
        run.config.modules.depth
    );
    let input = HtmlReportInput {
        project: &project,
        revision: revision.as_deref(),
        commit_date: commit_date.as_deref(),
        scope: &scope,
        initial_lang,
        view: &view,
        report: &report,
        dsm_order: &dsm_order,
        cyclic_edges: &cyclic_edges,
        sccs: &sccs,
        review: gathered.review.as_ref(),
        services: gathered.services.as_ref(),
        contracts: gathered.contracts.as_ref(),
        scans: build_scans(&gathered.quality, &gathered.security, &sanitizer),
        evidence_gaps: &evidence_gaps,
        hotspot_profiles: gathered.hotspot_profiles.as_ref(),
        loop_depth: gathered.loop_depth.as_ref(),
        dead_code: gathered.dead_code.as_ref(),
        service_coupling: gathered.service_coupling.as_ref(),
    };
    Ok(render_html_report(&input))
}

/// Deterministic ISO-8601 commit timestamp (`git show -s --format=%cI HEAD`),
/// or `None` outside a Git repository. Never reads wall-clock time.
fn git_commit_date(root: &Path) -> Option<String> {
    let output = crate::git_cmd::git(root)
        .args(["show", "-s", "--format=%cI", "HEAD"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let date = String::from_utf8(output.stdout).ok()?;
    let trimmed = date.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn project_basename(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "project".to_string())
}

fn collect_review(
    run: &AnalysisRun,
    view: &Graph,
    sources: &ReviewSources,
    sanitizer: &PathSanitizer,
) -> Option<ReviewReport> {
    let mut review =
        analyze_review(&run.graph, view, sources, &run.config.review.entry_points).ok()?;
    review.git.message = review.git.message.map(|m| sanitizer.clean(&m));
    review.limitations = review
        .limitations
        .into_iter()
        .map(|l| sanitizer.clean(&l))
        .collect();
    Some(review)
}

struct DeepBundle {
    review: Option<ReviewReport>,
    services: Option<ServiceTopology>,
    contracts: Option<HtmlContractsInput>,
    quality: QualityReport,
    security: SecurityReport,
    hotspot_profiles: Option<HotspotProfilesReport>,
    loop_depth: Option<LoopDepthReport>,
    dead_code: Option<DeadCodeReport>,
    service_coupling: Option<ServiceCouplingReport>,
}

impl DeepBundle {
    fn gather(root: &Path, run: &AnalysisRun, view: &Graph, sanitizer: &PathSanitizer) -> Self {
        let review_sources = crate::review_sources::collect_review_sources(
            root,
            &run.config,
            (&run.graph, &run.source_names),
            &run.config.review.git_since,
        )
        .ok();
        let review = review_sources
            .as_ref()
            .and_then(|s| collect_review(run, view, s, sanitizer));
        let services = svelo_services::analyze_services_with_config(
            root,
            &run.config.services,
            Some(&run.graph),
        )
        .ok()
        .map(|t| sanitize_topology(t, sanitizer));
        let contracts = services
            .as_ref()
            .map(|t| build_contracts(&read_api_contracts(root, t), sanitizer));
        let quality = read_quality_findings(root, &run.config, (&run.graph, &run.source_names));
        let security = read_security(root, &run.config);
        let calls = svelo_semantic::analyze_calls(root, &run.config);
        let calls_ref = Self::calls_active(&calls).then_some(&calls);
        let hotspot_profiles = review_sources
            .as_ref()
            .filter(|s| !s.files.is_empty())
            .map(|s| Self::build_hotspots(root, run, s, calls_ref, sanitizer));
        let loop_depth = calls_ref.map(|c| Self::build_loops(c, services.as_ref(), sanitizer));
        let dead_code = calls_ref.and_then(|c| Self::build_dead_code(root, run, c, sanitizer));
        let service_coupling = services
            .as_ref()
            .filter(|t| Self::has_service_context(t, &run.config.services))
            .and_then(|t| Self::build_coupling(root, run, t, calls_ref, sanitizer));
        Self {
            review,
            services,
            contracts,
            quality,
            security,
            hotspot_profiles,
            loop_depth,
            dead_code,
            service_coupling,
        }
    }

    fn calls_active(calls: &CallAnalysis) -> bool {
        !calls.classes.is_empty()
            || !calls.methods.is_empty()
            || !calls.analyzers.is_empty()
            || calls.status == "unavailable"
    }

    fn has_service_context(topo: &ServiceTopology, cfg: &ServicesConfig) -> bool {
        !topo.services.is_empty()
            || !topo.projects.is_empty()
            || !topo.dependencies.is_empty()
            || !topo.self_calls.is_empty()
            || !topo.datastores.shared.is_empty()
            || !cfg.is_empty()
    }

    fn build_hotspots(
        root: &Path,
        run: &AnalysisRun,
        sources: &ReviewSources,
        calls: Option<&CallAnalysis>,
        sanitizer: &PathSanitizer,
    ) -> HotspotProfilesReport {
        let knowledge = if sources.git.status == GitStatus::Available {
            crate::knowledge_metrics::knowledge_metrics(
                root,
                &run.config,
                (&run.graph, &run.source_names),
            )
            .unwrap_or_else(|_| Self::empty_knowledge(&run.config.review.git_since))
        } else {
            Self::empty_knowledge(&run.config.review.git_since)
        };
        let file_view = aggregate(&run.graph, &Cut::at_depth(&run.graph, usize::MAX));
        let file_sccs = find_sccs(&file_view);
        let file_metrics = compute_metrics(&file_view, &file_sccs);
        let code = calls.map(svelo_semantic::code_metrics::code_metrics);
        let thresholds = run
            .config
            .review
            .hotspot_thresholds
            .clone()
            .unwrap_or_default();
        let report = crate::hotspot_profiles::analyze_hotspot_profiles_with_graph(
            &run.graph,
            sources,
            &knowledge,
            &file_metrics,
            code.as_ref(),
            &thresholds,
        );
        sanitizer.sanitize_hotspots(report)
    }

    fn empty_knowledge(since: &str) -> crate::knowledge_metrics::KnowledgeReport {
        crate::knowledge_metrics::KnowledgeReport {
            definition: String::new(),
            status: "unavailable".into(),
            since: since.to_string(),
            commits: 0,
            files: Vec::new(),
            packages: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn build_loops(
        calls: &CallAnalysis,
        services: Option<&ServiceTopology>,
        sanitizer: &PathSanitizer,
    ) -> LoopDepthReport {
        let empty = ServiceTopology::default();
        let topo = services.unwrap_or(&empty);
        let report = crate::loop_depth::analyze_loops_and_n_plus_one_with_inputs(calls, topo);
        sanitizer.sanitize_loop_depth(report)
    }

    fn build_dead_code(
        root: &Path,
        run: &AnalysisRun,
        calls: &CallAnalysis,
        sanitizer: &PathSanitizer,
    ) -> Option<DeadCodeReport> {
        let report =
            crate::dead_code::analyze_dead_code_with_calls(root, &run.config, calls).ok()?;
        Some(sanitizer.sanitize_dead_code(report))
    }

    fn build_coupling(
        root: &Path,
        run: &AnalysisRun,
        topo: &ServiceTopology,
        calls: Option<&CallAnalysis>,
        sanitizer: &PathSanitizer,
    ) -> Option<ServiceCouplingReport> {
        let report = crate::service_coupling::analyze_service_coupling_with_inputs(
            root,
            &run.config,
            &run.graph,
            topo,
            calls,
        )
        .ok()?;
        Some(sanitizer.sanitize_service_coupling(report))
    }
}

struct PathSanitizer {
    prefixes: Vec<String>,
}

impl PathSanitizer {
    fn new(root: &Path) -> Self {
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

    fn clean(&self, text: &str) -> String {
        let mut out = text.to_string();
        for prefix in &self.prefixes {
            if out.contains(prefix) {
                out = out.replace(prefix, "");
            }
        }
        out.trim_start_matches('/').to_string()
    }

    fn clean_vec(&self, items: Vec<String>) -> Vec<String> {
        items.into_iter().map(|s| self.clean(&s)).collect()
    }

    fn sanitize_hotspots(&self, mut report: HotspotProfilesReport) -> HotspotProfilesReport {
        for p in &mut report.profiles {
            p.node = self.clean(&p.node);
            p.reasons = self.clean_vec(std::mem::take(&mut p.reasons));
        }
        report.limitations = self.clean_vec(report.limitations);
        report
    }

    fn sanitize_loop_depth(&self, mut report: LoopDepthReport) -> LoopDepthReport {
        for m in &mut report.nested_loop_hotspots {
            m.method_id = self.clean(&m.method_id);
            m.class_id = self.clean(&m.class_id);
            m.file = self.clean(&m.file);
            for step in &mut m.call_chain {
                step.from_method = self.clean(&step.from_method);
                step.to_method = self.clean(&step.to_method);
                step.file = self.clean(&step.file);
            }
        }
        for c in &mut report.n_plus_one_candidates {
            c.method_id = self.clean(&c.method_id);
            c.file = self.clean(&c.file);
            c.target = self.clean(&c.target);
            c.reason = self.clean(&c.reason);
            for step in &mut c.call_chain {
                step.from_method = self.clean(&step.from_method);
                step.to_method = self.clean(&step.to_method);
                step.file = self.clean(&step.file);
            }
        }
        for cov in &mut report.language_coverage {
            cov.reason = self.clean(&cov.reason);
        }
        report.limitations = self.clean_vec(report.limitations);
        report
    }

    fn sanitize_dead_code(&self, mut report: DeadCodeReport) -> DeadCodeReport {
        for sym in report
            .internal_unreferenced
            .iter_mut()
            .chain(report.exported_unreferenced.iter_mut())
        {
            sym.symbol_id = self.clean(&sym.symbol_id);
            sym.file = self.clean(&sym.file);
            sym.module = self.clean(&sym.module);
            sym.reason = self.clean(&sym.reason);
        }
        for cov in &mut report.language_coverage {
            cov.reason = self.clean(&cov.reason);
        }
        report.limitations = self.clean_vec(report.limitations);
        report
    }

    fn sanitize_service_coupling(
        &self,
        mut report: ServiceCouplingReport,
    ) -> ServiceCouplingReport {
        for sc in &mut report.self_calls {
            sanitize_service_evidence(&mut sc.evidence, self);
        }
        for pair in &mut report.pairs {
            for st in &mut pair.shared_types {
                st.file = self.clean(&st.file);
            }
        }
        report.attributed_shared_libraries = self.clean_vec(report.attributed_shared_libraries);
        report.limitations = self.clean_vec(report.limitations);
        report
    }
}

fn sanitize_graph(view: &Graph, sanitizer: &PathSanitizer) -> Graph {
    let mut copy = view.clone();
    copy.root = String::new();
    for edge in &mut copy.edges {
        for r in &mut edge.refs {
            r.file = sanitizer.clean(&r.file);
        }
    }
    copy
}

fn sanitize_report(report: &Report, sanitizer: &PathSanitizer) -> Report {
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

fn sanitize_topology(mut topo: ServiceTopology, sanitizer: &PathSanitizer) -> ServiceTopology {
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

fn sanitize_service_evidence(items: &mut [svelo_core::ServiceEvidence], sanitizer: &PathSanitizer) {
    for ev in items {
        ev.file = sanitizer.clean(&ev.file);
        ev.description = sanitizer.clean(&ev.description);
    }
}

fn build_contracts(report: &ApiContractReport, sanitizer: &PathSanitizer) -> HtmlContractsInput {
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

fn map_openapi(
    c: &crate::api_contracts::ApiContract,
    sanitizer: &PathSanitizer,
) -> HtmlOpenApiSummary {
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

fn map_graphql(g: &svelo_services::GraphqlReport, sanitizer: &PathSanitizer) -> HtmlGraphqlSummary {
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

fn build_scans(
    quality: &QualityReport,
    security: &SecurityReport,
    sanitizer: &PathSanitizer,
) -> HtmlScans {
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

fn collect_evidence_gaps(
    report: &Report,
    revision: Option<&str>,
    review: Option<&ReviewReport>,
    services: Option<&ServiceTopology>,
    quality: &QualityReport,
    security: &SecurityReport,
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
    if quality.status == "not_imported" {
        gaps.push(gap(
            "quality_not_imported",
            "info",
            "scan",
            "No SARIF quality report imported; code quality findings are not measured.",
        ));
    }
    if security.status == "not_scanned" {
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

#[cfg(test)]
mod decoupling_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::{
        Config, CycleSampling, Edge, Finding, Leak, Node, NodeId, NodeKind, Ref, ReviewKpis,
        SdpViolation, Severity, Status, Summary,
    };
    use svelo_report::HtmlReportPayload;
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    fn make_adversarial_run(root: &Path, modules: u32, edges_per_mod: u32) -> AnalysisRun {
        let root_str = root.to_string_lossy();
        let mut nodes = Vec::with_capacity(modules as usize);
        let mut edges = Vec::with_capacity((modules * edges_per_mod) as usize);
        for m in 0..modules {
            let suffix = if m == 0 {
                "</script><script>alert(1)</script><!--äöüß€🦀-->"
            } else {
                "ä€🦀"
            };
            nodes.push(Node {
                id: NodeId(m),
                name: format!("pkg/mod_{m:03}_{suffix}"),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            });
            for step in 1..=edges_per_mod {
                let to = (m + step) % modules;
                if to != m {
                    edges.push(Edge {
                        from: NodeId(m),
                        to: NodeId(to),
                        refs: vec![Ref {
                            file: format!("{root_str}/src/mod_{m:03}_ä€🦀.rs"),
                            line: step,
                            raw: "use crate::x; // <!-- & &#58; \r\n\u{2028}\u{2029}".into(),
                        }],
                        count: Some(1),
                    });
                }
            }
        }
        let evil = format!(
            "{root_str}/leak_ä€🦀.rs </script><script>x</script><!--\r\n\u{0085}\u{2028}\u{2029}\x00\x1b\x7f&&#58;javascript:alert(1)"
        );
        let view = Graph {
            schema_version: 1,
            root: root_str.into_owned(),
            nodes: nodes.clone(),
            edges,
            semantic: None,
            review_kpis: None,
        };
        let graph = Graph {
            schema_version: 1,
            root: String::new(),
            nodes,
            edges: Vec::new(),
            semantic: None,
            review_kpis: None,
        };
        let report = Report {
            schema_version: 1,
            summary: Summary {
                nodes: modules,
                edges: view.edges.len() as u32,
                sccs: 1,
                largest_scc: modules,
                layer_violations: 0,
                status: Status::Fail,
                ccd: u64::from(modules) * 2,
                acd: 2.0,
                nccd: 1.0,
            },
            config: BTreeMap::new(),
            findings: vec![Finding {
                kind: FindingKind::Cycle,
                id: "scc-0".into(),
                severity: Severity::Error,
                message: Some(evil.clone()),
                evidence: vec![Ref {
                    file: evil.clone(),
                    line: 7,
                    raw: evil.clone(),
                }],
                nodes: vec!["pkg/mod_000".into()],
                edge_count: 1,
                cycles_sampled: 1,
                sampling: Some(CycleSampling {
                    searched_from: None,
                    explored_edges: 1,
                    edge_budget: 1,
                    budget_exhausted: true,
                    length_limited: false,
                    cycle_limit_reached: false,
                    root_search_complete: false,
                    complete: false,
                }),
                suggested_cuts: Vec::new(),
            }],
            metrics: BTreeMap::new(),
            semantic: None,
            review_kpis: Some(ReviewKpis {
                sdp_violations: vec![SdpViolation {
                    from: "a".into(),
                    to: "b".into(),
                    i_from: Some(0.1),
                    i_to: Some(0.9),
                    evidence: vec![evil.clone()],
                }],
                leaks: vec![Leak {
                    from_file: evil.clone(),
                    symbol: "secret".into(),
                    in_file: evil,
                    evidence: vec![format!("{}/ev.rs:1", root.to_string_lossy())],
                }],
                ..ReviewKpis::default()
            }),
        };
        AnalysisRun {
            graph,
            report,
            config: Config::default(),
            view,
            warnings: Vec::new(),
            cache_hit: false,
            source_names: Default::default(),
        }
    }

    // SPEC: R6
    #[test]
    fn share_report_html_characterization_preserves_sanitizing_escaping_and_utf8() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("proj-ä€🦀-<img onerror=1>&<!--");
        std::fs::create_dir_all(&root).expect("mkdir");
        let run = make_adversarial_run(&root, 4, 2);

        let html1 = share_report_html(&root, &run, DocLang::En).expect("html 1");
        let html2 = share_report_html(&root, &run, DocLang::En).expect("html 2");
        assert_eq!(html1, html2, "HTML output must stay byte-identical");
        assert!(html1.len() < 2 * 1024 * 1024, "HTML exceeded 2 MiB budget");
        assert!(html1.contains("script-src 'sha256-"), "missing CSP hash");
        assert!(!html1.contains("http://") && !html1.contains("https://"));

        let raw_root = root.to_string_lossy();
        assert!(!html1.contains(&*raw_root), "raw root leaked into HTML");
        if let Ok(canon) = root.canonical() {
            assert!(
                !html1.contains(&*canon.to_string_lossy()),
                "canonical root leaked into HTML"
            );
        }

        let marker = "<script type=\"application/json\" id=\"svelo-data\">";
        let start = html1.find(marker).expect("data island") + marker.len();
        let end = html1[start..].find("</script>").expect("island end") + start;
        let island = &html1[start..end];
        for bad in [
            "</script>",
            "<script>",
            "<!--",
            "-->",
            "<",
            ">",
            "&",
            "\u{2028}",
            "\u{2029}",
        ] {
            assert!(!island.contains(bad), "unescaped {bad:?} in JSON island");
        }

        let t_start = html1.find("<title>").expect("title") + "<title>".len();
        let t_end = html1[t_start..].find("</title>").expect("title end") + t_start;
        let title = &html1[t_start..t_end];
        assert!(!title.contains("<img") && !title.contains("<!--"));
        assert!(title.contains("&lt;img") && title.contains("&amp;&lt;!--"));

        let payload: HtmlReportPayload =
            serde_json::from_str(island).expect("lossless JSON island parse");
        assert!(payload.meta.project.contains("ä€🦀"));
        let gap_codes: BTreeSet<&str> = payload
            .evidence_gaps
            .iter()
            .map(|g| g.code.as_str())
            .collect();
        for code in [
            "import_only",
            "no_git_history",
            "unmeasured_zones",
            "cycle_sampling_incomplete",
            "quality_not_imported",
            "security_not_scanned",
        ] {
            assert!(gap_codes.contains(code), "missing evidence gap {code}");
        }
    }

    // SPEC: R6
    #[test]
    fn share_report_html_characterization_scales_linearly_across_graph_and_path_axes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("scale-ä€🦀");
        std::fs::create_dir_all(&root).expect("mkdir");

        let small_run = make_adversarial_run(&root, 40, 4);
        let large_run = make_adversarial_run(&root, 160, 4);
        let (small_cpu, large_cpu) = fastest_pair(
            3,
            || {
                let html = share_report_html(&root, &small_run, DocLang::En).expect("small");
                std::hint::black_box(html.len());
            },
            || {
                let html = share_report_html(&root, &large_run, DocLang::En).expect("large");
                std::hint::black_box(html.len());
            },
        );
        assert!(
            small_cpu >= MIN_SMALL_SECS,
            "small CPU {small_cpu}s < floor"
        );
        let graph_ratio = large_cpu / small_cpu;
        assert!(
            graph_ratio < 12.0,
            "4x graph took {graph_ratio:.2}x CPU ({small_cpu:.4}s vs {large_cpu:.4}s)"
        );

        let sanitizer = PathSanitizer::new(&root);
        let seg = format!("{}/seg_ä€🦀/", root.to_string_lossy());
        let short_input = seg.repeat(600);
        let long_input = seg.repeat(1200);
        let (short_cpu, long_cpu) = fastest_pair(
            3,
            || {
                let mut acc = 0usize;
                for _ in 0..80 {
                    acc += sanitizer.clean(&short_input).len();
                }
                std::hint::black_box(acc);
            },
            || {
                let mut acc = 0usize;
                for _ in 0..80 {
                    acc += sanitizer.clean(&long_input).len();
                }
                std::hint::black_box(acc);
            },
        );
        assert!(
            short_cpu >= MIN_SMALL_SECS,
            "short path CPU {short_cpu}s < floor"
        );
        let path_ratio = long_cpu / short_cpu;
        assert!(
            path_ratio < 6.0,
            "2x path length took {path_ratio:.2}x CPU ({short_cpu:.4}s vs {long_cpu:.4}s)"
        );
        let cleaned = sanitizer.clean(&short_input);
        assert!(!cleaned.contains(&*root.to_string_lossy()) && cleaned.contains("ä€🦀"));
    }
}
