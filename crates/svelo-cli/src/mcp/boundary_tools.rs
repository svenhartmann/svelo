//! MCP tool `suggest_boundaries` (ADR 0034): multi-signal bounded-context
//! hypotheses, shared-table warnings, Conway's-Law alignment and frozen `SimOp`
//! drill-down under the strict 4-KiB byte budget.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ErrorData, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::analysis::{
    ClusterOwnershipAlignment, ClusterProposal, ClusterSimulationPreview, ClusteringConfig,
    ClusteringReport, MAX_RESOLUTION, MIN_RESOLUTION, cycle_hash,
};
use svelo_engine::{DecomposeOptions, Level, analyze_bounded_contexts};

use crate::mcp::budget;
use crate::mcp::server::{SveloTools, insight_error};
use crate::mcp::tools::{self, MAX_RESPONSE_BYTES};

const DEFAULT_BOUNDARY_LIMIT: usize = 10;
const MAX_BOUNDARY_LIMIT: usize = 50;
const DEFAULT_OWNERSHIP_OPT_IN_WEIGHT: f64 = 0.15;
const SAMPLE_MEMBERS: usize = 5;
const MAX_DRILL_OWNERS: usize = 5;
const MAX_DRILL_SHARED_TABLES: usize = 10;

/// Input parameters for the read-only `suggest_boundaries` MCP tool.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct SuggestBoundariesParams {
    /// Project directory inside the MCP server root (F02).
    pub path: Option<String>,
    /// Optional module path restricting clustering to one subtree.
    pub within: Option<String>,
    /// Optional module tree depth override (defaults to config `modules.depth`).
    pub depth: Option<usize>,
    /// Louvain resolution parameter in `[0.25, 4.0]` (default `1.0`).
    pub resolution: Option<f64>,
    /// Opt in to weighting clusters by CODEOWNERS team overlap (`0.15`);
    /// defaults to `false` (Conway's-Law evaluation only).
    pub include_ownership: bool,
    /// Omit for paginated cluster overview; pass e.g. `"bc-1"` for drill-down.
    pub cluster_id: Option<String>,
    /// Simulation ops mode for drill-down: `"boundary_cuts"` (default) or `"rehome"`.
    pub ops_mode: Option<String>,
    /// Page size (`1..=50`, default `10`), further bounded to 4 KiB.
    pub limit: Option<usize>,
    /// Page offset (default `0`).
    pub offset: Option<usize>,
    /// 64-hex revision returned by a previous page; rejects stale continuations.
    pub expected_revision: Option<String>,
}

#[tool_router(router = boundary_router, vis = "pub(crate)")]
impl SveloTools {
    #[tool(
        description = "Propose bounded-context structural hypotheses from static dependencies, Git co-change, SQL table accesses and CODEOWNERS (never ground truth). Omit cluster_id for a compact paginated overview with modularity Q, active/excluded signal weights, shared-table counts and Conway's-Law summary. Pass cluster_id (e.g. 'bc-1') to drill down into members, cut edges, shared-table warnings, team shares and frozen sim_ops ready for MCP simulate. Read-only, strict 4 KiB budget; pass revision as expected_revision when paginating."
    )]
    async fn suggest_boundaries(
        &self,
        Parameters(params): Parameters<SuggestBoundariesParams>,
    ) -> Result<String, ErrorData> {
        suggest_boundaries_value(&self.root, &params).map(|v| v.to_string())
    }
}

/// Validate parameters before running any analysis.
pub fn validate(params: &SuggestBoundariesParams) -> Result<(), ErrorData> {
    let limit = params.limit.unwrap_or(DEFAULT_BOUNDARY_LIMIT);
    if !(1..=MAX_BOUNDARY_LIMIT).contains(&limit) {
        return Err(tools::invalid_params(format!(
            "limit must be in 1..={MAX_BOUNDARY_LIMIT}"
        )));
    }
    let res = params.resolution.unwrap_or(1.0);
    if !res.is_finite() || !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&res) {
        return Err(tools::invalid_params(format!(
            "resolution must be finite and in [{MIN_RESOLUTION}, {MAX_RESOLUTION}]"
        )));
    }
    if let Some(mode) = params.ops_mode.as_deref()
        && !matches!(mode, "boundary_cuts" | "rehome")
    {
        return Err(tools::invalid_params(
            "ops_mode must be \"boundary_cuts\" or \"rehome\"",
        ));
    }
    if params
        .within
        .as_ref()
        .is_some_and(|w| w.is_empty() || w.len() > 1024 || w.contains('\0'))
    {
        return Err(tools::invalid_params(
            "within must be a non-empty module path of at most 1024 bytes without NUL",
        ));
    }
    if params
        .cluster_id
        .as_ref()
        .is_some_and(|c| c.is_empty() || c.len() > 64 || c.contains('\0'))
    {
        return Err(tools::invalid_params(
            "cluster_id must be a non-empty id of at most 64 bytes without NUL",
        ));
    }
    if params
        .expected_revision
        .as_ref()
        .is_some_and(|r| r.len() != 64 || !r.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(tools::invalid_params(
            "expected_revision must be 64 hexadecimal characters",
        ));
    }
    Ok(())
}

