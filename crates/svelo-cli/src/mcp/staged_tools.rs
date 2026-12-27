use crate::mcp::engineering_tools::EngineeringParams;
use rmcp::{ErrorData, schemars};
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::core::StagedArchitectureDiff;
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct StagedDiffParams {
    #[serde(flatten)]
    pub page: EngineeringParams,
    /// Commit to compare against; defaults to HEAD.
    pub base: Option<String>,
    /// Return the revision from page one on every subsequent page.
    pub expected_revision: Option<String>,
}
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct CompareParams {
    pub path: Option<String>,
    #[serde(default = "default_head")]
    pub base: String,
    /// Optional right-hand branch/tag/commit; otherwise uses the working tree.
    pub target: Option<String>,
    /// Compare `base` against the staged Git index (excludes `target`).
    #[serde(default)]
    pub staged: Option<bool>,
    /// Substring filter when `staged: true`.
    #[serde(default)]
    pub query: Option<String>,
    /// First record offset when `staged: true`.
    #[serde(default)]
    pub offset: Option<usize>,
    /// Max records when `staged: true` (1..=200).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Revision from page 0 when continuing `staged: true` pagination.
    #[serde(default)]
    pub expected_revision: Option<String>,
}

pub(crate) fn default_head() -> String {
    "HEAD".to_string()
}

pub fn run_staged(
    server_root: &std::path::Path,
    params: &StagedDiffParams,
) -> Result<String, ErrorData> {
    run_staged_with_format(
        server_root,
        params,
        crate::mcp::profile::McpResponseFormat::Json,
    )
}

pub fn run_staged_with_format(
    server_root: &std::path::Path,
    params: &StagedDiffParams,
    format: crate::mcp::profile::McpResponseFormat,
) -> Result<String, ErrorData> {
    crate::mcp::engineering_tools::validate(&params.page)?;
    let root = crate::mcp::tools::resolve_root(server_root, params.page.path.as_deref())?;
    let base = params.base.as_deref().unwrap_or("HEAD");
    if base.len() > 512 || base.contains('\0') {
        return Err(crate::mcp::tools::invalid_params(
            "base must be a Git commit reference of at most 512 bytes",
        ));
    }
    let diff = svelo_engine::compare_staged(&root, base, None)
        .map_err(crate::mcp::server::insight_error)?;
    value_with_format(&diff, params, format).map(|v| v.to_string())
}

fn push_staged_edges(rows: &mut Vec<Value>, diff: &StagedArchitectureDiff) {
    for (kind, edges) in [
        ("added_edge", &diff.added_edges),
        ("removed_edge", &diff.removed_edges),
        ("changed_edge", &diff.changed_edges),
    ] {
        for e in edges {
            rows.push(json!({"kind":kind,"from":e.from,"to":e.to,"before_total":e.before.len(),"after_total":e.after.len()}));
            for (side, refs) in [("base", &e.before), ("index", &e.after)] {
                for r in refs {
                    rows.push(json!({"kind":"edge_evidence","side":side,"from":e.from,"to":e.to,"evidence":r}));
                }
            }
        }
    }
}

fn push_staged_findings(rows: &mut Vec<Value>, diff: &StagedArchitectureDiff) {
    for (kind, findings) in [
        ("new_finding", &diff.new_findings),
        ("resolved_finding", &diff.resolved_findings),
    ] {
        for f in findings {
            rows.push(json!({"kind":kind,"id":f.id,"finding_kind":f.kind,"severity":f.severity,"message":f.message,"nodes_total":f.nodes.len()}));
            for node in &f.nodes {
                rows.push(json!({"kind":"finding_node","change":kind,"finding":f.id,"node":node}));
            }
            for e in &f.evidence {
                rows.push(
                    json!({"kind":"finding_evidence","change":kind,"finding":f.id,"evidence":e}),
                );
            }
        }
    }
}

fn push_staged_diagnostics(rows: &mut Vec<Value>, diff: &StagedArchitectureDiff) {
    for (side, graph) in [("base", &diff.base_graph), ("index", &diff.staged_graph)] {
        if let Some(coverage) = &graph.semantic {
            for diagnostic in &coverage.diagnostics {
                rows.push(json!({"kind":"coverage_diagnostic","side":side,"message":diagnostic}));
            }
        }
    }
    for message in &diff.limitations {
        rows.push(json!({"kind":"limitation","message":message}));
    }
}

pub fn value_with_format(
    diff: &StagedArchitectureDiff,
    params: &StagedDiffParams,
    format: crate::mcp::profile::McpResponseFormat,
) -> Result<Value, ErrorData> {
    let revision = format!("{}:{}", diff.base_commit, diff.index_fingerprint);
    if params
        .expected_revision
        .as_ref()
        .is_some_and(|v| v != &revision)
        || (params.page.offset.unwrap_or(0) > 0 && params.expected_revision.is_none())
    {
        return Err(crate::mcp::tools::invalid_params(
            "staged comparison changed or expected_revision missing; restart from offset 0",
        ));
    }
    let mut rows = vec![];
    for (kind, nodes) in [
        ("added_node", &diff.added_nodes),
        ("removed_node", &diff.removed_nodes),
    ] {
        for node in nodes {
            rows.push(json!({"kind":kind,"node":node}));
        }
    }
    push_staged_edges(&mut rows, diff);
    push_staged_findings(&mut rows, diff);
    push_staged_diagnostics(&mut rows, diff);
    let query = params.page.query.as_deref().unwrap_or("").to_lowercase();
    crate::mcp::engineering_tools::page_with_format(
        "ready",
        json!({"revision":revision,"definition":diff.definition,"target":"index","base_commit":diff.base_commit,"policy_source":diff.policy_source,"added_edges":diff.added_edges.len(),"removed_edges":diff.removed_edges.len(),"changed_edges":diff.changed_edges.len(),"new_findings":diff.new_findings.len(),"resolved_findings":diff.resolved_findings.len(),"base_semantic_status":diff.base_graph.semantic.as_ref().map(|s|&s.status),"index_semantic_status":diff.staged_graph.semantic.as_ref().map(|s|&s.status)}),
        rows.iter()
            .filter(|r| query.is_empty() || r.to_string().to_lowercase().contains(&query)),
        &params.page,
        |r| r.clone(),
        format,
    )
}
