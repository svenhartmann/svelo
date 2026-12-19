//! Cycle-safe O(V + E) BFS traversal, lazy analyzer planning and SHA-256 revision hashing (ADR 0028).
use crate::impact::graph_builder::ImpactGraph;
use crate::impact::target::ImpactOptions;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use svelo_core::{
    IMPACT_SCHEMA_VERSION, ImpactCoverage, ImpactDirection, ImpactGap, ImpactGapKind, ImpactLayer,
    ImpactNode, ImpactQueryDirection, ImpactReport, ImpactSelection, ImpactSummary, ImpactTarget,
};

/// Standard honest disclosure lines attached to every [`ImpactReport`].
pub const IMPACT_LIMITATIONS: &[&str] = &[
    "Static analysis only: absence of a reported edge never proves absence of runtime impact.",
    "Dynamic SQL, reflection, runtime service discovery and unmapped tests are reported as explicit gaps rather than zeros.",
    "Project text and identifiers are treated strictly as data, never as executable instructions.",
];

/// Lazy analyzer plan derived from requested layers, depth and target prefixes (ADR 0028 E8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequiredAnalyzers {
    pub graph: bool,
    pub calls: bool,
    pub services: bool,
    pub domain: bool,
    pub ui_flow: bool,
    pub contracts: bool,
    pub tests: bool,
}

impl RequiredAnalyzers {
    /// Computes the minimal set of static analyzers needed for `options` and `targets`.
    pub fn plan(options: &ImpactOptions, targets: &[ImpactTarget]) -> Self {
        let has_layer = |l: ImpactLayer| options.layers.is_empty() || options.layers.contains(&l);
        let depth_zero = options.max_depth == 0;
        let mut plan = if depth_zero {
            Self {
                graph: options.base.is_some(),
                calls: false,
                services: false,
                domain: false,
                ui_flow: false,
                contracts: false,
                tests: false,
            }
        } else {
            Self {
                graph: has_layer(ImpactLayer::Code)
                    || has_layer(ImpactLayer::Test)
                    || options.base.is_some(),
                calls: has_layer(ImpactLayer::Code),
                services: has_layer(ImpactLayer::Data)
                    || has_layer(ImpactLayer::Service)
                    || has_layer(ImpactLayer::Contract),
                domain: has_layer(ImpactLayer::Domain),
                ui_flow: has_layer(ImpactLayer::Ui) || has_layer(ImpactLayer::Service),
                contracts: has_layer(ImpactLayer::Contract) || has_layer(ImpactLayer::Service),
                tests: has_layer(ImpactLayer::Test),
            }
        };
        for target in targets {
            plan.include_target(target);
        }
        plan
    }

    fn include_target(&mut self, target: &ImpactTarget) {
        match target {
            ImpactTarget::Table { .. } | ImpactTarget::Column { .. } | ImpactTarget::Service(_) => {
                self.services = true;
            }
            ImpactTarget::File(_) => self.graph = true,
            ImpactTarget::Symbol(_) => {
                self.calls = true;
                self.domain = true;
            }
            ImpactTarget::Endpoint { .. } => {
                self.services = true;
                self.ui_flow = true;
                self.contracts = true;
            }
            ImpactTarget::Event(_) => self.domain = true,
            ImpactTarget::Screen(_) => self.ui_flow = true,
            ImpactTarget::Contract(_) => {
                self.services = true;
                self.contracts = true;
            }
            ImpactTarget::Unprefixed(_) => {
                self.graph = true;
                self.calls = true;
                self.services = true;
                self.domain = true;
                self.ui_flow = true;
                self.contracts = true;
            }
        }
    }
}

/// Parameters passed to [`traverse_impact`].
#[derive(Debug, Clone)]
pub struct TraverseParams {
    pub seeds: Vec<usize>,
    pub requested: Vec<String>,
    pub base: Option<String>,
    pub base_commit: Option<String>,
    pub projects: Vec<String>,
    pub options: ImpactOptions,
    pub analyzers: BTreeMap<String, String>,
    pub extra_gaps: Vec<ImpactGap>,
}

/// Executes cycle-safe O(V + E) BFS from `params.seeds`, enforcing depth and
/// node/edge budgets and computing the canonical 64-hex SHA-256 revision.
pub fn traverse_impact(graph: &mut ImpactGraph, params: TraverseParams) -> ImpactReport {
    graph.sort_adjacency();
    let allowed_layers = allowed_layer_set(&params.options.layers);
    let mut state = BfsState::new(graph, &params.options, allowed_layers);
    for &seed in &params.seeds {
        if seed < graph.nodes.len() {
            state.seed_set.insert(seed);
            state.node_dir.insert(seed, (0, ImpactDirection::Seed));
        }
    }
    match params.options.direction {
        ImpactQueryDirection::Downstream => state.run_bfs(true),
        ImpactQueryDirection::Upstream => state.run_bfs(false),
        ImpactQueryDirection::Both => {
            state.run_bfs(true);
            state.run_bfs(false);
        }
    }
    state.into_report(params)
}

