//! `svelo-engine` — L2: loads the config, orchestrates the
//! extract → analyze → report pipeline and caches the graph. Lands in T21–T23.
//!
//! Synchronous by design: async lives only in `svelo-cli::mcp` (ADR 0037).

mod atlas;
mod blame;
mod blame_eval;
#[cfg(test)]
mod blame_tests;
mod world;
pub use atlas::{ArchitectureAtlas, AtlasArea, AtlasConnection, architecture_atlas};
pub use blame::{
    BlameCommitInfo, BlameConfidence, BlameEdgeEvidence, BlameMode, BlameMonotonicity,
    BlameOptions, BlameReport, BlameStatus, BlameTarget, BlameTransition, CycleMatchMode,
    DEFAULT_BLAME_MAX_PROBES, HARD_BLAME_MAX_PROBES, IntroductionKind, MAX_BISECT_COMMITS,
    MCP_BLAME_MAX_PROBES, PredecessorCycle, TransitionKind, blame_cycle, blame_finding,
    blame_finding_cancellable,
};
pub use world::{ArchitectureWorld, WorldCoverage, WorldEntity, architecture_world};
mod adr_drift;
#[cfg(test)]
mod adr_drift_tests;
mod adr_frontmatter;
mod agent_init;
#[cfg(test)]
mod agent_init_tests;
mod api_contracts;
mod arc42;
pub mod arc42_data;
pub mod arc42_file;
mod architecture;
mod cache;
mod change_context;
mod change_context_data;
mod change_context_graph;
mod check_gate;
mod check_gate_goals;
#[cfg(test)]
mod check_gate_goals_tests;
mod clustering;
mod clustering_signals;
#[cfg(test)]
mod clustering_tests;
mod knowledge_metrics;
mod measurement_runs;
pub use knowledge_metrics::{Contributor, KnowledgeMetric, KnowledgeReport, knowledge_metrics};
pub use measurement_runs::{
    MeasurementGroup, MeasurementReport, MeasurementRun, import_measurement_runs,
    read_measurement_runs,
};
pub use svelo_semantic::code_metrics::{
    ClassMetrics, CodeMetricsReport, CountMetric, HalsteadMetrics, MethodMetrics, code_metrics,
};
mod co_change;
mod cohesion;
pub use svelo_semantic::class_cohesion;
mod comparison;
mod git_cmd;
mod history;
mod history_cache;
#[cfg(test)]
mod history_cache_tests;
mod history_git;
#[cfg(test)]
mod history_git_tests;
#[cfg(test)]
mod history_tests;
mod hotspot_profiles;
#[cfg(test)]
mod hotspot_profiles_tests;
mod staged;
pub use staged::{
    CANCELLED, GitBranch, GitBranches, compare_branches, compare_branches_cancellable,
    compare_staged, compare_staged_cancellable, list_git_branches,
};
mod arc42_context;
mod config;
mod coverage_review;
mod dead_code;
#[cfg(test)]
mod dead_code_tests;
mod dep_inventory;
mod duplicates;
mod effective;
mod evaluation;
mod fitness;
mod fitness_cypher;
#[cfg(test)]
mod fitness_cypher_tests;
mod fitness_metrics;
#[cfg(test)]
mod fitness_metrics_tests;
mod fitness_ownership;
#[cfg(test)]
mod fitness_ownership_tests;
mod fitness_packs;
#[cfg(test)]
mod fitness_packs_tests;
mod fitness_service_names;
mod fitness_services;
#[cfg(test)]
mod fitness_services_tests;
#[cfg(test)]
mod fitness_tests;
mod fitness_validate;
#[cfg(test)]
mod fitness_validate_tests;
mod incremental_check;
#[cfg(test)]
mod incremental_check_tests;
mod incremental_patch;
mod incremental_rust;
#[cfg(test)]
mod incremental_rust_edge_tests;
#[cfg(test)]
mod incremental_rust_tests;
mod lockfiles;
pub mod loop_depth;
#[cfg(test)]
mod loop_depth_tests;
mod sbom;
pub use evaluation::{
    DEFAULT_ASSESSMENT_PATH, EvaluatedFinding, Evaluation, MatchedExpectation, MissedExpectation,
    Ratio, assessment_template, evaluate, evaluate_project, finding_id, init_assessment,
    parse_assessment,
};
pub use incremental_check::{
    IncrementalCheckOptions, IncrementalCheckResult, IncrementalDiagnostic, IncrementalStatus,
    check_changed_files, is_manifest_or_config,
};
mod evidence_import;
pub mod impact;
mod kpi_payload;
#[cfg(test)]
mod kpi_payload_tests;
mod mutation_report;
mod ownership;
mod patterns;
mod pipeline;
mod plan_validation;
#[cfg(test)]
mod plan_validation_tests;
mod preflight;
mod preflight_layers;
#[cfg(test)]
mod preflight_tests;
mod project_set;
mod quality_findings;
mod quality_gate;
mod quality_goals;
#[cfg(test)]
mod quality_goals_security_tests;
mod quality_goals_sources;
#[cfg(test)]
mod quality_goals_tests;
mod quality_history;
mod refactoring_brief;
#[cfg(test)]
mod refactoring_brief_tests;
mod reference_paths;
mod review_decision_doc;
mod review_markdown;
mod review_metrics;
mod review_performance;
mod review_register;
mod review_session;
mod review_sources;
mod risk_gap;
mod runtime_traces;
pub mod search_quality;
mod security;
pub mod security_boundaries;
#[cfg(test)]
mod security_boundaries_tests;
mod security_config;
pub mod self_trace;
// Declared here, not in their modules: a test file that imports its parent
// back would close a file cycle.
#[cfg(test)]
mod arc42_file_tests;
pub mod domain_chain;
pub mod domain_model;
#[cfg(test)]
mod review_session_tests;
pub use svelo_flow_common::extract_ctx;
#[cfg(test)]
mod rust_imports_tests;
#[cfg(test)]
mod security_config_tests;
#[cfg(test)]
mod security_tests;
mod semantic_crates;
mod semantic_graph;
pub mod service_coupling;
#[cfg(test)]
mod service_coupling_tests;
mod share_report;
mod share_report_html;
#[cfg(test)]
mod share_report_html_tests;
mod snapshot;
pub mod store_rich;
mod structurizr;
mod target_architecture;
mod test_coverage;
mod test_evidence;
pub mod trust_classification;
#[cfg(test)]
mod trust_classification_tests;
pub mod trust_lineage;
#[cfg(test)]
mod trust_lineage_tests;
pub mod ui_flow;
pub mod ui_flow_replay;
pub mod ui_flow_roles;
#[cfg(test)]
mod ui_flow_roles_tests;
pub mod ui_flow_service;
pub(crate) mod ui_flow_service_cs;
#[cfg(test)]
mod ui_flow_service_cs_tests;
#[cfg(test)]
mod ui_flow_service_tests;
pub mod view_conventions;
mod workspace;
mod workspace_sources;

