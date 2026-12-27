//! Read-only MCP tools for retroactive architecture history and bisect (ADR 0029).

use std::str::FromStr;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ErrorData, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::{
    ArchitectureHistoryReport, BlameMode, BlameOptions, BlameReport, BlameTarget, CycleMatchMode,
    HistoryOptions, HistoryPoint, HistoryStep, MCP_BLAME_MAX_PROBES, blame_finding,
    sample_architecture_history,
};

use crate::mcp::server::{DEFAULT_LIMIT, SveloTools, insight_error};
use crate::mcp::tools::{self, invalid_params};

const DEFAULT_MCP_MAX_POINTS: usize = 12;
const HARD_MCP_MAX_POINTS: usize = 24;
const DEFAULT_MCP_MAX_PROBES: usize = 20;
const MAX_BLAME_EDGES_MCP: usize = 10;
const MAX_CHANGED_FILES_MCP: usize = 15;

/// Input parameters for the read-only `architecture_history` MCP tool.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ArchitectureHistoryParams {
    /// Project directory inside the MCP server root.
    pub path: Option<String>,
    /// History window (`YYYY-MM-DD` or positive relative duration, default `12.months`).
    pub since: Option<String>,
    /// Sampling granularity: `month` (default), `week`, `tag`, or `commit`.
    pub step: Option<String>,
    /// Maximum points to sample (`1..=24`, default `12`).
    pub max_points: Option<usize>,
    /// Include static service topology & shared-table counts per point.
    pub include_services: bool,
    /// Pagination offset into returned points (default `0`).
    pub offset: Option<usize>,
    /// Page size (`1..=200`, further bounded by 4 KiB).
    pub limit: Option<usize>,
}

/// Input parameters for the read-only `blame_finding` MCP tool.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct BlameFindingParams {
    /// Project directory inside the MCP server root.
    pub path: Option<String>,
    /// Target kind: `cycle`, `cycle_edge`, `layer_violation`, or `shared_table`.
    pub finding_kind: String,
    /// Cycle finding ID (`scc-1`) or `cycle_hash` (for `finding_kind = "cycle"`).
    pub cycle_id: Option<String>,
    /// Source module for `cycle_edge`.
    pub edge_from: Option<String>,
    /// Target module for `cycle_edge`.
    pub edge_to: Option<String>,
    /// Source module for `layer_violation`.
    pub layer_from: Option<String>,
    /// Target module for `layer_violation`.
    pub layer_to: Option<String>,
    /// Table name (`table` or `schema.table`) for `shared_table`.
    pub shared_table: Option<String>,
    /// History window (`YYYY-MM-DD` or relative duration) when `from_ref` is omitted.
    pub since: Option<String>,
    /// Explicit starting Git ref for bisect.
    pub from_ref: Option<String>,
    /// Target Git ref (default `HEAD`).
    pub to_ref: Option<String>,
    /// Cycle match mode: `exact` (default) or `overlap`.
    pub match_mode: Option<String>,
    /// Bisect mode: `binary` (default) or `linear`.
    pub mode: Option<String>,
    /// Maximum Git probe evaluations (`1..=25`, default `20`).
    pub max_probes: Option<usize>,
}

#[tool_router(router = history_router, vis = "pub(crate)")]
impl SveloTools {
    #[tool(
        description = "Read-only retroactive architecture history across Git commits without mutating the working tree or writing cache files. Reuses existing .svelo/history/ entries when present, runs static-only extraction (semantic_status = unmeasured), caps max_points to 1..=24 (default 12), and returns bounded 4 KiB pages with shallow-clone and policy limitations."
    )]
    pub(crate) async fn architecture_history(
        &self,
        Parameters(params): Parameters<ArchitectureHistoryParams>,
    ) -> Result<String, ErrorData> {
        let (options, offset, limit) = validate_history_params(&params)?;
        let root = tools::resolve_root(&self.root, params.path.as_deref())?;
        let loaded = tools::load_config_at(&root)?;
        let report =
            sample_architecture_history(&root, &loaded, &options).map_err(insight_error)?;
        Ok(history_value(&report, offset, limit).to_string())
    }

    #[tool(
        description = "Read-only architecture bisect to locate which Git commit introduced a cycle, cycle edge, layer violation, or shared table. Never mutates the working tree or writes cache files. Caps max_probes to 1..=25 (default 20), checks endpoints first, reports confidence, oscillation/predecessor notes, bounded introducing edges, and gaps within 4 KiB."
    )]
    pub(crate) async fn blame_finding(
        &self,
        Parameters(params): Parameters<BlameFindingParams>,
    ) -> Result<String, ErrorData> {
        let (target, options) = validate_blame_params(&params)?;
        let root = tools::resolve_root(&self.root, params.path.as_deref())?;
        let loaded = tools::load_config_at(&root)?;
        let report = blame_finding(&root, &loaded, &target, &options).map_err(insight_error)?;
        Ok(blame_value(&report).to_string())
    }
}

