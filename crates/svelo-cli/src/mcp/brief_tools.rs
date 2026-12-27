//! MCP tools for executable refactoring briefs (`simulate{brief:true}` & `verify_brief`, ADR 0031).

use std::path::Path;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ErrorData, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::analysis::{MAX_PLANS, RefactoringBrief, TargetInvariants};
use svelo_engine::{
    build_project_brief, build_repair_plan_brief, empty_analysis_error, read_brief_file,
    render_brief_markdown, verify_project_brief, verify_project_invariants,
};

use crate::mcp::server::{SveloTools, insight_error};
use crate::mcp::tools;

/// Input of the `simulate` tool (T40 `{ ops }`; ADR 0031 brief & repair-plan extensions).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct SimulateParams {
    /// Project directory inside the server root.
    pub path: Option<String>,
    /// The virtual refactoring ops, applied in order.
    pub ops: Vec<tools::SimOpWire>,
    /// Cycle ID (e.g. `scc-1`) to simulate a ranked repair plan instead of `ops`.
    pub cycle_id: Option<String>,
    /// 1-based repair plan index when `cycle_id` is set (1..=3, default 1).
    pub plan_index: Option<usize>,
    /// Return a paginated executable Refactoring Brief instead of a SimDelta.
    pub brief: Option<bool>,
    /// Brief format when `brief: true`: `"json"` (default) or `"md"`.
    pub brief_format: Option<String>,
    /// Pagination offset when `brief: true`.
    pub offset: Option<usize>,
    /// Page size when `brief: true`.
    pub limit: Option<usize>,
    /// Revision returned on page 0 when continuing `brief: true` pagination.
    pub expected_revision: Option<String>,
}

/// Input of the `verify_brief` tool.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct VerifyBriefParams {
    /// Project directory inside the server root.
    pub path: Option<String>,
    /// Brief JSON file inside the server root (mutually exclusive with `target_invariants`).
    pub brief_path: Option<String>,
    /// Inline TargetInvariants from `simulate` (mutually exclusive with `brief_path`).
    pub target_invariants: Option<Value>,
    /// View depth used with inline `target_invariants` (defaults to config depth).
    pub view_depth: Option<u32>,
}

/// Request arguments forwarded from `simulate`.
pub(crate) struct BriefSimRequest<'a> {
    pub path: Option<&'a str>,
    pub ops: &'a [tools::SimOpWire],
    pub cycle_id: Option<&'a str>,
    pub plan_index: Option<usize>,
    pub brief: bool,
    pub brief_format: Option<&'a str>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    pub expected_revision: Option<&'a str>,
}

#[tool_router(router = brief_router, vis = "pub(crate)")]
impl SveloTools {
    #[tool(
        description = "Verify an executable Refactoring Brief (via brief_path inside the server root, or inline target_invariants from simulate) against the current repository. Checks resolved cycles, removed edges, moves/merges, and structural regressions without relying on positional scc-N IDs. Read-only, bounded 4 KiB."
    )]
    pub(crate) async fn verify_brief(
        &self,
        Parameters(params): Parameters<VerifyBriefParams>,
    ) -> Result<String, ErrorData> {
        run_verify_brief(&self.root, &params).map(|s| self.finish_json_str(s))
    }
}

pub(crate) fn run_verify_brief(
    server_root: &Path,
    params: &VerifyBriefParams,
) -> Result<String, ErrorData> {
    match (&params.brief_path, &params.target_invariants) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(tools::invalid_params(
                "provide exactly one of `brief_path` or `target_invariants`",
            ));
        }
        _ => {}
    }
    if let Some(bp) = params.brief_path.as_deref() {
        if bp.is_empty() || bp.contains('\0') {
            return Err(tools::invalid_params("brief_path must be non-empty"));
        }
        let resolved = tools::resolve_file_in_root(server_root, Path::new(bp), false)?;
        let brief = read_brief_file(&resolved).map_err(insight_error)?;
        let run = tools::analyze_run(server_root, params.path.as_deref())?;
        if let Some(msg) = empty_analysis_error(&run.root, &run.file_graph) {
            return Err(tools::invalid_params(msg));
        }
        let res =
            verify_project_brief(&brief, &run.loaded, &run.file_graph).map_err(insight_error)?;
        return Ok(tools::guarded(&res).to_string());
    }
    let raw = params.target_invariants.clone().expect("checked above");
    let inv: TargetInvariants = serde_json::from_value(raw)
        .map_err(|err| tools::invalid_params(format!("invalid target_invariants: {err}")))?;
    let run = tools::analyze_run(server_root, params.path.as_deref())?;
    if let Some(msg) = empty_analysis_error(&run.root, &run.file_graph) {
        return Err(tools::invalid_params(msg));
    }
    let depth = params.view_depth.unwrap_or(run.loaded.config.modules.depth);
    let res = verify_project_invariants("inline", &inv, depth, &run.loaded, &run.file_graph)
        .map_err(insight_error)?;
    Ok(tools::guarded(&res).to_string())
}