pub use adr_drift::analyze_adr_drift;
pub use agent_init::{
    AgentInitEntry, AgentInitOptions, AgentInitReport, AgentMcpProfile, AgentTarget,
    FileChangeKind, init_agent,
};
pub use api_contracts::{
    ApiChange, ApiContract, ApiContractReport, ApiOperation, ApiUsage, api_contracts_fingerprint,
    import_api_contract, read_api_contracts,
};
pub use arc42::{arc42_document, arc42_from_evidence};
pub use architecture::architecture_context;
pub use cache::{
    fingerprint, load_graph_if_fresh, save_graph, source_content_fingerprint, source_fingerprint,
    source_stamp,
};
pub use change_context::{ChangeContext, ChangeContextOptions, build_change_context};
pub use check_gate::{
    ViewNotes, accepted_by_baseline, accepted_by_note, apply_convention_baseline,
    apply_fitness_baseline, apply_goal_baseline, baseline_convention_ids, baseline_fitness_ids,
    baseline_goal_ids, check_gate_findings, check_gate_findings_in, empty_analysis_error,
    gate_fails, goal_gate_findings, note_value, note_word, noted_gaps, noted_gaps_value,
    read_baseline, read_repo_baseline, review_gate_findings, view_notes,
};
pub use clustering::{DecomposeOptions, analyze_bounded_contexts};
pub use co_change::{CoChangeFile, CoChangeOptions, CoChangePair, CoChangeReport, co_change};
pub use cohesion::{
    CohesionBoundary, CohesionGroup, CohesionPackage, CohesionReport, analyze_cohesion,
};
pub use comparison::{Comparison, compare_to_ref};
pub use config::{DEFAULT_CONFIG_PATH, LoadedConfig, default_config_string, load_config};
pub use coverage_review::{CoverageReview, CoverageReviewFile, test_coverage_review};
pub use dead_code::{analyze_dead_code, analyze_dead_code_with_calls};
pub use dep_inventory::{
    DependencyInventory, ExternalDependency, dependency_inventory,
    dependency_inventory_with_excludes,
};
pub use duplicates::{
    DuplicateGroup, DuplicateOccurrence, DuplicateScanOptions, DuplicationReport,
    duplication_fingerprint, import_duplicates, read_duplicates, scan_duplicates,
};
pub use effective::{
    AnalysisRun, analyze, analyze_cached, analyze_effective, analyze_run, analyze_run_quiet,
    derive_project_hints, effective_config_string,
};
pub use fitness::{evaluate_fitness_rules, is_non_suppressible_fitness};
pub use fitness_cypher::{
    CYPHER_RULE_ROW_LIMIT, cypher_finding_id, evaluate_cypher_rules, findings_from_query_result,
};
pub use fitness_metrics::{MetricEvalContext, evaluate_metric_rules, evaluate_metric_rules_with};
pub use fitness_ownership::{
    OwnershipEvalContext, evaluate_ownership_rules, evaluate_ownership_rules_with,
};
pub use fitness_packs::{effective_rules, effective_slot_globs, expand_packs};
pub use fitness_services::{
    ServiceEvalContext, evaluate_service_rules, evaluate_service_rules_with,
};
pub use fitness_validate::validate_fitness_rules;
pub use history::{
    ArchitectureHistoryReport, HistoryOptions, HistoryPoint, HistoryPointStatus, HistoryProgress,
    sample_architecture_history, sample_architecture_history_cancellable,
};
pub use history_cache::{
    FRAMES_DIR, HISTORY_FRAME_SCHEMA_VERSION, HISTORY_ORIGIN_GIT, HISTORY_ORIGIN_MANUAL,
    HistoryFrame, HistoryFrameEdge, HistoryFrameNode, MAX_FRAME_BYTES, SEMANTIC_STATUS_UNMEASURED,
    history_config_hash, history_frame_filename, history_snapshot_filename,
    load_history_snapshot_index, read_history_frame, read_history_frames,
    read_snapshots_for_config, write_history_frame, write_history_snapshot,
};
pub use history_git::{
    CommitSamplingResult, DEFAULT_HISTORY_MAX_POINTS, GitHistoryEvidence, HARD_HISTORY_MAX_POINTS,
    HistoryStep, MAX_HISTORY_SCAN_COMMITS, SampledCommit, sample_git_commits,
};
pub use hotspot_profiles::{analyze_hotspot_profiles, analyze_hotspot_profiles_with_graph};
pub use impact::{
    ImpactOptions, analyze_impact, analyze_impact_set, analyze_impact_set_file,
    build_change_context_with_impact,
};
pub use kpi_payload::ReviewKpis;
pub use loop_depth::{analyze_loops_and_n_plus_one, analyze_loops_and_n_plus_one_with_inputs};
pub use mutation_report::{
    MutationFile, MutationLocation, MutationPosition, MutationRecord, MutationReport,
    MutationSummary, import_mutations, mutation_fingerprint, read_mutations,
};
pub use ownership::{
    OwnerAssignment, OwnershipDependency, OwnershipReport, OwnershipStatus, analyze_ownership,
};
pub use patterns::{
    ArchitecturePatternReport, PatternAssessment, PatternEvidence, analyze_architecture_patterns,
    architecture_patterns, pattern_inputs_fingerprint,
};
pub use pipeline::{Level, NamedGraph, SourceNames};
pub use plan_validation::validate_project_plan;
pub use preflight::{PreflightRequest, build_preflight};
pub use project_set::{ProjectSet, read_project_set, resolve_project_dirs, write_project_set};
pub use quality_findings::{
    QualityFinding, QualityReport, import_quality_findings, quality_findings_fingerprint,
    read_quality_findings,
};
pub use quality_gate::{
    ChangedCodeCoverage, ChangedFileCoverage, QualityGateFinding, QualityGateMethod,
    QualityGateOptions, QualityGateReport, evaluate_quality_gate,
};
pub use quality_goals::quality_goal_assessment;
pub use quality_goals_sources::analyze_testability_project;
pub use quality_history::{
    ModuleQualityDelta, ModuleQualitySnapshot, QualityAnalyzerIdentity, QualityComparison,
    QualityHistoryEntry, QualityHistoryPoint, QualityHistoryReport, QualityMetricDelta,
    QualityModulePoint, QualitySnapshot, RecordedMetric, build_quality_snapshot,
    compare_quality_snapshots, quality_history_fingerprint, read_quality_history,
    record_quality_snapshot,
};
pub use refactoring_brief::{
    build_project_brief, build_repair_plan_brief, read_brief_file, render_brief_markdown,
    verify_project_brief, verify_project_invariants,
};
pub use reference_paths::source_reference_paths;
pub use review_decision_doc::review_decision_document;
pub use review_markdown::{markdown_cell, review_markdown};
pub use review_metrics::{ReviewMetrics, review_metrics};
pub use review_performance::{measure_review_zones, review_performance};
pub use review_register::{
    LEGACY_DECISIONS_REL_PATH, REGISTER_REL_PATH, check_adr_gate, iso_from_unix, load_register,
    register_path, save_register, upsert_decision,
};
pub use review_session::{
    ReviewDecisionImport, ReviewFinding, ReviewReport, SavedReview, apply_review_decisions,
    generate_review, import_review_decisions, read_saved_review, review_session_fingerprint,
    save_review,
};
pub use review_sources::collect_review_sources;
pub use risk_gap::risk_coverage_gaps;
pub use runtime_traces::runtime_profile;
pub use sbom::{
    Sbom, SbomComponent, SbomManifest, license_findings, purl, sbom, sbom_with_excludes,
    to_cyclonedx,
};
pub use security::{
    ConfigurationFinding, SecurityFinding, SecurityReport, SecurityScanOptions, SecurityTarget,
    read_security, scan_security, security_fingerprint,
};
pub use security_boundaries::analyze_services_with_trust;
pub use service_coupling::{analyze_service_coupling, analyze_service_coupling_with_inputs};
pub use share_report::share_report;
pub use share_report_html::share_report_html;
pub use snapshot::{
    HistoryServicesSummary, Snapshot, SnapshotRow, latest_snapshot, read_snapshots, read_trend,
    snapshot_record, write_snapshot,
};
pub use snapshot::{snapshot_scope, write_snapshot_with_scope};
pub use store_rich::{build_rich_graph_payload, build_rich_graph_payload_from_named};
pub use structurizr::{c4_service, structurizr_workspace};
pub use svelo_analysis::FanOutBucket;
/// Source-root stripping, as module names spell project paths (ADR 0010).
pub use svelo_extract::strip_root;
pub use svelo_flow_common::project_files::write_project_file;
pub use svelo_search::{
    ChainRef, SearchAnalysisPart, SearchAnalysisUse, SearchAnalysisUser, SearchAnalyzerDifference,
    SearchEdge, SearchFieldRole, SearchGraph, SearchNode, SynonymFilterInfo, SynonymRule,
    is_detail_gap, is_elasticsearch_gap, parse_synonym_rules, search_analysis_parts,
    search_analysis_users, search_analyzer_difference, search_artifact_covers, search_builtin,
    search_field_analyzers, search_field_depth, search_field_role, search_graph, search_quality,
    short_scope, synonym_filters,
};
pub use svelo_semantic::analyze_csharp_calls;
pub use svelo_semantic::analyze_java_calls;
pub use svelo_semantic::analyze_typescript_calls;
pub use svelo_semantic::index_rust_in_background;
pub use svelo_semantic::{analyze_calls, semantic_fingerprints};
pub use svelo_semantic::{analyze_performance, review_zones};
pub use svelo_services::{
    GraphqlArgument, GraphqlChange, GraphqlContract, GraphqlField, GraphqlLink, GraphqlReport,
    GraphqlType, GraphqlUnresolved,
};
pub use svelo_services::{analyze_service_set, analyze_services};
pub use svelo_services::{compare_odcs_baseline, save_graphql_baseline, save_odcs_baseline};
pub use target_architecture::analyze_target_architecture;
pub use test_coverage::{
    CoverageCounter, CoverageLine, TestCoverageFile, TestCoverageReport, import_test_coverage,
    read_test_coverage, test_coverage_fingerprint,
};
pub use test_evidence::{
    TestCaseEvidence, TestEvidenceReport, TestImpactMatch, TestImpactReport, TestSourceMapping,
    import_test_evidence, read_test_evidence, test_evidence_fingerprint, test_impact,
};
pub use workspace::{analyze_workspace, analyze_workspace_with_topology};
pub use workspace_sources::{
    WorkspaceImpactedTest, WorkspaceProjectCoverage, WorkspaceSourceFile, WorkspaceSourceReport,
    WorkspaceTestEvidence, WorkspaceTestImpact, WorkspaceTestMapping, analyze_workspace_sources,
    workspace_sources_fingerprint, workspace_test_impact,
};