pub(crate) fn validate_history_params(
    params: &ArchitectureHistoryParams,
) -> Result<(HistoryOptions, usize, usize), ErrorData> {
    let max_points = params.max_points.unwrap_or(DEFAULT_MCP_MAX_POINTS);
    if !(1..=HARD_MCP_MAX_POINTS).contains(&max_points) {
        return Err(invalid_params(format!(
            "max_points must be between 1 and {HARD_MCP_MAX_POINTS}"
        )));
    }
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=200).contains(&limit) {
        return Err(invalid_params("limit must be 1..=200"));
    }
    let step = match params.step.as_deref() {
        Some(raw) => HistoryStep::from_str(raw).map_err(insight_error)?,
        None => HistoryStep::Month,
    };
    let since = params
        .since
        .clone()
        .unwrap_or_else(|| "12.months".to_string());
    let options = HistoryOptions {
        tip_ref: "HEAD".into(),
        since,
        step,
        max_points,
        include_services: params.include_services,
        use_cache: true,
        persist_cache: false,
        write_frames: false,
    };
    Ok((options, params.offset.unwrap_or(0), limit))
}

pub(crate) fn validate_blame_params(
    params: &BlameFindingParams,
) -> Result<(BlameTarget, BlameOptions), ErrorData> {
    let max_probes = params.max_probes.unwrap_or(DEFAULT_MCP_MAX_PROBES);
    if !(1..=MCP_BLAME_MAX_PROBES).contains(&max_probes) {
        return Err(invalid_params(format!(
            "max_probes must be between 1 and {MCP_BLAME_MAX_PROBES}"
        )));
    }
    let target = parse_blame_target(params)?;
    let mode = match params.mode.as_deref() {
        Some(raw) => BlameMode::from_str(raw).map_err(insight_error)?,
        None => BlameMode::Binary,
    };
    let since = if params.from_ref.is_some() {
        None
    } else {
        Some(params.since.clone().unwrap_or_else(|| "12.months".into()))
    };
    let options = BlameOptions {
        from_ref: params.from_ref.clone(),
        since,
        to_ref: params.to_ref.clone().unwrap_or_else(|| "HEAD".into()),
        mode,
        max_probes,
    };
    Ok((target, options))
}

fn parse_blame_target(params: &BlameFindingParams) -> Result<BlameTarget, ErrorData> {
    let kind = params.finding_kind.trim().to_ascii_lowercase();
    let has_cycle = params.cycle_id.is_some();
    let has_edge = params.edge_from.is_some() || params.edge_to.is_some();
    let has_layer = params.layer_from.is_some() || params.layer_to.is_some();
    let has_table = params.shared_table.is_some();
    let provided = [has_cycle, has_edge, has_layer, has_table]
        .into_iter()
        .filter(|v| *v)
        .count();
    if provided != 1 {
        return Err(invalid_params(
            "provide parameters for exactly one finding target matching finding_kind",
        ));
    }
    match kind.as_str() {
        "cycle" => parse_cycle_target(params),
        "cycle_edge" => {
            let from = required_nonempty(params.edge_from.as_deref(), "edge_from")?;
            let to = required_nonempty(params.edge_to.as_deref(), "edge_to")?;
            Ok(BlameTarget::CycleEdge { from, to })
        }
        "layer_violation" => {
            let from = required_nonempty(params.layer_from.as_deref(), "layer_from")?;
            let to = required_nonempty(params.layer_to.as_deref(), "layer_to")?;
            Ok(BlameTarget::LayerViolation { from, to })
        }
        "shared_table" => parse_shared_table_target(params.shared_table.as_deref()),
        other => Err(invalid_params(format!(
            "unknown finding_kind {other:?}; expected cycle, cycle_edge, layer_violation, or shared_table"
        ))),
    }
}

fn parse_cycle_target(params: &BlameFindingParams) -> Result<BlameTarget, ErrorData> {
    let cycle_id = required_nonempty(params.cycle_id.as_deref(), "cycle_id")?;
    let match_mode = match params.match_mode.as_deref() {
        Some(raw) => CycleMatchMode::from_str(raw).map_err(insight_error)?,
        None => CycleMatchMode::Exact,
    };
    Ok(BlameTarget::Cycle {
        cycle_hash: cycle_id,
        nodes: Vec::new(),
        match_mode,
    })
}