#[derive(Clone, Copy)]
enum BriefFormat {
    Json,
    Markdown,
}

fn validate_sim_request(req: &BriefSimRequest<'_>) -> Result<BriefFormat, ErrorData> {
    let has_ops = !req.ops.is_empty();
    let has_cycle = req.cycle_id.is_some();
    if has_ops && has_cycle {
        return Err(tools::invalid_params(
            "provide either `ops` or `cycle_id`, not both",
        ));
    }
    if !has_ops && !has_cycle {
        return Err(tools::invalid_params("no ops: pass `ops` or `cycle_id`"));
    }
    if let Some(idx) = req.plan_index
        && !(1..=MAX_PLANS).contains(&idx)
    {
        return Err(tools::invalid_params(format!(
            "plan_index must be 1..={MAX_PLANS}"
        )));
    }
    match req.brief_format.unwrap_or("json") {
        "json" => Ok(BriefFormat::Json),
        "md" | "markdown" => Ok(BriefFormat::Markdown),
        other => Err(tools::invalid_params(format!(
            "unknown brief_format {other:?}: expected \"json\" or \"md\""
        ))),
    }
}

fn build_brief_for_run(
    run: &tools::Run,
    req: &BriefSimRequest<'_>,
) -> Result<RefactoringBrief, ErrorData> {
    if let Some(cycle_id) = req.cycle_id {
        build_repair_plan_brief(
            &run.root,
            &run.loaded,
            &run.file_graph,
            &run.report,
            cycle_id,
            req.plan_index.unwrap_or(1),
        )
        .map_err(insight_error)
    } else {
        let ops: Vec<_> = req.ops.iter().map(tools::SimOpWire::to_sim_op).collect();
        build_project_brief(&run.root, &run.loaded, &run.file_graph, &ops, None)
            .map_err(insight_error)
    }
}

pub(crate) fn run_simulate(
    server_root: &Path,
    req: &BriefSimRequest<'_>,
) -> Result<String, ErrorData> {
    let format = validate_sim_request(req)?;
    let run = tools::analyze_run(server_root, req.path)?;
    if !req.brief {
        let ops: Vec<_> = if req.cycle_id.is_some() {
            let brief = build_brief_for_run(&run, req)?;
            brief.operations.into_iter().map(|o| o.op).collect()
        } else {
            req.ops.iter().map(tools::SimOpWire::to_sim_op).collect()
        };
        let value = tools::simulate_value(&run.file_graph, &run.loaded, &ops)?;
        return Ok(tools::guarded(&value).to_string());
    }
    let brief = build_brief_for_run(&run, req)?;
    let revision = format!(
        "{}:{}",
        brief.brief_id, brief.created_from.base_graph_fingerprint
    );
    check_revision(&revision, req.offset.unwrap_or(0), req.expected_revision)?;
    let page = match format {
        BriefFormat::Json => brief_json_page(&brief, &revision, req.offset, req.limit)?,
        BriefFormat::Markdown => brief_markdown_page(&brief, &revision, req.offset, req.limit)?,
    };
    Ok(page.to_string())
}

fn check_revision(revision: &str, offset: usize, expected: Option<&str>) -> Result<(), ErrorData> {
    if expected.is_some_and(|v| v != revision) || (offset > 0 && expected.is_none()) {
        return Err(tools::invalid_params(
            "brief revision changed or expected_revision missing; restart at offset 0",
        ));
    }
    Ok(())
}

fn flatten_brief_records(brief: &RefactoringBrief) -> Vec<Value> {
    let mut rows = Vec::new();
    for (idx, op) in brief.operations.iter().enumerate() {
        rows.push(json!({
            "kind": "operation",
            "index": idx,
            "op": op.op,
            "summary": op.summary,
            "affected_files": op.affected_files,
            "reference_count": op.reference_count,
            "reference_lower_bound": op.reference_lower_bound,
            "evidence_total": op.evidence.len(),
            "evidence_truncated": op.evidence_truncated,
        }));
        for r in &op.evidence {
            rows.push(json!({
                "kind": "evidence",
                "op_index": idx,
                "file": r.file,
                "line": r.line,
                "raw": r.raw,
            }));
        }
    }
    for m in &brief.boundaries.affected_modules {
        rows.push(json!({"kind": "affected_module", "module": m}));
    }
    for rule in &brief.boundaries.allowed_dependencies {
        rows.push(json!({"kind": "allowed_dependency", "rule": rule}));
    }
    for rule in &brief.boundaries.forbidden_dependencies {
        rows.push(json!({"kind": "forbidden_dependency", "rule": rule}));
    }
    for rule in &brief.boundaries.active_rules {
        rows.push(json!({"kind": "active_rule", "rule": rule}));
    }
    rows.push(json!({"kind": "verification", "commands": brief.verification}));
    for lim in &brief.limitations {
        rows.push(json!({"kind": "limitation", "message": lim}));
    }
    rows
}