/// Facade for L3 consumers, mirroring [`core`] for the baseline types
/// ([`svelo_analysis::Baseline`], [`svelo_analysis::cycle_hash`]) the
/// CLI's `check --baseline` and `baseline write|diff` need (Kap. 9).
pub use svelo_analysis as analysis;
/// Facade for L3 consumers (Kap. 3.2: CLI→ENG and DESK→ENG are the only
/// edges into the lower layers): lets `svelo-cli` (including `mcp`) name
/// [`svelo_core`] types without a direct dependency.
pub use svelo_core as core;
/// Facade for L3 consumers, mirroring [`core`] for the renderers.
pub use svelo_report as report;
pub use svelo_semantic::trust_project_compiler;
/// Facade for L3 consumers, mirroring [`core`] for the graph-DB mirror
/// ([`svelo_store::QueryResult`],
/// [`svelo_store::sanitize_query`] and — behind the `db` feature —
/// [`svelo_store::LadybugStore`]) the CLI's `db sync|query` and the MCP's
/// `graph_query` need (Kap. 8/9, T33).
pub use svelo_store as store;

/// Placeholder kept from the crate skeleton; [`analyze`] is the real API.
pub fn placeholder() -> &'static str {
    "svelo-engine"
}

#[cfg(test)]
mod tests {
    use super::placeholder;