/// Compute the 4-KiB-bounded JSON response for `suggest_boundaries`.
pub fn suggest_boundaries_value(
    server_root: &std::path::Path,
    params: &SuggestBoundariesParams,
) -> Result<Value, ErrorData> {
    validate(params)?;
    let run = tools::analyze_run(server_root, params.path.as_deref())?;
    let opts = build_options(&run, params);
    let report = analyze_bounded_contexts(&run.root, &run.loaded.config, run.named(), &opts)
        .map_err(insight_error)?;
    format_boundaries_response(&report, params)
}

/// Pure formatter tested directly on synthetic reports (including 100+ modules).
pub(crate) fn format_boundaries_response(
    report: &ClusteringReport,
    params: &SuggestBoundariesParams,
) -> Result<Value, ErrorData> {
    let revision = report_revision(report);
    if params
        .expected_revision
        .as_deref()
        .is_some_and(|exp| exp != revision)
    {
        return Err(tools::invalid_params(
            "Boundary clustering revision changed. Restart at offset 0 without expected_revision.",
        ));
    }
    match params.cluster_id.as_deref() {
        None => Ok(overview_payload(report, &revision, params)),
        Some(id) => drill_down_payload(report, &revision, id, params),
    }
}

fn build_options(run: &tools::Run, params: &SuggestBoundariesParams) -> DecomposeOptions {
    let mut clustering = ClusteringConfig {
        resolution: params.resolution.unwrap_or(1.0),
        ..ClusteringConfig::default()
    };
    if params.include_ownership {
        clustering.weight_ownership = DEFAULT_OWNERSHIP_OPT_IN_WEIGHT;
    }
    DecomposeOptions {
        clustering,
        depth: params.depth,
        within: params.within.clone(),
        level: Level::Module,
        since: run.loaded.config.review.git_since.clone(),
        ..DecomposeOptions::default()
    }
}

fn report_revision(report: &ClusteringReport) -> String {
    let canonical = serde_json::to_string(report).expect("ClusteringReport serializes");
    cycle_hash(&[canonical])
}

fn overview_payload(
    report: &ClusteringReport,
    revision: &str,
    params: &SuggestBoundariesParams,
) -> Value {
    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.unwrap_or(DEFAULT_BOUNDARY_LIMIT);
    let (page, truncated, next_offset) = slice_page(&report.clusters, offset, limit);
    let clusters: Vec<Value> = page.into_iter().map(compact_cluster_summary).collect();
    let signals: Vec<Value> = report
        .signals
        .iter()
        .map(|s| {
            json!({
                "signal": s.signal,
                "status": s.status,
                "configured_weight": round4(s.configured_weight),
                "effective_weight": round4(s.effective_weight),
                "pairs": s.pairs_contributed,
            })
        })
        .collect();
    let cs = &report.conway_summary;
    let ds = &report.decomposition_sim;
    let mut doc = json!({
        "kind": report.kind,
        "epistemic_note": report.epistemic_note,
        "revision": revision,
        "modularity_q": round4(report.modularity_q),
        "resolution": report.resolution,
        "converged": report.converged,
        "signals": signals,
        "conway_summary": {
            "status": cs.status,
            "aligned": cs.aligned_clusters,
            "shared": cs.shared_clusters,
            "fragmented": cs.fragmented_clusters,
            "unknown": cs.unknown_clusters,
            "owner_splits": cs.cross_cluster_owner_splits.len(),
        },
        "shared_table_count": report.shared_tables.len(),
        "unassigned_count": report.unassigned_nodes.len(),
        "decomposition_sim": {
            "op_count": ds.ops.len(),
            "acd_before": round4(ds.delta.acd_before),
            "acd_after": round4(ds.delta.acd_after),
            "scc_count_before": ds.delta.scc_count_before,
            "scc_count_after": ds.delta.scc_count_after,
        },
        "clusters": clusters,
        "total": report.clusters.len(),
        "offset": offset,
        "truncated": truncated,
        "next_offset": next_offset,
    });
    enforce_paginated_budget(&mut doc, "clusters", offset, report.clusters.len());
    doc
}

fn compact_cluster_summary(c: &ClusterProposal) -> Value {
    let sample: Vec<&str> = c
        .members
        .iter()
        .take(SAMPLE_MEMBERS)
        .map(String::as_str)
        .collect();
    json!({
        "id": c.id,
        "label": c.label,
        "member_count": c.member_count,
        "sample_members": sample,
        "cohesion_ratio": round4(c.cohesion_ratio),
        "cut_edge_count": c.cut_edges.len(),
        "shared_table_count": c.shared_tables.len(),
        "alignment": c.ownership.alignment,
        "team_count": c.ownership.team_count,
    })
}