fn json_len(v: &Value) -> usize {
    serde_json::to_vec(v).expect("JSON value").len()
}

fn json_page_envelope(
    brief: &RefactoringBrief,
    revision: &str,
    offset: usize,
    total: usize,
) -> Value {
    if offset == 0 {
        json!({
            "schema_version": brief.schema_version,
            "revision": revision,
            "brief_id": brief.brief_id,
            "title": brief.title,
            "created_from": brief.created_from,
            "target_invariants": brief.target_invariants,
            "total": total,
            "offset": offset,
            "processed": 0,
            "returned": 0,
            "next_offset": Value::Null,
            "truncated": false,
            "items": [],
        })
    } else {
        json!({
            "revision": revision,
            "brief_id": brief.brief_id,
            "total": total,
            "offset": offset,
            "processed": 0,
            "returned": 0,
            "next_offset": Value::Null,
            "truncated": false,
            "items": [],
        })
    }
}

fn brief_json_page(
    brief: &RefactoringBrief,
    revision: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<Value, ErrorData> {
    let limit = limit.unwrap_or(crate::mcp::server::DEFAULT_LIMIT);
    if !(1..=200).contains(&limit) {
        return Err(tools::invalid_params("limit must be 1..=200"));
    }
    let rows = flatten_brief_records(brief);
    let total = rows.len();
    let offset = offset.unwrap_or(0).min(total);
    let mut reply = json_page_envelope(brief, revision, offset, total);
    let mut processed = 0usize;
    let mut returned = 0usize;
    let mut omitted = false;
    for (rel_idx, row) in rows.into_iter().skip(offset).take(limit).enumerate() {
        reply["items"].as_array_mut().unwrap().push(row);
        if json_len(&reply) > tools::MAX_RESPONSE_BYTES - 96 {
            reply["items"].as_array_mut().unwrap().pop();
            if processed > 0 {
                break;
            }
            reply["items"].as_array_mut().unwrap().push(json!({
                "omitted": true,
                "index": offset + rel_idx,
                "reason": "record exceeds 4 KiB response budget"
            }));
            processed = 1;
            omitted = true;
            break;
        }
        processed += 1;
        returned += 1;
    }
    let next = offset + processed;
    reply["processed"] = processed.into();
    reply["returned"] = returned.into();
    reply["next_offset"] = if next < total {
        next.into()
    } else {
        Value::Null
    };
    reply["truncated"] = (offset > 0 || next < total || omitted).into();
    if json_len(&reply) > tools::MAX_RESPONSE_BYTES {
        return Ok(tools::guarded(&reply));
    }
    Ok(reply)
}

fn md_page_reply(
    brief: &RefactoringBrief,
    revision: &str,
    chars: &[char],
    offset: usize,
    take: usize,
) -> Value {
    let total = chars.len();
    let slice: String = chars[offset..offset + take].iter().collect();
    let next = offset + take;
    let next_val = if next < total {
        json!(next)
    } else {
        Value::Null
    };
    if offset == 0 {
        json!({
            "schema_version": brief.schema_version,
            "revision": revision,
            "brief_id": brief.brief_id,
            "view_depth": brief.created_from.view_depth,
            "target_invariants": brief.target_invariants,
            "format": "md",
            "offset": offset,
            "total_chars": total,
            "returned_chars": take,
            "next_offset": next_val,
            "truncated": next < total,
            "markdown": slice,
        })
    } else {
        json!({
            "revision": revision,
            "brief_id": brief.brief_id,
            "format": "md",
            "offset": offset,
            "total_chars": total,
            "returned_chars": take,
            "next_offset": next_val,
            "truncated": offset > 0 || next < total,
            "markdown": slice,
        })
    }
}

fn brief_markdown_page(
    brief: &RefactoringBrief,
    revision: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<Value, ErrorData> {
    let limit = limit.unwrap_or(2000);
    if !(1..=2000).contains(&limit) {
        return Err(tools::invalid_params("limit must be 1..=2000 for md"));
    }
    let text = render_brief_markdown(brief);
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    let offset = offset.unwrap_or(0).min(total);
    let mut low = 0usize;
    let mut high = limit.min(total - offset);
    while low < high {
        let mid = (low + high).div_ceil(2);
        let candidate = md_page_reply(brief, revision, &chars, offset, mid);
        if json_len(&candidate) <= tools::MAX_RESPONSE_BYTES {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let reply = md_page_reply(brief, revision, &chars, offset, low);
    if json_len(&reply) > tools::MAX_RESPONSE_BYTES {
        return Ok(tools::guarded(&reply));
    }
    Ok(reply)
}