    #[test]
    fn placeholder_returns_crate_name() {
        assert_eq!(placeholder(), "svelo-engine");
    }

    #[test]
    fn crate_root_reexports_preflight_api() {
        let _: fn(
            &std::path::Path,
            &svelo_core::Config,
            &super::PreflightRequest,
        ) -> Result<svelo_core::PreflightReport, svelo_core::SveloError> = super::build_preflight;
    }

    #[test]
    fn crate_root_reexports_analyze_adr_drift() {
        let _: fn(
            &std::path::Path,
            &svelo_core::Config,
            &svelo_core::Graph,
            &[svelo_core::Finding],
        ) -> svelo_core::AdrDriftReport = super::analyze_adr_drift;
    }

    // SPEC: R5
    #[test]
    fn crate_root_reexports_analyze_testability_project() {
        let _: fn(
            &std::path::Path,
            &svelo_core::Config,
            &svelo_core::Graph,
            &svelo_core::Report,
        ) -> svelo_analysis::TestabilityReport = super::analyze_testability_project;
    }

    #[test]
    fn crate_root_reexports_goal_gate_api() {
        let _: fn(
            &std::path::Path,
            &svelo_core::Config,
            &svelo_core::Graph,
            &svelo_core::Report,
            bool,
        ) -> Vec<svelo_core::Finding> = super::goal_gate_findings;
        let _: fn(&[svelo_core::Finding]) -> std::collections::BTreeSet<String> =
            super::baseline_goal_ids;
        let _: fn(&mut Vec<svelo_core::Finding>, Option<&svelo_analysis::Baseline>) =
            super::apply_goal_baseline;
    }
}