fn parse_shared_table_target(raw: Option<&str>) -> Result<BlameTarget, ErrorData> {
    let value = required_nonempty(raw, "shared_table")?;
    let (schema, table) = match value.split_once('.') {
        Some((s, t)) if !s.trim().is_empty() && !t.trim().is_empty() => {
            (Some(s.trim().to_string()), t.trim().to_string())
        }
        Some(_) => {
            return Err(invalid_params("shared_table must be TABLE or SCHEMA.TABLE"));
        }
        None => (None, value),
    };
    Ok(BlameTarget::SharedTable { schema, table })
}

fn required_nonempty(value: Option<&str>, name: &str) -> Result<String, ErrorData> {
    let trimmed = value.map(str::trim).unwrap_or("");
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.contains('\0') {
        return Err(invalid_params(format!(
            "missing or invalid parameter `{name}`"
        )));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn history_value(
    report: &ArchitectureHistoryReport,
    offset: usize,
    limit: usize,
) -> Value {
    let total = report.points.len();
    let points: Vec<Value> = report
        .points
        .iter()
        .skip(offset)
        .take(limit)
        .map(compact_point)
        .collect();
    let next = offset + points.len();
    let truncated = next < total;
    let next_offset = truncated.then_some(next);
    let mut reply = tools::guarded(&json!({
        "definition": report.definition,
        "semantic_status": report.semantic_status,
        "since": report.since,
        "step": report.step,
        "module_depth": report.module_depth,
        "cached_points": report.cached_points,
        "computed_points": report.computed_points,
        "skipped_points": report.skipped_points,
        "total": total,
        "truncated": truncated,
        "next_offset": next_offset,
        "git": report.evidence,
        "points": points,
        "limitations": report.limitations,
    }));
    let kept = reply["points"].as_array().map_or(0, Vec::len);
    if offset.saturating_add(kept) < total {
        reply["truncated"] = json!(true);
        reply["next_offset"] = json!(offset.saturating_add(kept));
        reply = tools::guarded(&reply);
    }
    reply
}

fn compact_point(point: &HistoryPoint) -> Value {
    let mut obj = json!({
        "date": point.date,
        "sha": point.short_sha,
        "status": point.status,
        "nodes": point.nodes,
        "edges": point.edges,
        "sccs": point.sccs,
        "largest_scc": point.largest_scc,
        "cyclic_nodes": point.cyclic_nodes,
        "acd": (point.acd * 1000.0).round() / 1000.0,
        "layer_violations": point.layer_violations,
        "health": point.health.as_ref().and_then(|h| h.score),
    });
    if let Some(tag) = &point.tag {
        obj["tag"] = json!(tag);
    }
    if let Some(svc) = &point.services_summary {
        obj["services"] = json!(svc.services);
        obj["shared_tables"] = json!(svc.shared_tables);
    }
    if let Some(diag) = &point.diagnostic {
        obj["diagnostic"] = json!(diag);
    }
    obj
}

pub(crate) fn blame_value(report: &BlameReport) -> Value {
    let culprit = report.culprit.as_ref().map(|c| {
        let files: Vec<&str> = c
            .changed_files
            .iter()
            .take(MAX_CHANGED_FILES_MCP)
            .map(String::as_str)
            .collect();
        json!({
            "sha": c.sha,
            "short_sha": c.short_sha,
            "author": c.author,
            "email": c.email,
            "date": c.date,
            "subject": c.subject,
            "is_merge": c.is_merge,
            "changed_files": files,
            "changed_files_total": c.changed_files.len(),
        })
    });
    let edges: Vec<Value> = report
        .introducing_edges
        .iter()
        .take(MAX_BLAME_EDGES_MCP)
        .map(|e| {
            json!({
                "from": e.from,
                "to": e.to,
                "file": e.file,
                "line": e.line,
                "raw": e.raw.trim(),
            })
        })
        .collect();
    let reply = json!({
        "definition": report.definition,
        "status": report.status,
        "confidence": report.confidence,
        "monotonicity": report.monotonicity,
        "mode": report.mode,
        "semantic_status": report.semantic_status,
        "introduction_kind": report.introduction_kind,
        "probes_used": report.probes_used,
        "cache_hits": report.cache_hits,
        "commits_in_range": report.commits_in_range,
        "culprit": culprit,
        "merge_commit": report.merge_commit.as_ref().map(|m| json!({"sha": m.sha, "date": m.date, "subject": m.subject})),
        "parent_commit": report.parent_commit,
        "introducing_edges": edges,
        "predecessor_cycle": report.predecessor_cycle,
        "oscillations": report.transitions,
        "uncertain_commits": report.uncertain_commits,
        "gaps": report.gaps,
        "git": report.evidence,
        "limitations": report.limitations,
    });
    tools::guarded(&reply)
}