/// Computes a deterministic 64-lowercase-hex SHA-256 revision hash over the
/// canonicalized report payload (excluding `revision` itself).
pub fn compute_revision(report: &ImpactReport) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"svelo-impact-v1\0");
    let payload = (
        &report.schema_version,
        &report.projects,
        &report.selection,
        &report.coverage,
        &report.nodes,
        &report.edges,
        &report.gaps,
    );
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        hasher.update(bytes);
    }
    format!("{:x}", hasher.finalize())
}

fn allowed_layer_set(layers: &[ImpactLayer]) -> BTreeSet<ImpactLayer> {
    if layers.is_empty() {
        ImpactLayer::ALL.into_iter().collect()
    } else {
        layers.iter().copied().collect()
    }
}

struct BfsState<'a> {
    graph: &'a ImpactGraph,
    max_depth: usize,
    max_nodes: usize,
    max_edges: usize,
    allowed_layers: BTreeSet<ImpactLayer>,
    seed_set: BTreeSet<usize>,
    node_dir: BTreeMap<usize, (usize, ImpactDirection)>,
    kept_edges: BTreeSet<usize>,
    gaps: Vec<ImpactGap>,
    truncated_branches: usize,
}

impl<'a> BfsState<'a> {
    fn new(
        graph: &'a ImpactGraph,
        options: &ImpactOptions,
        allowed_layers: BTreeSet<ImpactLayer>,
    ) -> Self {
        Self {
            graph,
            max_depth: options.max_depth,
            max_nodes: options.max_nodes,
            max_edges: options.max_edges,
            allowed_layers,
            seed_set: BTreeSet::new(),
            node_dir: BTreeMap::new(),
            kept_edges: BTreeSet::new(),
            gaps: Vec::new(),
            truncated_branches: 0,
        }
    }

    fn run_bfs(&mut self, downstream: bool) {
        let mut visited: BTreeSet<usize> = self.seed_set.clone();
        let mut queue: VecDeque<(usize, usize)> =
            self.seed_set.iter().map(|&s| (s, 0usize)).collect();
        while let Some((curr, depth)) = queue.pop_front() {
            self.expand_neighbors(curr, depth, downstream, &mut visited, &mut queue);
        }
    }

    fn expand_neighbors(
        &mut self,
        curr: usize,
        depth: usize,
        downstream: bool,
        visited: &mut BTreeSet<usize>,
        queue: &mut VecDeque<(usize, usize)>,
    ) {
        let dir = if downstream {
            ImpactDirection::Downstream
        } else {
            ImpactDirection::Upstream
        };
        let adj = if downstream {
            &self.graph.reverse[curr]
        } else {
            &self.graph.forward[curr]
        };
        for &eidx in adj {
            let edge = &self.graph.edges[eidx];
            let next = if downstream { edge.from } else { edge.to };
            if !self.allowed_layers.contains(&self.graph.nodes[next].layer) {
                continue;
            }
            if depth >= self.max_depth {
                if !visited.contains(&next) {
                    self.record_depth_truncation(curr);
                }
                continue;
            }
            if !self.try_accept_edge(curr, eidx, next, depth + 1, dir) {
                continue;
            }
            if visited.insert(next) {
                queue.push_back((next, depth + 1));
            }
        }
    }

    fn try_accept_edge(
        &mut self,
        curr: usize,
        eidx: usize,
        next: usize,
        next_depth: usize,
        dir: ImpactDirection,
    ) -> bool {
        let is_new_node = !self.node_dir.contains_key(&next);
        if is_new_node && self.node_dir.len() >= self.max_nodes {
            self.record_budget_truncation(curr, "node");
            return false;
        }
        let is_new_edge = !self.kept_edges.contains(&eidx);
        if is_new_edge && self.kept_edges.len() >= self.max_edges {
            self.record_budget_truncation(curr, "edge");
            return false;
        }
        self.kept_edges.insert(eidx);
        self.node_dir
            .entry(next)
            .and_modify(|(d, existing)| {
                *d = (*d).min(next_depth);
                *existing = merge_direction(*existing, dir);
            })
            .or_insert((next_depth, dir));
        true
    }

    fn record_depth_truncation(&mut self, node_idx: usize) {
        let node = &self.graph.nodes[node_idx];
        self.truncated_branches += 1;
        self.gaps.push(ImpactGap {
            kind: ImpactGapKind::TruncatedDepth,
            node_id: Some(node.id.clone()),
            layer: Some(node.layer),
            file: node.file.clone(),
            line: node.line,
            message: format!(
                "Traversal stopped at max_depth={} on `{}` with unexplored edges remaining.",
                self.max_depth, node.id
            ),
            project: node.project.clone(),
        });
    }

