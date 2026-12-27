//! Core graph, gate, drill-down, simulation, staged diff, and trend MCP tools.

use std::collections::BTreeMap;
use std::path::Path;

use rmcp::ErrorData;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use serde_json::{Value, json};
use svelo_engine::Level;
use svelo_engine::core::{Cut, Finding, FindingKind, Graph, NodeKind, Report, Severity, aggregate};

use crate::mcp::base_params::{
    BaselineDiffParams, ConfigViewParams, CycleGetParams, CyclesListParams, DsmParams,
    EdgeEvidenceParams, GraphExpandParams, MetricsParams, NeighborhoodParams, ScanParams,
    SuggestCutsParams, TrendParams, paginate,
};
use crate::mcp::brief_tools::{self, SimulateParams};
use crate::mcp::incremental_tools::{self, CheckParams};
use crate::mcp::server::{DEFAULT_LIMIT, SveloTools, parse_level};
use crate::mcp::staged_tools::{self, StagedDiffParams};
use crate::mcp::tools;

/// Upper bound of `sample_nodes` per cycle entry (Kap. 10.2).
const SAMPLE_NODES: usize = 5;

#[tool_router(router = base_router, vis = "pub(crate)")]
impl SveloTools {
    #[tool(
        description = "Compare HEAD (or base commit) with the complete staged Git index, including partially staged files. Never includes unstaged or untracked source changes. Returns new/resolved architecture findings, changed dependencies and source evidence in bounded pages. Supply metadata.revision as expected_revision after the first page. Both sides use the staged policy. Read-only; no checkout, stash, build or index mutation."
    )]
    pub(crate) async fn staged_architecture_diff(
        &self,
        Parameters(params): Parameters<StagedDiffParams>,
    ) -> Result<String, ErrorData> {
        staged_tools::run_staged(&self.root, &params)
    }

    /// Count nodes, edges, languages, SCCs and warnings (Kap. 10.2 `scan`).
    #[tool(
        description = "Count nodes, edges, languages, SCCs, largest SCC and warnings of the project (implicit cached scan). Example: {\"level\": \"module\"}."
    )]
    pub(crate) async fn scan(
        &self,
        Parameters(params): Parameters<ScanParams>,
    ) -> Result<String, ErrorData> {
        let level = parse_level(params.level.as_deref())?;
        let (graph, report) = self.analyze(params.path.as_deref(), level)?;
        Ok(scan_counts(&graph, &report).to_string())
    }

    /// Paginated list of cycle findings (Kap. 10.2 `cycles_list`).
    #[tool(
        description = "List cycle findings as {id, size, sample_nodes, edge_count}, paginated with limit (default 20) and offset, plus total/truncated/next_offset. Example: {\"limit\": 5, \"offset\": 0, \"within\": \"app\"}."
    )]
    pub(crate) async fn cycles_list(
        &self,
        Parameters(params): Parameters<CyclesListParams>,
    ) -> Result<String, ErrorData> {
        let level = parse_level(params.level.as_deref())?;
        let (_graph, report) = self.analyze(params.path.as_deref(), level)?;
        let mut findings: Vec<&Finding> = report
            .findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::Cycle)
            .collect();
        if let Some(within) = params.within.as_deref() {
            findings.retain(|finding| inside_module(finding, within));
        }
        let total = findings.len();
        let limit = params.limit.unwrap_or(DEFAULT_LIMIT).min(200);
        let offset = params.offset.unwrap_or(0);
        let (page, truncated, next_offset) = paginate(&findings, offset, limit);
        let cycles: Vec<Value> = page
            .into_iter()
            .map(|finding| cycle_summary(finding))
            .collect();
        let mut reply = tools::guarded(&json!({
            "total": total,
            "truncated": truncated,
            "next_offset": next_offset,
            "cycles": cycles,
            "semantic": tools::semantic_coverage_value(&report),
        }));
        let kept = reply["cycles"].as_array().map_or(0, Vec::len);
        if offset.saturating_add(kept) < total {
            reply["truncated"] = json!(true);
            reply["next_offset"] = json!(offset.saturating_add(kept));
        }
        Ok(reply.to_string())
    }

    /// SCC detail for one cycle (Kap. 10.2 `cycle_get`).
    #[tool(
        description = "SCC detail for one cycle: member nodes, internal edges with their import-site refs (file, line, raw) and the suggested cuts. Pass the `level` the id was listed at (default module). Example: {\"cycle_id\": \"scc-1\", \"level\": \"file\"}."
    )]
    pub(crate) async fn cycle_get(
        &self,
        Parameters(params): Parameters<CycleGetParams>,
    ) -> Result<String, ErrorData> {
        let cycle_id = tools::required_str(&params.cycle_id, "cycle_id")?;
        let level = parse_level(params.level.as_deref())?;
        let run = tools::Run::at(&self.root, params.path.as_deref(), level)?;
        // `file-`/`module-` ids are the deny_cycles gate view of the other level.
        let module_view;
        let graph = if cycle_id.starts_with("file-") {
            &run.file_graph
        } else if cycle_id.starts_with("module-") && level == Level::File {
            let depth = run.loaded.config.modules.depth as usize;
            module_view = aggregate(&run.file_graph, &Cut::at_depth(&run.file_graph, depth));
            &module_view
        } else {
            &run.view
        };
        let value = tools::cycle_get_value(&run.report, graph, cycle_id)?;
        Ok(tools::guarded(&value).to_string())
    }

    /// Compact gate answer (Kap. 10.2 `check`).
    #[tool(
        description = "Gate answer {status, summary, counts, findings}: status is fail on any Error finding unless a baseline accepts its cycle. Optional `changed` runs a fast incremental check on specific changed file paths inside the root. Optional fail_on_goal_findings evaluates all declared [[architecture.goals]]. Example: {\"use_baseline\": true} or {\"changed\": [\"src/app/order.ts\"]}."
    )]
    pub(crate) async fn check(
        &self,
        Parameters(params): Parameters<CheckParams>,
    ) -> Result<String, ErrorData> {
        if let Some(changed) = params.changed.as_deref().filter(|c| !c.is_empty()) {
            if params.fail_on_goal_findings == Some(true) {
                return Err(tools::invalid_params(
                    "changed cannot be combined with fail_on_goal_findings",
                ));
            }
            return incremental_tools::run_check_changed(
                &self.root,
                params.path.as_deref(),
                changed,
                params.use_baseline.unwrap_or(false),
            )
            .map(|s| self.finish_json_str(s));
        }
        let mut run = tools::analyze_run(&self.root, params.path.as_deref())?;
        if let Some(message) = svelo_engine::empty_analysis_error(&run.root, &run.file_graph) {
            return Err(tools::invalid_params(message));
        }
        let baseline = params
            .use_baseline
            .unwrap_or(false)
            .then(|| {
                let path = tools::resolve_file_in_root(
                    &run.root,
                    Path::new(&run.loaded.config.rules.baseline),
                    false,
                )?;
                tools::read_baseline(&path)
            })
            .transpose()?;
        let server_root = tools::resolve_root(&self.root, None)?;
        let mut gates = svelo_engine::check_gate_findings_in(
            &run.root,
            &run.loaded.config,
            &run.file_graph,
            &run.report,
            Some(&server_root),
        );
        if params.fail_on_goal_findings.unwrap_or(false) {
            gates.retain(|f| f.kind != FindingKind::QualityGoal);
            gates.extend(svelo_engine::goal_gate_findings(
                &run.root,
                &run.loaded.config,
                &run.file_graph,
                &run.report,
                true,
            ));
        }
        run.report.findings.extend(gates);
        svelo_engine::apply_convention_baseline(&mut run.report.findings, baseline.as_ref());
        svelo_engine::apply_fitness_baseline(&mut run.report.findings, baseline.as_ref());
        svelo_engine::apply_goal_baseline(&mut run.report.findings, baseline.as_ref());
        let notes = svelo_engine::view_notes(&run.root, &run.loaded.config)
            .map_err(tools::invalid_params)?;
        let answer = tools::check_value(&run.report, baseline.as_ref(), &notes);
        Ok(self.finish_json(tools::guarded(&answer)))
    }

    /// Module metrics rows (Kap. 10.2 `metrics`).
    #[tool(
        description = "Top modules by instability (fan_in, fan_out, instability, in_cycle), or the single row of one module. Example: {\"top\": 10}."
    )]
    pub(crate) async fn metrics(
        &self,
        Parameters(params): Parameters<MetricsParams>,
    ) -> Result<String, ErrorData> {
        let run = tools::analyze_run(&self.root, params.path.as_deref())?;
        let top = params.top.unwrap_or(DEFAULT_LIMIT);
        let value = tools::metrics_value(&run.report, params.module.as_deref(), top)?;
        Ok(tools::guarded(&value).to_string())
    }

    /// Local-BFS context around a module (Kap. 10.2 `module_neighborhood`).
    #[tool(
        description = "Small subgraph around a module: node names reached by at most depth BFS hops in direction (both, in or out) and the edges between them. Example: {\"module\": \"app\", \"depth\": 1, \"direction\": \"both\"}."
    )]
    pub(crate) async fn module_neighborhood(
        &self,
        Parameters(params): Parameters<NeighborhoodParams>,
    ) -> Result<String, ErrorData> {
        let module = tools::required_str(&params.module, "module")?;
        let run = tools::analyze_run(&self.root, params.path.as_deref())?;
        let direction = tools::parse_direction(params.direction.as_deref())?;
        let value =
            tools::neighborhood_value(&run.view, module, params.depth.unwrap_or(1), direction)?;
        Ok(tools::guarded(&value).to_string())
    }

    /// All import sites of one edge (Kap. 10.2 `edge_evidence`).
    #[tool(
        description = "Every import site (file, line, raw) backing a module edge from -> to. Example: {\"from\": \"app\", \"to\": \"domain\"}."
    )]
    pub(crate) async fn edge_evidence(
        &self,
        Parameters(params): Parameters<EdgeEvidenceParams>,
    ) -> Result<String, ErrorData> {
        let from = tools::required_str(&params.from, "from")?;
        let to = tools::required_str(&params.to, "to")?;
        let run = tools::analyze_run(&self.root, params.path.as_deref())?;
        let value = tools::edge_evidence_value(&run.view, from, to)?;
        Ok(tools::guarded(&value).to_string())
    }

    /// Ranked cut candidates for a cycle (Kap. 10.2 `suggest_cuts`).
    #[tool(
        description = "Ranked edges to cut for one cycle, with score and reason (dependency-inversion hint). Pass the `level` the id was listed at (default module). Example: {\"cycle_id\": \"scc-1\", \"max\": 3}."
    )]
    pub(crate) async fn suggest_cuts(
        &self,
        Parameters(params): Parameters<SuggestCutsParams>,
    ) -> Result<String, ErrorData> {
        let cycle_id = tools::required_str(&params.cycle_id, "cycle_id")?;
        let level = parse_level(params.level.as_deref())?;
        let run = tools::Run::at(&self.root, params.path.as_deref(), level)?;
        let mut value = tools::suggest_cuts_value(&run.report, cycle_id, params.max)?;
        // As `svelo suggest --plans`; the id was checked just above.
        let finding = run.report.findings.iter().find(|f| f.id == cycle_id);
        if let (Some(true), Some(finding)) = (params.plans, finding) {
            let plans = svelo_engine::analysis::plan_cycle_repairs(
                &run.file_graph,
                &finding.nodes,
                svelo_engine::analysis::DEFAULT_MAX_EXAMINED,
            )
            .map_err(|err| ErrorData::internal_error(format!("repair plans: {err}"), None))?;
            value["plans"] = json!(plans);
        }
        Ok(tools::guarded(&value).to_string())
    }

    /// Added/resolved cycles vs the baseline (Kap. 10.2 `baseline_diff`).
    #[tool(
        description = "Cycles added (new_cycles) and resolved (removed_cycles) against the baseline JSON, with status ok or found. Example: {\"path\": \".\"}."
    )]
    pub(crate) async fn baseline_diff(
        &self,
        Parameters(params): Parameters<BaselineDiffParams>,
    ) -> Result<String, ErrorData> {
        let run = tools::analyze_run(&self.root, params.path.as_deref())?;
        let declared = match params.file.as_deref() {
            Some(file) => file.to_string(),
            None => run.loaded.config.rules.baseline.clone(),
        };
        let path = tools::resolve_file_in_root(&run.root, Path::new(&declared), false)?;
        let value = tools::baseline_diff_value(&run.report, &path)?;
        Ok(tools::guarded(&value).to_string())
    }

    /// Effective config with provenance (Kap. 10.2 `config_view`).
    #[tool(
        description = "Effective config with per-section provenance (declared, derived, default, mixed) and the merged layer list with each layer's origin. Example: {\"section\": \"layers\"}."
    )]
    pub(crate) async fn config_view(
        &self,
        Parameters(params): Parameters<ConfigViewParams>,
    ) -> Result<String, ErrorData> {
        let run = tools::analyze_run(&self.root, params.path.as_deref())?;
        let value = tools::config_view_value(
            &run.file_graph,
            &run.report,
            &run.loaded,
            params.section.as_deref(),
        )?;
        Ok(tools::guarded(&value).to_string())
    }

    /// One drill-down level with aggregated edges (T40, Kap. 10.2
    /// `graph_expand`).
    #[tool(
        description = "Drill down one level: the direct children of `node` plus the aggregated edges of the resulting zoomed view (ref counts). Stateless — pass the module names you already expanded as `expanded` so the answer reflects the whole drill-down. Example: {\"node\": \"app\", \"expanded\": [\"domain\"]}."
    )]
    pub(crate) async fn graph_expand(
        &self,
        Parameters(params): Parameters<GraphExpandParams>,
    ) -> Result<String, ErrorData> {
        let node = tools::required_str(&params.node, "node")?;
        let run = tools::analyze_run(&self.root, params.path.as_deref())?;
        let value =
            tools::graph_expand_value(&run.file_graph, &run.loaded, node, &params.expanded)?;
        Ok(tools::guarded(&value).to_string())
    }

    /// Dependency-structure matrix of the module view (T40, Kap. 10.2
    /// `dsm`; T38 JSON keys `order`/`cells`).
    #[tool(
        description = "Dependency-structure matrix of the effective module view: {\"order\": [names], \"cells\": [[row, col, weight, cyclic]]}, sinks first, cycle members adjacent. Optional `expanded` zooms modules in first, `within` shows exactly the direct children of one module. Example: {\"within\": \"app\"}."
    )]
    pub(crate) async fn dsm(
        &self,
        Parameters(params): Parameters<DsmParams>,
    ) -> Result<String, ErrorData> {
        let run = tools::analyze_run(&self.root, params.path.as_deref())?;
        let value = tools::dsm_value(
            &run.file_graph,
            &run.loaded,
            &params.expanded,
            params.within.as_deref(),
        )?;
        Ok(tools::guarded(&value).to_string())
    }

    /// Virtual refactorings without touching the graph (T40, Kap. 10.2
    /// `simulate`; ADR 0031 optional `brief: true` & `cycle_id`).
    #[tool(
        description = "Apply virtual refactoring ops (or a cycle repair plan via cycle_id/plan_index) to a copy of the graph. Without brief=true, returns the frozen T37 SimDelta. With brief=true, returns a paginated 4 KiB executable Refactoring Brief (brief_format json or md) with target_invariants on page 0. Read-only; files on disk are never changed."
    )]
    pub(crate) async fn simulate(
        &self,
        Parameters(params): Parameters<SimulateParams>,
    ) -> Result<String, ErrorData> {
        brief_tools::run_simulate(
            &self.root,
            &brief_tools::BriefSimRequest {
                path: params.path.as_deref(),
                ops: &params.ops,
                cycle_id: params.cycle_id.as_deref(),
                plan_index: params.plan_index,
                brief: params.brief.unwrap_or(false),
                brief_format: params.brief_format.as_deref(),
                offset: params.offset,
                limit: params.limit,
                expected_revision: params.expected_revision.as_deref(),
            },
        )
        .map(|s| self.finish_json_str(s))
    }

    /// Snapshot history as a time series (T41, Kap. 9/10.2 `trend`).
    #[tool(
        description = "The snapshot history written by `svelo snapshot`: {path?, last?}, oldest-first rows with git sha, tag, cycles, largest SCC, ACD and edge count; `last` keeps only the N newest rows (0 or absent = all). Reads .svelo/history — no analysis. Example: {\"last\": 10}."
    )]
    pub(crate) async fn trend(
        &self,
        Parameters(params): Parameters<TrendParams>,
    ) -> Result<String, ErrorData> {
        let root = tools::resolve_root(&self.root, params.path.as_deref())?;
        let value = tools::trend_value(&root, params.last.unwrap_or(0));
        Ok(tools::guarded(&value).to_string())
    }
}

