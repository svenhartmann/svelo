//! `svelo-mcp` — L3: the MCP server over stdio, tool registration and
//! pagination guard (T26, Kap. 10).
//!
//! This is the only crate that may use tokio/async. It depends solely on
//! `svelo-engine` (including its `core` and `report` facades).
//!
//! The original fourteen tools of Kap. 10.2 are `scan`, `cycles_list`, `cycle_get`,
//! `check`, `metrics`, `module_neighborhood`, `edge_evidence`,
//! `suggest_cuts`, `baseline_diff` and `config_view` (T27), the
//! drill-down tools `graph_expand`, `dsm` and `simulate` (T40) and the
//! history tool `trend` (T41); their
//! builders and the shared size guard live in [`tools`]. Following the Kap. 10.1 „kleiner Kontext" rule, every tool
//! uses the cached engine analysis where needed. `security_findings` instead
//! reads an explicitly saved scanner report without scanning or network access.
//! `change_context` bundles source evidence and policies for selected changes;
//! its hard byte budget and revision-bound pages live in [`change_context_tools`].
//! Answers stay small: counts, or a bounded page of evidence.

use std::path::PathBuf;

use rmcp::{ServiceExt, transport::stdio};

mod access_layers_tools;
mod arc42_tools;
mod architecture_tools;
mod base_engineering_tools;
mod base_params;
mod base_review_tools;
mod base_tools;
#[cfg(test)]
mod boundary_tool_tests;
mod boundary_tools;
mod brief_tools;
mod budget;
mod change_context_tools;
mod compact_wire;
#[cfg(feature = "db")]
mod db_router;
#[cfg(feature = "db")]
mod db_tools;
mod deep_analysis_tools;
#[cfg(test)]
mod deep_analysis_tools_tests;
mod development_tools;
mod domain_model_tools;
mod engineering_tools;
mod evaluation_tools;
mod finding_tools;
#[cfg(test)]
mod flow_tool_tests;
#[cfg(test)]
mod history_tool_tests;
mod history_tools;
mod impact_tools;
#[cfg(test)]
mod impact_tools_tests;
mod incremental_tools;
mod inspect_tools;
#[cfg(test)]
mod lib_tests;
mod paths;
mod pattern_tools;
#[cfg(test)]
mod plan_tool_tests;
mod plan_tools;
mod pr_comment_tools;
mod preflight_tools;
mod profile;
#[cfg(test)]
mod profile_tests;
mod quality_tools;
mod review_decision_tools;
mod review_kpi_tools;
mod review_tools;
mod run_cache;
mod runtime_tools;
mod sbom_tools;
mod security_tools;
mod security_tools_boundaries;
mod security_tools_config;
mod semantic_tools;
mod server;
#[cfg(test)]
mod service_set_tool_tests;
mod staged_tools;
mod test_coverage_tools;
mod tools;
mod traced;
mod ui_flow_tools;
mod workspace_tools;

pub use access_layers_tools::AccessLayersParams;
pub use base_params::*;
pub use boundary_tools::SuggestBoundariesParams;
pub use brief_tools::{SimulateParams, VerifyBriefParams};
pub use change_context_tools::ChangeContextParams;
pub use deep_analysis_tools::{
    DeadCodeParams, HotspotProfilesParams, LoopDepthParams, ServiceCouplingParams,
};
pub use development_tools::{ArchitectureAtlasParams, DevelopmentGuideParams};
pub use domain_model_tools::DomainModelParams;
pub use engineering_tools::{EngineeringParams, TestImpactParams};
pub use evaluation_tools::EvaluationParams;
pub use finding_tools::{ArchitectureFindingParams, ArchitectureFindingsParams};
pub use history_tools::{ArchitectureHistoryParams, BlameFindingParams};
pub use impact_tools::ImpactAnalysisParams;
pub use incremental_tools::CheckParams;
pub use inspect_tools::InspectParams;
pub use plan_tools::ValidatePlanParams;
pub use pr_comment_tools::PrCommentParams;
pub use preflight_tools::PreflightParams;
pub use profile::{McpProfile, McpResponseFormat};
pub use quality_tools::QualityFindingsParams;
pub use review_decision_tools::ReviewDecisionParams;
pub use review_kpi_tools::ReviewKpiParams;
pub use review_tools::ReviewContextParams;
pub use sbom_tools::SbomParams;
pub use security_tools::SecurityFindingsParams;
pub use semantic_tools::SemanticModelParams;
pub use server::DEFAULT_LIMIT;
pub use server::SveloTools;
pub use staged_tools::{CompareParams, StagedDiffParams};
pub use test_coverage_tools::TestCoverageParams;
pub use ui_flow_tools::UiFlowParams;
pub use workspace_tools::WorkspaceContextParams;

// -------------------------------------------------------------------- server

/// Start the stdio MCP server (Kap. 10) bound to `root`, blocking until the
/// client disconnects. A private single-threaded tokio runtime keeps the
/// async surface of the whole workspace inside this one function.
///
/// Manual smoke test (requires Node.js for the inspector):
///
/// ```text
/// cargo build -p svelo-cli
/// npx @modelcontextprotocol/inspector target/debug/svelo mcp --root .
/// ```
///
/// The inspector opens a web UI: press „List Tools", call `scan` with `{}`
/// and `cycles_list` with `{"limit": 5, "offset": 0}`, and expect the
/// compact JSON answers of Kap. 10.2.
pub fn run_stdio_server(root: PathBuf) -> anyhow::Result<()> {
    run_stdio_server_with_profile(root, McpProfile::Full)
}

/// Start the stdio MCP server bound to `root` with an explicit [`McpProfile`].
pub fn run_stdio_server_with_profile(root: PathBuf, profile: McpProfile) -> anyhow::Result<()> {
    run_stdio_server_with_options(root, profile, profile.default_response_format())
}

/// Start the stdio MCP server bound to `root` with explicit [`McpProfile`] and [`McpResponseFormat`].
pub fn run_stdio_server_with_options(
    root: PathBuf,
    profile: McpProfile,
    response_format: McpResponseFormat,
) -> anyhow::Result<()> {
    // F02: canonicalise the server root once; an unreadable root is a
    // startup error (the CLI's `mcp --root` resolves it the same way).
    let root = paths::server_root(&root).map_err(anyhow::Error::msg)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let service = traced::Traced(SveloTools::with_options(root, profile, response_format))
            .serve(stdio())
            .await?;
        service.waiting().await?;
        Ok(())
    })
}