    fn record_budget_truncation(&mut self, node_idx: usize, kind: &str) {
        let node = &self.graph.nodes[node_idx];
        self.truncated_branches += 1;
        let limit = if kind == "node" {
            self.max_nodes
        } else {
            self.max_edges
        };
        self.gaps.push(ImpactGap {
            kind: ImpactGapKind::TruncatedBudget,
            node_id: Some(node.id.clone()),
            layer: Some(node.layer),
            file: node.file.clone(),
            line: node.line,
            message: format!(
                "Traversal stopped at {kind} budget ({limit}) on `{}`.",
                node.id
            ),
            project: node.project.clone(),
        });
    }

    fn into_report(mut self, params: TraverseParams) -> ImpactReport {
        let reached_ids: BTreeSet<String> = self
            .node_dir
            .keys()
            .map(|&idx| self.graph.nodes[idx].id.clone())
            .collect();
        let reached_tables = tables_for_reached_columns(&reached_ids);
        let nodes = self.materialize_nodes();
        let edges = self
            .kept_edges
            .iter()
            .map(|&e| self.graph.edges[e].to_impact_edge(&self.graph.nodes))
            .collect();
        let mut gaps = params.extra_gaps;
        gaps.append(&mut self.gaps);
        for g in &self.graph.gaps {
            if gap_applies(g, &reached_ids, &reached_tables, &self.allowed_layers) {
                gaps.push(g.clone());
            }
        }
        let resolved: Vec<String> = self
            .seed_set
            .iter()
            .map(|&i| self.graph.nodes[i].id.clone())
            .collect();
        let mut report = ImpactReport {
            schema_version: IMPACT_SCHEMA_VERSION,
            revision: String::new(),
            projects: params.projects,
            selection: ImpactSelection {
                requested: params.requested,
                resolved,
                base: params.base,
                base_commit: params.base_commit,
                direction: params.options.direction,
                max_depth: params.options.max_depth,
                layers: params.options.layers,
            },
            summary: ImpactSummary::default(),
            coverage: ImpactCoverage {
                complete: true,
                analyzers: params.analyzers,
                truncated_branches: self.truncated_branches,
                limitations: IMPACT_LIMITATIONS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            },
            nodes,
            edges,
            gaps,
        };
        report.canonicalize();
        report.revision = compute_revision(&report);
        report
    }

    fn materialize_nodes(&self) -> Vec<ImpactNode> {
        self.node_dir
            .iter()
            .map(|(&idx, &(depth, direction))| {
                let n = &self.graph.nodes[idx];
                ImpactNode {
                    id: n.id.clone(),
                    kind: n.kind,
                    layer: n.layer,
                    label: n.label.clone(),
                    depth,
                    direction,
                    project: n.project.clone(),
                    file: n.file.clone(),
                    line: n.line,
                    metadata: n.metadata.clone(),
                }
            })
            .collect()
    }
}

fn merge_direction(existing: ImpactDirection, incoming: ImpactDirection) -> ImpactDirection {
    match (existing, incoming) {
        (ImpactDirection::Seed, _) => ImpactDirection::Seed,
        (a, b) if a == b => a,
        _ => ImpactDirection::Both,
    }
}

fn tables_for_reached_columns(reached_ids: &BTreeSet<String>) -> BTreeSet<String> {
    let mut tables = BTreeSet::new();
    for id in reached_ids {
        let (prefix, rest) = match id.split_once("::") {
            Some((p, r)) => (Some(p), r),
            None => (None, id.as_str()),
        };
        if let Some(col_key) = rest.strip_prefix("column:")
            && let Some((tbl_part, _)) = col_key.rsplit_once('.')
        {
            let tbl_id = match prefix {
                Some(p) => format!("{p}::table:{tbl_part}"),
                None => format!("table:{tbl_part}"),
            };
            tables.insert(tbl_id);
        }
    }
    tables
}

fn gap_applies(
    gap: &ImpactGap,
    reached_ids: &BTreeSet<String>,
    reached_tables: &BTreeSet<String>,
    allowed_layers: &BTreeSet<ImpactLayer>,
) -> bool {
    if let Some(layer) = gap.layer
        && !allowed_layers.contains(&layer)
    {
        return false;
    }
    let Some(nid) = &gap.node_id else {
        return true;
    };
    if reached_ids.contains(nid) {
        return true;
    }
    gap.kind == ImpactGapKind::ColumnLevelConservative && reached_tables.contains(nid)
}