/// Kap. 10.2 `scan` output — counts only, never the raw graph.
pub(crate) fn scan_counts(graph: &Graph, report: &Report) -> Value {
    let mut languages: BTreeMap<&str, u32> = BTreeMap::new();
    for node in &graph.nodes {
        if node.kind == NodeKind::File
            && let Some(lang) = &node.lang
        {
            *languages.entry(lang.as_str()).or_insert(0) += 1;
        }
    }
    let warnings = report
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Warning)
        .count();
    json!({
        "nodes": graph.nodes.len(),
        "edges": graph.edges.len(),
        "languages": languages,
        "sccs": report.summary.sccs,
        "largest_scc": report.summary.largest_scc,
        "warnings": warnings,
        "semantic": tools::semantic_coverage_value(report),
    })
}

/// Kap. 10.2 `cycles_list` entry: `{ id, size, sample_nodes[≤5], edge_count }`.
pub(crate) fn cycle_summary(finding: &Finding) -> Value {
    json!({
        "id": finding.id,
        "size": finding.nodes.len(),
        "sample_nodes": finding.nodes.iter().take(SAMPLE_NODES).collect::<Vec<_>>(),
        "edge_count": finding.edge_count,
    })
}

/// Whether at least one member of `finding` is `within` itself or below it
/// in the module tree (module names are `/`-joined paths).
pub(crate) fn inside_module(finding: &Finding, within: &str) -> bool {
    finding.nodes.iter().any(|node| {
        node == within
            || node
                .strip_prefix(within)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}
