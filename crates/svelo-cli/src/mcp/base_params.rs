//! Input parameter schemas and pagination helper for the base MCP tools.

use rmcp::schemars;
use serde::Deserialize;

// --------------------------------------------------------------- tool inputs

/// Input of the `scan` tool (Kap. 10.2: `{ path?, level? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ScanParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// `"module"` (default) or `"file"`.
    pub level: Option<String>,
}

/// Input of the `cycles_list` tool (Kap. 10.2:
/// `{ path?, level?, within?, limit?, offset? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct CyclesListParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// `"module"` (default) or `"file"`.
    pub level: Option<String>,
    /// Keep only cycles with at least one node inside this module (zoom).
    pub within: Option<String>,
    /// Page size; defaults to [`crate::mcp::server::DEFAULT_LIMIT`].
    pub limit: Option<usize>,
    /// Index of the first entry; defaults to `0`.
    pub offset: Option<usize>,
}

/// Input of the `cycle_get` tool (Kap. 10.2: `{ path?, cycle_id, level? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct CycleGetParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// The `scc-N` id from `cycles_list`.
    pub cycle_id: Option<String>,
    /// `"module"` (default) or `"file"`: the `cycles_list` level the id
    /// comes from.
    pub level: Option<String>,
}

/// Input of the `metrics` tool (Kap. 10.2: `{ path?, module?, top? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct MetricsParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Return only this module's row (error when unknown).
    pub module: Option<String>,
    /// Number of rows; defaults to [`crate::mcp::server::DEFAULT_LIMIT`].
    pub top: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct HotspotsParams {
    pub path: Option<String>,
    pub top: Option<usize>,
    pub since: Option<String>,
    pub level: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct InsightParams {
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ServiceTopologyParams {
    pub path: Option<String>,
    /// 2 to 16 project folders inside the server root (the first is the main project) whose Elasticsearch maps are merged into one picture with `origins` and `elasticsearch.projects`; excludes `path`.
    pub paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct CoChangeParams {
    pub path: Option<String>,
    pub since: Option<String>,
    pub min_shared: Option<u32>,
    pub min_ratio: Option<f64>,
    pub top: Option<usize>,
}

/// Input of the `module_neighborhood` tool (Kap. 10.2:
/// `{ path?, module, depth?, direction? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct NeighborhoodParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Center of the BFS (module name as in the view).
    pub module: Option<String>,
    /// Maximum hops; defaults to `1`, capped at `5`.
    pub depth: Option<usize>,
    /// `"both"` (default), `"in"` or `"out"`.
    pub direction: Option<String>,
}

/// Input of the `edge_evidence` tool (Kap. 10.2: `{ path?, from, to }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct EdgeEvidenceParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Source module of the edge.
    pub from: Option<String>,
    /// Target module of the edge.
    pub to: Option<String>,
}

/// Input of the `suggest_cuts` tool (Kap. 10.2: `{ path?, cycle_id, max? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct SuggestCutsParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// The `scc-N` id from `cycles_list`.
    pub cycle_id: Option<String>,
    /// `"module"` (default) or `"file"`: the `cycles_list` level the id
    /// comes from.
    pub level: Option<String>,
    /// Maximum number of cuts; all by default.
    pub max: Option<usize>,
    /// Also return up to three repair plans (sets of edges to remove
    /// together, with before/after SCC figures and evidence).
    pub plans: Option<bool>,
}

/// Input of the `baseline_diff` tool (Kap. 10.2: `{ path? }`, plus an
/// explicit `file` override for the baseline path).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct BaselineDiffParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Baseline JSON path; defaults to `[rules].baseline` of the config.
    /// Resolved against the server root; must stay inside it (F02).
    pub file: Option<String>,
}

/// Input of the `config_view` tool (Kap. 10.2: `{ path?, section? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ConfigViewParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Show only this section's provenance (`project`, `modules`,
    /// `layers`, `rules`, `review`, `store`, `services`).
    pub section: Option<String>,
}

/// Input of the `graph_expand` tool (T40: `{ path?, node, expanded? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct GraphExpandParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// The module to open (drill down one level).
    pub node: Option<String>,
    /// Module names the client has already expanded; the tool is
    /// stateless, so the client-held list is replayed on the effective
    /// zoom before `node` is opened.
    pub expanded: Vec<String>,
}

/// Input of the `dsm` tool (T40: `{ path?, expanded?, within? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct DsmParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Module names to zoom in on top of the effective view.
    pub expanded: Vec<String>,
    /// Show exactly the direct children of this module instead of the
    /// effective view.
    pub within: Option<String>,
}

/// Input of the `trend` tool (T41: `{ path?, last? }`) — reads
/// `<path>/.svelo/history` without running an analysis.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct TrendParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Keep only the N newest snapshots; `0` or absent means all.
    pub last: Option<usize>,
}

// ---------------------------------------------------------------- pagination

/// Pure pagination helper behind every list tool (Kap. 10.1): return the
/// window `items[offset..offset + limit]` as references, whether further
/// items follow (`truncated`) and the offset to request next
/// (`next_offset`, `None` when `truncated` is `false`).
///
/// An `offset` at or beyond the end yields an empty window and
/// `truncated == false`. A `limit` of `0` never returns items; `truncated`
/// then simply reports that the window is not at the end yet.
pub fn paginate<T>(items: &[T], offset: usize, limit: usize) -> (Vec<&T>, bool, Option<usize>) {
    let page: Vec<&T> = items.iter().skip(offset).take(limit).collect();
    let next = offset + page.len();
    let truncated = next < items.len();
    (page, truncated, truncated.then_some(next))
}