fn drill_down_payload(
    report: &ClusteringReport,
    revision: &str,
    cluster_id: &str,
    params: &SuggestBoundariesParams,
) -> Result<Value, ErrorData> {
    let cluster = report
        .clusters
        .iter()
        .find(|c| c.id == cluster_id)
        .ok_or_else(|| tools::invalid_params(format!("unknown cluster_id '{cluster_id}'")))?;
    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.unwrap_or(DEFAULT_BOUNDARY_LIMIT);
    let (member_page, truncated, next_offset) = slice_page(&cluster.members, offset, limit);
    let ops_mode = params.ops_mode.as_deref().unwrap_or("boundary_cuts");
    let sim_ops = if ops_mode == "rehome" {
        &cluster.rehome_sim.ops
    } else {
        &cluster.extraction_sim.ops
    };
    let matching_shared: Vec<&svelo_engine::analysis::CrossClusterSharedTable> = report
        .shared_tables
        .iter()
        .filter(|st| st.clusters.iter().any(|cid| cid == cluster_id))
        .collect();
    let shared_table_count = matching_shared.len();
    let shared_warnings: Vec<_> = matching_shared
        .into_iter()
        .take(MAX_DRILL_SHARED_TABLES)
        .collect();
    let owned_sample: Vec<&svelo_engine::analysis::TableRef> =
        cluster.owned_tables.iter().take(10).collect();
    let top_cuts: Vec<&svelo_engine::analysis::ClusterCutEdge> =
        cluster.cut_edges.iter().take(10).collect();

    let mut doc = json!({
        "kind": report.kind,
        "epistemic_note": report.epistemic_note,
        "revision": revision,
        "cluster_id": cluster.id,
        "label": cluster.label,
        "member_count": cluster.member_count,
        "cohesion_ratio": round4(cluster.cohesion_ratio),
        "signal_breakdown": cluster.signal_breakdown,
        "members": member_page,
        "total": cluster.members.len(),
        "offset": offset,
        "truncated": truncated,
        "next_offset": next_offset,
        "cut_edges": top_cuts,
        "owned_table_count": cluster.owned_tables.len(),
        "owned_tables": owned_sample,
        "shared_table_count": shared_table_count,
        "shared_tables": shared_warnings,
        "ownership": compact_ownership(&cluster.ownership),
        "extraction_sim": compact_extraction_sim(&cluster.extraction_sim),
        "ops_mode": ops_mode,
        "sim_op_count": sim_ops.len(),
        "sim_ops": sim_ops,
    });
    enforce_paginated_budget(&mut doc, "members", offset, cluster.members.len());
    trim_nested_owners_if_needed(&mut doc);
    Ok(doc)
}

fn compact_ownership(own: &ClusterOwnershipAlignment) -> Value {
    let shown: Vec<Value> = own
        .owners
        .iter()
        .take(MAX_DRILL_OWNERS)
        .map(|o| {
            json!({
                "owner": o.owner,
                "files": o.files,
                "share": round4(o.share),
            })
        })
        .collect();
    json!({
        "alignment": own.alignment,
        "team_count": own.team_count,
        "owned_files": own.owned_files,
        "unowned_files": own.unowned_files,
        "owners_total": own.owners.len(),
        "owners_truncated": own.owners.len() > shown.len(),
        "owners": shown,
    })
}

fn compact_extraction_sim(sim: &ClusterSimulationPreview) -> Value {
    let d = &sim.delta;
    json!({
        "op_count": sim.ops.len(),
        "acd_before": round4(d.acd_before),
        "acd_after": round4(d.acd_after),
        "scc_count_before": d.scc_count_before,
        "scc_count_after": d.scc_count_after,
        "resolved_finding_count": d.resolved_findings.len(),
        "introduced_finding_count": d.introduced_findings.len(),
    })
}

fn trim_nested_owners_if_needed(doc: &mut Value) {
    while serde_json::to_string(doc).expect("JSON serializes").len() > MAX_RESPONSE_BYTES {
        let popped = doc
            .get_mut("ownership")
            .and_then(|o| o.get_mut("owners"))
            .and_then(Value::as_array_mut)
            .and_then(Vec::pop)
            .is_some();
        if !popped {
            break;
        }
        if let Some(own) = doc.get_mut("ownership").and_then(Value::as_object_mut) {
            own.insert("owners_truncated".to_string(), json!(true));
        }
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("truncated".to_string(), json!(true));
        }
        budget::enforce(doc, MAX_RESPONSE_BYTES);
    }
}

fn enforce_paginated_budget(doc: &mut Value, page_key: &str, offset: usize, total: usize) {
    budget::enforce(doc, MAX_RESPONSE_BYTES);
    let shown = doc
        .get(page_key)
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let next = offset + shown;
    if next < total
        && let Some(obj) = doc.as_object_mut()
    {
        obj.insert("truncated".to_string(), json!(true));
        obj.insert("next_offset".to_string(), json!(next));
    }
    budget::enforce(doc, MAX_RESPONSE_BYTES);
}

fn slice_page<T>(items: &[T], offset: usize, limit: usize) -> (Vec<&T>, bool, Option<usize>) {
    let page: Vec<&T> = items.iter().skip(offset).take(limit).collect();
    let next = offset + page.len();
    let truncated = next < items.len();
    (page, truncated, truncated.then_some(next))
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}
