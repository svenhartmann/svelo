//! Canonical JSON payload schema and deterministic size-budgeting for the
//! interactive offline HTML report (ADR 0030).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use svelo_core::{
    CycleSampling, DeadCodeLanguageCoverage, DeadCodeReport, DocLang, Finding, FindingKind,
    GitEvidence, Graph, HotspotProfile, HotspotProfilesReport, LanguageLoopCoverage,
    LoopDepthReport, MethodTransitiveLoop, NPlusOneCandidate, NodeId, Ref, Report, ReviewKpis,
    ReviewPriority, ReviewReport, ReviewSummary, ServiceCouplingMetrics, ServiceCouplingReport,
    ServiceCycle, ServiceDiagnostic, ServiceEvidence, ServicePairCoupling, ServiceSelfCall,
    ServiceTopology, Severity, SharedDatastore, SuggestedCut, Summary, UnreferencedSymbol,
};

/// Current JSON payload schema version embedded in `#svelo-data`.
pub const HTML_REPORT_SCHEMA_VERSION: u32 = 1;

/// Size caps keeping the HTML bundle responsive and below 2 MiB even on large
/// repositories (ADR 0030 §5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlBudget {
    pub max_graph_nodes: usize,
    pub max_graph_edges: usize,
    pub max_refs_per_edge: usize,
    pub max_total_refs: usize,
    pub max_dsm_nodes: usize,
    pub max_findings: usize,
    pub max_review_priorities: usize,
    pub max_services_items: usize,
    pub max_tables: usize,
    pub max_deep_items: usize,
}

impl Default for HtmlBudget {
    fn default() -> Self {
        Self {
            max_graph_nodes: 250,
            max_graph_edges: 1_500,
            max_refs_per_edge: 10,
            max_total_refs: 3_000,
            max_dsm_nodes: 120,
            max_findings: 500,
            max_review_priorities: 50,
            max_services_items: 200,
            max_tables: 400,
            max_deep_items: 200,
        }
    }
}

/// Borrowed inputs gathered by `svelo-engine` (or unit tests) to build an
/// interactive HTML report.
pub struct HtmlReportInput<'a> {
    pub project: &'a str,
    pub revision: Option<&'a str>,
    pub commit_date: Option<&'a str>,
    pub scope: &'a str,
    pub initial_lang: DocLang,
    pub view: &'a Graph,
    pub report: &'a Report,
    pub dsm_order: &'a [NodeId],
    pub cyclic_edges: &'a BTreeSet<(NodeId, NodeId)>,
    pub sccs: &'a [(String, Vec<NodeId>)],
    pub review: Option<&'a ReviewReport>,
    pub services: Option<&'a ServiceTopology>,
    pub contracts: Option<&'a HtmlContractsInput>,
    pub scans: HtmlScans,
    pub evidence_gaps: &'a [HtmlEvidenceGap],
    pub hotspot_profiles: Option<&'a HotspotProfilesReport>,
    pub loop_depth: Option<&'a LoopDepthReport>,
    pub dead_code: Option<&'a DeadCodeReport>,
    pub service_coupling: Option<&'a ServiceCouplingReport>,
}

/// Optional contracts gathered by `svelo-engine` (OpenAPI, GraphQL, ODCS).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlContractsInput {
    pub openapi: Vec<HtmlOpenApiSummary>,
    pub graphql: Option<HtmlGraphqlSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_contracts: Vec<HtmlDataContract>,
}

/// Canonical payload serialized inside `<script type="application/json" id="svelo-data">`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlReportPayload {
    pub schema_version: u32,
    pub meta: HtmlMeta,
    pub summary: Summary,
    pub review_kpis: Option<ReviewKpis>,
    pub findings: Vec<HtmlFinding>,
    pub cycles: Vec<HtmlCycle>,
    pub graph: HtmlGraph,
    pub dsm: HtmlDsm,
    pub review: Option<HtmlReview>,
    pub services: HtmlServices,
    pub scans: HtmlScans,
    pub evidence_gaps: Vec<HtmlEvidenceGap>,
    pub truncations: BTreeMap<String, HtmlTruncation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotspot_profiles: Option<HtmlHotspotProfiles>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_depth: Option<HtmlLoopDepth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_code: Option<HtmlDeadCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_coupling: Option<HtmlServiceCoupling>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlMeta {
    pub project: String,
    pub revision: Option<String>,
    pub commit_date: Option<String>,
    pub scope: String,
    pub version: String,
    pub initial_lang: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlFinding {
    pub id: String,
    pub kind: FindingKind,
    pub severity: Severity,
    pub message: Option<String>,
    pub nodes: Vec<String>,
    pub evidence: Vec<Ref>,
    pub edge_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlCycle {
    pub id: String,
    pub severity: Severity,
    pub nodes: Vec<String>,
    pub edge_count: u32,
    pub cycles_sampled: u32,
    pub sampling: Option<CycleSampling>,
    pub suggested_cuts: Vec<SuggestedCut>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlGraph {
    pub nodes: Vec<HtmlGraphNode>,
    pub edges: Vec<HtmlGraphEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlGraphNode {
    pub id: String,
    pub name: String,
    pub scc_id: Option<String>,
    pub fan_in: u32,
    pub fan_out: u32,
    pub instability: f32,
    pub in_cycle: bool,
    pub layer_violation: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub synthetic: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub folded_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlGraphEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    pub from_name: String,
    pub to_name: String,
    pub weight: u64,
    pub cyclic: bool,
    pub layer_violation: bool,
    pub finding_backed: bool,
    pub refs: Vec<Ref>,
    pub refs_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlDsm {
    pub order: Vec<String>,
    pub scc_of: Vec<Option<String>>,
    pub cells: Vec<HtmlDsmCell>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlDsmCell {
    pub row: usize,
    pub col: usize,
    pub weight: u64,
    pub cyclic: bool,
    pub edge_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlReview {
    pub score_version: String,
    pub summary: ReviewSummary,
    pub git: GitEvidence,
    pub limitations: Vec<String>,
    pub priorities: Vec<HtmlReviewPriority>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlReviewPriority {
    pub rank: u32,
    pub score: u32,
    pub priority: ReviewPriority,
    pub name: String,
    pub fan_in: u32,
    pub fan_out: u32,
    pub instability: f64,
    pub scc_size: u32,
    pub lines: Option<u64>,
    pub changes: Option<u64>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlServices {
    pub present: bool,
    pub complete: bool,
    pub monorepo: bool,
    pub monorepo_reason: String,
    pub services: Vec<HtmlServiceItem>,
    pub projects: Vec<HtmlServiceProject>,
    pub dependencies: Vec<HtmlServiceDep>,
    pub cycles: Vec<ServiceCycle>,
    pub datastores: Vec<HtmlDatastore>,
    pub datastore_usages: Vec<HtmlDatastoreUsage>,
    pub shared_datastores: Vec<SharedDatastore>,
    pub tables: Vec<HtmlServiceTable>,
    pub diagnostics: Vec<ServiceDiagnostic>,
    pub openapi: Vec<HtmlOpenApiSummary>,
    pub graphql: Option<HtmlGraphqlSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_contracts: Vec<HtmlDataContract>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlServiceItem {
    pub id: String,
    pub name: String,
    pub compose_file: String,
    pub networks: Vec<String>,
    pub profiles: Vec<String>,
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlServiceProject {
    pub id: String,
    pub name: String,
    pub path: String,
    pub manifest: String,
    pub ecosystem: String,
    pub kind: String,
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlServiceDep {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub evidence: Vec<ServiceEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlDatastore {
    pub id: String,
    pub engine: Option<String>,
    pub service: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub evidence: Vec<ServiceEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlDatastoreUsage {
    pub service: String,
    pub datastore: String,
    pub database: Option<String>,
    pub tables: Vec<String>,
    pub evidence: Vec<ServiceEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlServiceTable {
    pub service: String,
    pub schema: Option<String>,
    pub name: String,
    pub columns: usize,
    pub evidence: Vec<ServiceEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlOpenApiSummary {
    pub provider: String,
    pub source_path: String,
    pub openapi: String,
    pub operations: usize,
    pub consumers: Vec<String>,
    pub breaking_changes: usize,
    pub comparison_status: String,
    pub changes: Vec<HtmlContractChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlContractChange {
    pub operation: String,
    pub kind: String,
    pub severity: String,
    pub message: String,
    pub consumers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlGraphqlSummary {
    pub status: String,
    pub schemas: usize,
    pub operations: usize,
    pub links: Vec<HtmlGraphqlLink>,
    pub unresolved: usize,
    pub breaking_changes: usize,
    pub changes: Vec<HtmlContractChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlGraphqlLink {
    pub consumer: String,
    pub provider: String,
    pub operation: String,
    pub file: String,
    pub line: Option<u32>,
}

/// Forward-compatible ODCS data contract summary slot (ADR 0027 / E12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlDataContract {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub status: Option<String>,
    pub source_path: String,
    pub tables: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlScans {
    pub quality: Option<HtmlQualityScan>,
    pub security: Option<HtmlSecurityScan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlQualityScan {
    pub status: String,
    pub tools: Vec<String>,
    pub total: usize,
    pub open: usize,
    pub suppressed: usize,
    pub findings: Vec<HtmlQualityFinding>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlQualityFinding {
    pub id: String,
    pub tool: String,
    pub rule_id: String,
    pub level: String,
    pub message: String,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub suppressed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlSecurityScan {
    pub status: String,
    pub scanner: String,
    pub scanner_version: Option<String>,
    pub scanned_at: Option<String>,
    pub packages_scanned: usize,
    pub by_severity: BTreeMap<String, usize>,
    pub vulnerabilities: Vec<HtmlSecurityVuln>,
    pub configuration: Vec<HtmlSecurityConfigFinding>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlSecurityVuln {
    pub id: String,
    pub package: String,
    pub installed_version: String,
    pub fixed_version: Option<String>,
    pub ecosystem: String,
    pub severity: String,
    pub title: String,
    pub targets: Vec<String>,
}

/// Sanitized configuration finding metadata — never carries raw credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlSecurityConfigFinding {
    pub rule: String,
    pub severity: String,
    pub file: String,
    pub line: u32,
    pub key: String,
    pub engine: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlEvidenceGap {
    pub code: String,
    pub severity: String,
    pub category: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlTruncation {
    pub shown: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HtmlHotspotProfiles {
    #[serde(default)]
    pub profiles: Vec<HotspotProfile>,
    #[serde(default)]
    pub unmeasured_dimensions: Vec<String>,
    #[serde(default)]
    pub limitations: Vec<String>,
}

impl HtmlHotspotProfiles {
    fn from_report(
        report: &HotspotProfilesReport,
        limit: usize,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Self {
        let mut profiles = report.profiles.clone();
        for profile in &mut profiles {
            profile.archetypes.sort();
            profile.archetypes.dedup();
            profile.unmeasured_dimensions.sort();
            profile.unmeasured_dimensions.dedup();
        }
        profiles.sort_by(|a, b| {
            a.severity
                .cmp(&b.severity)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.node.cmp(&b.node))
        });
        let total = profiles.len();
        profiles.truncate(limit);
        record_truncation(truncations, "hotspot_profiles", profiles.len(), total);
        let mut unmeasured_dimensions = report.unmeasured_dimensions.clone();
        unmeasured_dimensions.sort();
        unmeasured_dimensions.dedup();
        Self {
            profiles,
            unmeasured_dimensions,
            limitations: report.limitations.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlLoopDepth {
    #[serde(default)]
    pub nested_loop_hotspots: Vec<MethodTransitiveLoop>,
    #[serde(default)]
    pub n_plus_one_candidates: Vec<NPlusOneCandidate>,
    #[serde(default)]
    pub language_coverage: Vec<LanguageLoopCoverage>,
    #[serde(default)]
    pub limitations: Vec<String>,
}

impl HtmlLoopDepth {
    fn from_report(
        report: &LoopDepthReport,
        limit: usize,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Self {
        let mut nested = report.nested_loop_hotspots.clone();
        nested.sort_by(|a, b| {
            Reverse(a.transitive_loop_depth)
                .cmp(&Reverse(b.transitive_loop_depth))
                .then_with(|| Reverse(a.local_loop_depth).cmp(&Reverse(b.local_loop_depth)))
                .then_with(|| a.file.cmp(&b.file))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.method_id.cmp(&b.method_id))
        });
        let nested_total = nested.len();
        nested.truncate(limit);
        record_truncation(
            truncations,
            "nested_loop_hotspots",
            nested.len(),
            nested_total,
        );

        let mut candidates = report.n_plus_one_candidates.clone();
        candidates.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| Reverse(a.loop_depth).cmp(&Reverse(b.loop_depth)))
                .then_with(|| a.file.cmp(&b.file))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.target.cmp(&b.target))
                .then_with(|| a.method_id.cmp(&b.method_id))
        });
        let cand_total = candidates.len();
        candidates.truncate(limit);
        record_truncation(
            truncations,
            "n_plus_one_candidates",
            candidates.len(),
            cand_total,
        );

        let mut coverage = report.language_coverage.clone();
        coverage.sort_by(|a, b| a.language.cmp(&b.language));
        Self {
            nested_loop_hotspots: nested,
            n_plus_one_candidates: candidates,
            language_coverage: coverage,
            limitations: report.limitations.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlDeadCode {
    #[serde(default)]
    pub internal_unreferenced: Vec<UnreferencedSymbol>,
    #[serde(default)]
    pub exported_unreferenced: Vec<UnreferencedSymbol>,
    #[serde(default)]
    pub excluded_entry_points: u32,
    #[serde(default)]
    pub unresolved_calls: u32,
    #[serde(default)]
    pub language_coverage: Vec<DeadCodeLanguageCoverage>,
    #[serde(default)]
    pub limitations: Vec<String>,
}

impl HtmlDeadCode {
    fn from_report(
        report: &DeadCodeReport,
        limit: usize,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Self {
        let internal = Self::sort_cap(
            &report.internal_unreferenced,
            limit,
            "dead_code_internal",
            truncations,
        );
        let exported = Self::sort_cap(
            &report.exported_unreferenced,
            limit,
            "dead_code_exported",
            truncations,
        );
        let mut coverage = report.language_coverage.clone();
        coverage.sort_by(|a, b| a.language.cmp(&b.language));
        let unresolved_calls = coverage
            .iter()
            .fold(0u32, |acc, c| acc.saturating_add(c.unresolved_calls));
        Self {
            internal_unreferenced: internal,
            exported_unreferenced: exported,
            excluded_entry_points: report.excluded_entry_points,
            unresolved_calls,
            language_coverage: coverage,
            limitations: report.limitations.clone(),
        }
    }

    fn sort_cap(
        items: &[UnreferencedSymbol],
        limit: usize,
        key: &str,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Vec<UnreferencedSymbol> {
        let mut out = items.to_vec();
        out.sort_by(|a, b| {
            a.file
                .cmp(&b.file)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.symbol_id.cmp(&b.symbol_id))
        });
        let total = out.len();
        out.truncate(limit);
        record_truncation(truncations, key, out.len(), total);
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HtmlServiceCoupling {
    #[serde(default)]
    pub self_calls: Vec<ServiceSelfCall>,
    #[serde(default)]
    pub pairs: Vec<ServicePairCoupling>,
    #[serde(default)]
    pub metrics: Vec<ServiceCouplingMetrics>,
    #[serde(default)]
    pub attributed_shared_libraries: Vec<String>,
    #[serde(default)]
    pub limitations: Vec<String>,
}

impl HtmlServiceCoupling {
    fn from_report(
        report: &ServiceCouplingReport,
        limit: usize,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Self {
        let mut self_calls = report.self_calls.clone();
        self_calls.sort_by(|a, b| {
            a.service
                .cmp(&b.service)
                .then_with(|| enum_name(&a.kind).cmp(&enum_name(&b.kind)))
        });
        let sc_total = self_calls.len();
        self_calls.truncate(limit);
        record_truncation(
            truncations,
            "service_coupling_self_calls",
            self_calls.len(),
            sc_total,
        );

        let pairs = Self::sort_cap_pairs(&report.pairs, limit, truncations);
        let mut metrics = report.metrics.clone();
        metrics.sort_by(|a, b| a.service.cmp(&b.service));
        let metrics_total = metrics.len();
        metrics.truncate(limit);
        record_truncation(
            truncations,
            "service_coupling_metrics",
            metrics.len(),
            metrics_total,
        );

        let mut libs = report.attributed_shared_libraries.clone();
        libs.sort();
        libs.dedup();
        Self {
            self_calls,
            pairs,
            metrics,
            attributed_shared_libraries: libs,
            limitations: report.limitations.clone(),
        }
    }

    fn sort_cap_pairs(
        raw: &[ServicePairCoupling],
        limit: usize,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Vec<ServicePairCoupling> {
        let mut pairs = raw.to_vec();
        for pair in &mut pairs {
            pair.shared_types.sort_by(|a, b| {
                a.type_name
                    .cmp(&b.type_name)
                    .then_with(|| a.file.cmp(&b.file))
                    .then_with(|| a.line.cmp(&b.line))
            });
            pair.shared_tables.sort();
            pair.shared_tables.dedup();
        }
        pairs.sort_by(|a, b| {
            a.from_service
                .cmp(&b.from_service)
                .then_with(|| a.to_service.cmp(&b.to_service))
        });
        let total = pairs.len();
        pairs.truncate(limit);
        record_truncation(truncations, "service_coupling_pairs", pairs.len(), total);
        pairs
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

fn enum_name(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        Ok(other) => other.to_string(),
        Err(_) => "unknown".into(),
    }
}

/// Build the canonical, deterministically sorted and budgeted payload.
pub fn build_payload(input: &HtmlReportInput<'_>, budget: &HtmlBudget) -> HtmlReportPayload {
    let mut truncations = BTreeMap::new();
    let mut evidence_gaps = input.evidence_gaps.to_vec();
    let ctx = GraphContext::new(input);
    let findings = budget.cap_findings(&input.report.findings, &mut truncations);
    let cycles = collect_cycles(&input.report.findings);
    let graph = budget.build_graph(input, &ctx, &mut truncations);
    let dsm = budget.build_dsm(input, &ctx.scc_map, &graph.edges, &mut truncations);
    let review = input
        .review
        .map(|r| budget.build_review(r, &mut truncations));
    let services = budget.build_services(input.services, input.contracts, &mut truncations);
    let scans = budget.cap_scans(&input.scans, &mut truncations);
    let hotspot_profiles = input
        .hotspot_profiles
        .map(|r| HtmlHotspotProfiles::from_report(r, budget.max_deep_items, &mut truncations));
    let loop_depth = input
        .loop_depth
        .map(|r| HtmlLoopDepth::from_report(r, budget.max_deep_items, &mut truncations));
    let dead_code = input
        .dead_code
        .map(|r| HtmlDeadCode::from_report(r, budget.max_deep_items, &mut truncations));
    let service_coupling = input
        .service_coupling
        .map(|r| HtmlServiceCoupling::from_report(r, budget.max_deep_items, &mut truncations));
    append_truncation_gaps(&truncations, &mut evidence_gaps);
    HtmlReportPayload {
        schema_version: HTML_REPORT_SCHEMA_VERSION,
        meta: HtmlMeta {
            project: input.project.to_string(),
            revision: input.revision.map(str::to_string),
            commit_date: input.commit_date.map(str::to_string),
            scope: input.scope.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            initial_lang: input.initial_lang.pick("en", "de").to_string(),
        },
        summary: input.report.summary.clone(),
        review_kpis: input.report.review_kpis.clone(),
        findings,
        cycles,
        graph,
        dsm,
        review,
        services,
        scans,
        evidence_gaps,
        truncations,
        hotspot_profiles,
        loop_depth,
        dead_code,
        service_coupling,
    }
}

type EdgePairSet = BTreeSet<(String, String)>;

struct GraphContext {
    scc_map: BTreeMap<NodeId, String>,
    degrees: BTreeMap<NodeId, (u32, u32)>,
    violation_nodes: BTreeSet<String>,
    finding_pairs: EdgePairSet,
    violation_pairs: EdgePairSet,
}

impl GraphContext {
    fn new(input: &HtmlReportInput<'_>) -> Self {
        let mut scc_map = BTreeMap::new();
        for (id, members) in input.sccs {
            for &node in members {
                scc_map.insert(node, id.clone());
            }
        }
        let mut violation_nodes = BTreeSet::new();
        let mut finding_pairs = BTreeSet::new();
        let mut violation_pairs = BTreeSet::new();
        for finding in &input.report.findings {
            if finding.kind == FindingKind::LayerViolation {
                violation_nodes.extend(finding.nodes.iter().cloned());
                if finding.nodes.len() >= 2 {
                    violation_pairs.insert((finding.nodes[0].clone(), finding.nodes[1].clone()));
                }
            }
            if finding.nodes.len() == 2 {
                finding_pairs.insert((finding.nodes[0].clone(), finding.nodes[1].clone()));
            }
        }
        Self {
            scc_map,
            degrees: node_degrees(input.view),
            violation_nodes,
            finding_pairs,
            violation_pairs,
        }
    }
}

fn collect_cycles(findings: &[Finding]) -> Vec<HtmlCycle> {
    let mut out: Vec<HtmlCycle> = findings
        .iter()
        .filter(|f| f.kind == FindingKind::Cycle)
        .map(|f| HtmlCycle {
            id: f.id.clone(),
            severity: f.severity,
            nodes: f.nodes.clone(),
            edge_count: f.edge_count,
            cycles_sampled: f.cycles_sampled,
            sampling: f.sampling.clone(),
            suggested_cuts: f.suggested_cuts.clone(),
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn record_truncation(
    truncations: &mut BTreeMap<String, HtmlTruncation>,
    key: &str,
    shown: usize,
    total: usize,
) {
    if shown < total {
        truncations.insert(key.to_string(), HtmlTruncation { shown, total });
    }
}

fn append_truncation_gaps(
    truncations: &BTreeMap<String, HtmlTruncation>,
    gaps: &mut Vec<HtmlEvidenceGap>,
) {
    for (key, cap) in truncations {
        gaps.push(HtmlEvidenceGap {
            code: format!("truncation_{key}"),
            severity: "info".to_string(),
            category: "truncation".to_string(),
            message: format!(
                "Budget cap applied to {key}: showing {} of {} items.",
                cap.shown, cap.total
            ),
        });
    }
}

fn node_degrees(view: &Graph) -> BTreeMap<NodeId, (u32, u32)> {
    let mut deg: BTreeMap<NodeId, (u32, u32)> = BTreeMap::new();
    for edge in &view.edges {
        deg.entry(edge.from).or_default().1 += 1;
        deg.entry(edge.to).or_default().0 += 1;
    }
    deg
}

struct EdgeAgg {
    weight: u64,
    cyclic: bool,
    layer_violation: bool,
    finding_backed: bool,
    refs: Vec<Ref>,
}

struct NodeIndex {
    id_map: BTreeMap<NodeId, String>,
    name_map: BTreeMap<String, String>,
}

impl HtmlBudget {
    fn cap_findings(
        &self,
        findings: &[Finding],
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Vec<HtmlFinding> {
        let mut items: Vec<HtmlFinding> = findings
            .iter()
            .filter(|f| f.kind != FindingKind::Cycle)
            .map(|f| HtmlFinding {
                id: f.id.clone(),
                kind: f.kind,
                severity: f.severity,
                message: f.message.clone(),
                nodes: f.nodes.clone(),
                evidence: f.evidence.clone(),
                edge_count: f.edge_count,
            })
            .collect();
        items.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
        let total = items.len();
        items.truncate(self.max_findings);
        record_truncation(truncations, "findings", items.len(), total);
        items
    }

    fn build_graph(
        &self,
        input: &HtmlReportInput<'_>,
        ctx: &GraphContext,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> HtmlGraph {
        let (kept_ids, folded_count) = self.select_graph_nodes(input.view, ctx, truncations);
        let (nodes, index) = build_graph_nodes(input, &kept_ids, folded_count, ctx);
        let edges = self.build_graph_edges(input, &index, ctx, truncations);
        HtmlGraph { nodes, edges }
    }

    fn select_graph_nodes(
        &self,
        view: &Graph,
        ctx: &GraphContext,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> (Vec<NodeId>, usize) {
        let mut ranked: Vec<(bool, Reverse<u32>, &str, NodeId)> = view
            .nodes
            .iter()
            .map(|n| {
                let (fi, fo) = ctx.degrees.get(&n.id).copied().unwrap_or((0, 0));
                (
                    !ctx.scc_map.contains_key(&n.id),
                    Reverse(fi + fo),
                    n.name.as_str(),
                    n.id,
                )
            })
            .collect();
        ranked.sort();
        let total = ranked.len();
        let keep = total.min(self.max_graph_nodes);
        record_truncation(truncations, "graph_nodes", keep, total);
        let mut kept: Vec<NodeId> = ranked
            .into_iter()
            .take(keep)
            .map(|(_, _, _, id)| id)
            .collect();
        kept.sort_by(|a, b| {
            view.node_name(*a)
                .cmp(&view.node_name(*b))
                .then_with(|| a.cmp(b))
        });
        (kept, total.saturating_sub(keep))
    }

    fn build_graph_edges(
        &self,
        input: &HtmlReportInput<'_>,
        index: &NodeIndex,
        ctx: &GraphContext,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Vec<HtmlGraphEdge> {
        let mut grouped: BTreeMap<(String, String), EdgeAgg> = BTreeMap::new();
        for edge in &input.view.edges {
            let from_id = index
                .id_map
                .get(&edge.from)
                .cloned()
                .unwrap_or_else(|| "remainder".into());
            let to_id = index
                .id_map
                .get(&edge.to)
                .cloned()
                .unwrap_or_else(|| "remainder".into());
            if from_id == to_id {
                continue;
            }
            let from_name = index
                .name_map
                .get(&from_id)
                .cloned()
                .unwrap_or_else(|| from_id.clone());
            let to_name = index
                .name_map
                .get(&to_id)
                .cloned()
                .unwrap_or_else(|| to_id.clone());
            let pair = (from_name, to_name);
            let layer_violation = ctx.violation_pairs.contains(&pair);
            let entry = grouped.entry((from_id, to_id)).or_insert_with(|| EdgeAgg {
                weight: 0,
                cyclic: false,
                layer_violation: false,
                finding_backed: false,
                refs: Vec::new(),
            });
            entry.weight += edge.weight();
            entry.cyclic |= input.cyclic_edges.contains(&(edge.from, edge.to));
            entry.layer_violation |= layer_violation;
            entry.finding_backed |= layer_violation || ctx.finding_pairs.contains(&pair);
            entry.refs.extend(edge.refs.iter().cloned());
        }
        self.finalize_edges(grouped, &index.name_map, truncations)
    }

    fn finalize_edges(
        &self,
        grouped: BTreeMap<(String, String), EdgeAgg>,
        name_map: &BTreeMap<String, String>,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Vec<HtmlGraphEdge> {
        let total_edges = grouped.len();
        let mut ranked: Vec<((String, String), EdgeAgg)> = grouped.into_iter().collect();
        ranked.sort_by(|(ka, a), (kb, b)| {
            (!a.cyclic)
                .cmp(&!b.cyclic)
                .then_with(|| (!a.finding_backed).cmp(&!b.finding_backed))
                .then_with(|| Reverse(a.weight).cmp(&Reverse(b.weight)))
                .then_with(|| name_map.get(&ka.0).cmp(&name_map.get(&kb.0)))
                .then_with(|| name_map.get(&ka.1).cmp(&name_map.get(&kb.1)))
        });
        ranked.truncate(self.max_graph_edges);
        record_truncation(truncations, "graph_edges", ranked.len(), total_edges);
        let (mut total_refs, mut kept_refs) = (0usize, 0usize);
        let mut edges = Vec::with_capacity(ranked.len());
        for (idx, ((from, to), mut agg)) in ranked.into_iter().enumerate() {
            agg.refs
                .sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
            total_refs += agg.refs.len();
            let allowance = self
                .max_refs_per_edge
                .min(self.max_total_refs.saturating_sub(kept_refs));
            agg.refs.truncate(allowance);
            kept_refs += agg.refs.len();
            let refs_truncated = agg.weight > agg.refs.len() as u64;
            edges.push(HtmlGraphEdge {
                id: format!("e{idx}"),
                from_name: name_map.get(&from).cloned().unwrap_or_else(|| from.clone()),
                to_name: name_map.get(&to).cloned().unwrap_or_else(|| to.clone()),
                from,
                to,
                weight: agg.weight,
                cyclic: agg.cyclic,
                layer_violation: agg.layer_violation,
                finding_backed: agg.finding_backed,
                refs: agg.refs,
                refs_truncated,
            });
        }
        record_truncation(truncations, "evidence_refs", kept_refs, total_refs);
        edges
    }

    fn build_dsm(
        &self,
        input: &HtmlReportInput<'_>,
        scc_map: &BTreeMap<NodeId, String>,
        graph_edges: &[HtmlGraphEdge],
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> HtmlDsm {
        let deduped = dedupe_order(input.dsm_order);
        let selected = self.select_dsm_nodes(input.view, &deduped, scc_map, truncations);
        let idx: BTreeMap<NodeId, usize> = selected
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let edge_ids: BTreeMap<(&str, &str), &str> = graph_edges
            .iter()
            .map(|e| ((e.from_name.as_str(), e.to_name.as_str()), e.id.as_str()))
            .collect();
        let mut cell_weights: BTreeMap<(usize, usize), (u64, bool)> = BTreeMap::new();
        for edge in &input.view.edges {
            if edge.from == edge.to {
                continue;
            }
            let (Some(&row), Some(&col)) = (idx.get(&edge.from), idx.get(&edge.to)) else {
                continue;
            };
            let entry = cell_weights.entry((row, col)).or_insert((0, false));
            entry.0 += edge.weight();
            entry.1 |= input.cyclic_edges.contains(&(edge.from, edge.to));
        }
        let order: Vec<String> = selected
            .iter()
            .map(|&id| input.view.node_name(id).unwrap_or("?").to_string())
            .collect();
        let scc_of = selected.iter().map(|id| scc_map.get(id).cloned()).collect();
        let cells = cell_weights
            .into_iter()
            .map(|((row, col), (weight, cyclic))| HtmlDsmCell {
                row,
                col,
                weight,
                cyclic,
                edge_id: edge_ids
                    .get(&(order[row].as_str(), order[col].as_str()))
                    .map(|s| (*s).to_string()),
            })
            .collect();
        HtmlDsm {
            order,
            scc_of,
            cells,
        }
    }

    fn select_dsm_nodes(
        &self,
        view: &Graph,
        order: &[NodeId],
        scc_map: &BTreeMap<NodeId, String>,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> Vec<NodeId> {
        let total = order.len();
        if total <= self.max_dsm_nodes {
            return order.to_vec();
        }
        let degrees = node_degrees(view);
        let mut ranked: Vec<(bool, Reverse<u32>, &str, NodeId)> = order
            .iter()
            .map(|&id| {
                let (fi, fo) = degrees.get(&id).copied().unwrap_or((0, 0));
                (
                    !scc_map.contains_key(&id),
                    Reverse(fi + fo),
                    view.node_name(id).unwrap_or("?"),
                    id,
                )
            })
            .collect();
        ranked.sort();
        let allowed: BTreeSet<NodeId> = ranked
            .into_iter()
            .take(self.max_dsm_nodes)
            .map(|(_, _, _, id)| id)
            .collect();
        record_truncation(truncations, "dsm_nodes", allowed.len(), total);
        order
            .iter()
            .copied()
            .filter(|id| allowed.contains(id))
            .collect()
    }

    fn build_review(
        &self,
        review: &ReviewReport,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> HtmlReview {
        let total = review.nodes.len();
        let priorities: Vec<HtmlReviewPriority> = review
            .nodes
            .iter()
            .take(self.max_review_priorities)
            .map(|n| HtmlReviewPriority {
                rank: n.rank,
                score: n.score,
                priority: n.priority,
                name: n.name.clone(),
                fan_in: n.fan_in,
                fan_out: n.fan_out,
                instability: n.instability,
                scc_size: n.scc_size,
                lines: n.lines,
                changes: n.changes,
                reasons: n.reasons.clone(),
            })
            .collect();
        record_truncation(truncations, "review_priorities", priorities.len(), total);
        HtmlReview {
            score_version: review.score_version.clone(),
            summary: review.summary.clone(),
            git: review.git.clone(),
            limitations: review.limitations.clone(),
            priorities,
        }
    }

    fn build_services(
        &self,
        topology: Option<&ServiceTopology>,
        contracts: Option<&HtmlContractsInput>,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> HtmlServices {
        let mut out = topology
            .map(|t| self.cap_topology(t, truncations))
            .unwrap_or_default();
        if let Some(c) = contracts {
            let mut openapi = c.openapi.clone();
            openapi.sort_by(|a, b| {
                a.provider
                    .cmp(&b.provider)
                    .then_with(|| a.source_path.cmp(&b.source_path))
            });
            let total = openapi.len();
            openapi.truncate(self.max_services_items);
            record_truncation(truncations, "contracts", openapi.len(), total);
            out.openapi = openapi;
            out.graphql = c.graphql.clone();
            out.data_contracts = c.data_contracts.clone();
            out.data_contracts.sort_by(|a, b| a.id.cmp(&b.id));
        }
        out.present = !out.services.is_empty()
            || !out.projects.is_empty()
            || !out.datastores.is_empty()
            || !out.openapi.is_empty()
            || out
                .graphql
                .as_ref()
                .is_some_and(|g| g.schemas > 0 || !g.links.is_empty())
            || !out.data_contracts.is_empty();
        out
    }

    fn cap_topology(
        &self,
        t: &ServiceTopology,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> HtmlServices {
        let services = cap_services(&t.services, self.max_services_items, truncations);
        let projects = cap_projects(&t.projects, self.max_services_items);
        let dependencies = cap_service_deps(&t.dependencies, self.max_services_items);
        let datastores = cap_datastores(&t.datastores.nodes, self.max_services_items);
        let tables = cap_tables(&t.datastores.tables, self.max_tables, truncations);
        HtmlServices {
            present: false,
            complete: t.complete,
            monorepo: t.monorepo,
            monorepo_reason: t.monorepo_reason.clone(),
            services,
            projects,
            dependencies,
            cycles: t.cycles.clone(),
            datastores,
            datastore_usages: cap_usages(&t.datastores.usages, self.max_services_items),
            shared_datastores: t
                .datastores
                .shared
                .iter()
                .take(self.max_services_items)
                .cloned()
                .collect(),
            tables,
            diagnostics: t
                .diagnostics
                .iter()
                .take(self.max_services_items)
                .cloned()
                .collect(),
            openapi: Vec::new(),
            graphql: None,
            data_contracts: Vec::new(),
        }
    }

    fn cap_scans(
        &self,
        scans: &HtmlScans,
        truncations: &mut BTreeMap<String, HtmlTruncation>,
    ) -> HtmlScans {
        let quality = scans.quality.as_ref().map(|q| {
            let mut copy = q.clone();
            let total = copy.findings.len();
            copy.findings.truncate(self.max_findings);
            record_truncation(truncations, "quality_findings", copy.findings.len(), total);
            copy
        });
        let security = scans.security.as_ref().map(|s| {
            let mut copy = s.clone();
            let total = copy.vulnerabilities.len();
            copy.vulnerabilities.truncate(self.max_findings);
            record_truncation(
                truncations,
                "security_findings",
                copy.vulnerabilities.len(),
                total,
            );
            copy
        });
        HtmlScans { quality, security }
    }
}

fn cap_services(
    raw: &[svelo_core::Service],
    limit: usize,
    truncations: &mut BTreeMap<String, HtmlTruncation>,
) -> Vec<HtmlServiceItem> {
    let mut items: Vec<HtmlServiceItem> = raw
        .iter()
        .map(|s| HtmlServiceItem {
            id: s.id.clone(),
            name: s.name.clone(),
            compose_file: s.compose_file.clone(),
            networks: s.networks.clone(),
            profiles: s.profiles.clone(),
            project: s.project.clone(),
        })
        .collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    record_truncation(truncations, "services", items.len().min(limit), items.len());
    items.truncate(limit);
    items
}

fn cap_projects(raw: &[svelo_core::ServiceProject], limit: usize) -> Vec<HtmlServiceProject> {
    let mut items: Vec<HtmlServiceProject> = raw
        .iter()
        .map(|p| HtmlServiceProject {
            id: p.id.clone(),
            name: p.name.clone(),
            path: p.path.clone(),
            manifest: p.manifest.clone(),
            ecosystem: p.ecosystem.clone(),
            kind: p.kind.clone(),
            runtime: p.runtime.clone(),
        })
        .collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    items.truncate(limit);
    items
}

fn cap_service_deps(raw: &[svelo_core::ServiceDependency], limit: usize) -> Vec<HtmlServiceDep> {
    let mut items: Vec<HtmlServiceDep> = raw
        .iter()
        .map(|d| HtmlServiceDep {
            from: d.from.clone(),
            to: d.to.clone(),
            kind: enum_name(&d.kind),
            evidence: d.evidence.clone(),
        })
        .collect();
    items.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.kind.cmp(&b.kind))
    });
    items.truncate(limit);
    items
}

fn cap_datastores(raw: &[svelo_core::Datastore], limit: usize) -> Vec<HtmlDatastore> {
    let mut items: Vec<HtmlDatastore> = raw
        .iter()
        .map(|d| HtmlDatastore {
            id: d.id.clone(),
            engine: d.engine.clone(),
            service: d.service.clone(),
            host: d.host.clone(),
            port: d.port,
            evidence: d.evidence.clone(),
        })
        .collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    items.truncate(limit);
    items
}

fn cap_tables(
    raw: &[svelo_core::ServiceTable],
    limit: usize,
    truncations: &mut BTreeMap<String, HtmlTruncation>,
) -> Vec<HtmlServiceTable> {
    let mut items: Vec<HtmlServiceTable> = raw
        .iter()
        .map(|tbl| HtmlServiceTable {
            service: tbl.service.clone(),
            schema: tbl.schema.clone(),
            name: tbl.name.clone(),
            columns: tbl.columns.len(),
            evidence: tbl.evidence.clone(),
        })
        .collect();
    items.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.service.cmp(&b.service)));
    record_truncation(truncations, "tables", items.len().min(limit), items.len());
    items.truncate(limit);
    items
}

fn cap_usages(usages: &[svelo_core::DatastoreUsage], limit: usize) -> Vec<HtmlDatastoreUsage> {
    let mut items: Vec<HtmlDatastoreUsage> = usages
        .iter()
        .map(|u| HtmlDatastoreUsage {
            service: u.service.clone(),
            datastore: u.datastore.clone(),
            database: u.database.clone(),
            tables: u.tables.clone(),
            evidence: u.evidence.clone(),
        })
        .collect();
    items.sort_by(|a, b| {
        a.service
            .cmp(&b.service)
            .then_with(|| a.datastore.cmp(&b.datastore))
    });
    items.truncate(limit);
    items
}

fn build_graph_nodes(
    input: &HtmlReportInput<'_>,
    kept_ids: &[NodeId],
    folded_count: usize,
    ctx: &GraphContext,
) -> (Vec<HtmlGraphNode>, NodeIndex) {
    let mut nodes = Vec::with_capacity(kept_ids.len() + usize::from(folded_count > 0));
    let mut id_map = BTreeMap::new();
    let mut name_map = BTreeMap::new();
    for (idx, &nid) in kept_ids.iter().enumerate() {
        let name = input.view.node_name(nid).unwrap_or("?").to_string();
        let node_id = format!("n{idx}");
        let metrics = input.report.metrics.get(&name);
        let (deg_in, deg_out) = ctx.degrees.get(&nid).copied().unwrap_or((0, 0));
        let fan_in = metrics.map_or(deg_in, |m| m.fan_in);
        let fan_out = metrics.map_or(deg_out, |m| m.fan_out);
        let instability = metrics.map_or_else(
            || {
                let sum = fan_in + fan_out;
                if sum == 0 {
                    0.0
                } else {
                    fan_out as f32 / sum as f32
                }
            },
            |m| m.instability,
        );
        let scc_id = ctx.scc_map.get(&nid).cloned();
        let in_cycle = scc_id.is_some() || metrics.is_some_and(|m| m.in_cycle);
        let layer_violation = ctx.violation_nodes.contains(&name);
        id_map.insert(nid, node_id.clone());
        name_map.insert(node_id.clone(), name.clone());
        nodes.push(HtmlGraphNode {
            id: node_id,
            name,
            scc_id,
            fan_in,
            fan_out,
            instability,
            in_cycle,
            layer_violation,
            synthetic: false,
            folded_count: 0,
        });
    }
    if folded_count > 0 {
        let label = format!("(+{folded_count} folded modules)");
        name_map.insert("remainder".into(), label.clone());
        nodes.push(HtmlGraphNode {
            id: "remainder".into(),
            name: label,
            scc_id: None,
            fan_in: 0,
            fan_out: 0,
            instability: 0.0,
            in_cycle: false,
            layer_violation: false,
            synthetic: true,
            folded_count,
        });
    }
    (nodes, NodeIndex { id_map, name_map })
}

fn dedupe_order(order: &[NodeId]) -> Vec<NodeId> {
    let mut seen = BTreeSet::new();
    order
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect()
}
