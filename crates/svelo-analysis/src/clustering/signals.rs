//! Multi-signal affinity normalization and honest weight renormalization
//! for bounded-context clustering (ADR 0034).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use svelo_core::{Cut, Graph, LayerConfig, NodeId, SveloError, schemas_match};

pub const CLUSTERING_SCHEMA_VERSION: u32 = 1;
pub const CLUSTERING_DEFINITION: &str = "bounded-context-clustering/v1";
pub const CLUSTERING_KIND: &str = "structural_hypothesis";
pub const DEFAULT_EPISTEMIC_NOTE: &str = "Proposed clusters are structural hypotheses derived from static dependencies and optional repository signals — never verified domain boundaries or ground truth.";

pub const MIN_RESOLUTION: f64 = 0.25;
pub const MAX_RESOLUTION: f64 = 4.0;
pub const DEFAULT_MAX_LOCAL_SWEEPS: usize = 50;
pub const DEFAULT_MAX_LEVELS: usize = 16;
pub const MIN_MODULARITY_GAIN: f64 = 1e-12;

/// One of the four affinity/evaluation signals in ADR 0034.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    StaticDep,
    CoChange,
    SharedTables,
    Ownership,
}

/// Honest availability state of a signal: missing or disabled signals never
/// fabricate zero coupling and always carry `effective_weight == 0.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalAvailability {
    Available,
    Partial,
    Unavailable,
    Disabled,
}

impl SignalAvailability {
    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::Available | Self::Partial)
    }
}

/// Per-signal audit record included in every [`super::ClusteringReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalStatus {
    pub signal: SignalKind,
    pub status: SignalAvailability,
    pub configured_weight: f64,
    pub effective_weight: f64,
    pub pairs_contributed: usize,
    pub reason: String,
}

/// Configuration for deterministic multi-signal bounded-context clustering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusteringConfig {
    /// Newman-Girvan resolution parameter `gamma` in `[0.25, 4.0]`.
    pub resolution: f64,
    pub weight_static: f64,
    pub weight_co_change: f64,
    pub weight_shared_tables: f64,
    /// Defaults to `0.0` so CODEOWNERS acts as a Conway's-Law evaluation metric
    /// unless opted in.
    pub weight_ownership: f64,
    pub max_local_sweeps: usize,
    pub max_levels: usize,
}

impl Default for ClusteringConfig {
    fn default() -> Self {
        Self {
            resolution: 1.0,
            weight_static: 0.50,
            weight_co_change: 0.25,
            weight_shared_tables: 0.25,
            weight_ownership: 0.0,
            max_local_sweeps: DEFAULT_MAX_LOCAL_SWEEPS,
            max_levels: DEFAULT_MAX_LEVELS,
        }
    }
}

impl ClusteringConfig {
    /// Validate resolution bounds, non-negative finite weights and iteration caps.
    pub fn validate(&self) -> Result<(), SveloError> {
        if !self.resolution.is_finite()
            || !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&self.resolution)
        {
            return Err(SveloError::Analysis(format!(
                "clustering resolution {} must be finite and within [{MIN_RESOLUTION}, {MAX_RESOLUTION}]",
                self.resolution
            )));
        }
        let weights = [
            ("static_dep", self.weight_static),
            ("co_change", self.weight_co_change),
            ("shared_tables", self.weight_shared_tables),
            ("ownership", self.weight_ownership),
        ];
        for (name, w) in weights {
            if !w.is_finite() || w < 0.0 {
                return Err(SveloError::Analysis(format!(
                    "clustering weight for {name} ({w}) must be finite and >= 0.0"
                )));
            }
        }
        if weights.iter().map(|(_, w)| *w).sum::<f64>() <= 0.0 {
            return Err(SveloError::Analysis(
                "clustering requires at least one signal with weight > 0.0".to_string(),
            ));
        }
        if self.max_local_sweeps == 0 || self.max_levels == 0 {
            return Err(SveloError::Analysis(
                "clustering max_local_sweeps and max_levels must be >= 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// One commit-level Jaccard co-change pair already projected onto visible `Cut` nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoChangePairWeight {
    pub left: String,
    pub right: String,
    pub jaccard: f64,
    pub shared_commits: u32,
}

/// Optional Git co-change evidence lifted onto visible `Cut` nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoChangeSignalInput {
    pub status: SignalAvailability,
    pub reason: String,
    pub pairs: Vec<CoChangePairWeight>,
}

/// How a visible `Cut` node touches a SQL table (ordered weakest → strongest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableTouchKind {
    Declaration,
    Read,
    Write,
}

/// One table touch attributed to a visible `Cut` node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeTableUse {
    pub node: String,
    pub table: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub mode: TableTouchKind,
}

/// Optional SQL table evidence lifted onto visible `Cut` nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedTablesSignalInput {
    pub status: SignalAvailability,
    pub reason: String,
    pub uses: Vec<NodeTableUse>,
}

/// Team ownership summary for one visible `Cut` node from local `CODEOWNERS`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeOwnership {
    pub node: String,
    pub owned_files: u32,
    pub unowned_files: u32,
    /// Number of files inside `node` owned by each team/owner identifier.
    pub owner_file_counts: BTreeMap<String, u32>,
}

/// Optional `CODEOWNERS` evidence lifted onto visible `Cut` nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipSignalInput {
    pub status: SignalAvailability,
    pub reason: String,
    pub nodes: Vec<NodeOwnership>,
}

/// Optional full-graph context so simulation previews (`SimOp` / `SimDelta` /
/// re-homing moves) run against the original containment tree and layer rules.
#[derive(Debug, Clone, Copy)]
pub struct SimulationContext<'a> {
    pub full_graph: &'a Graph,
    pub cut: &'a Cut,
    pub layers: &'a [LayerConfig],
}

/// Full inputs for bounded-context clustering on an aggregated `Cut` view.
#[derive(Debug, Clone)]
pub struct ClusteringInput<'a> {
    pub view: &'a Graph,
    pub co_change: Option<CoChangeSignalInput>,
    pub shared_tables: Option<SharedTablesSignalInput>,
    pub ownership: Option<OwnershipSignalInput>,
    pub simulation: Option<SimulationContext<'a>>,
}

impl<'a> ClusteringInput<'a> {
    /// Construct a static-dependency-only input (optional signals marked unavailable).
    pub fn from_view(view: &'a Graph) -> Self {
        Self {
            view,
            co_change: None,
            shared_tables: None,
            ownership: None,
            simulation: None,
        }
    }
}

/// Normalized, canonically indexed multi-signal graph ready for Louvain & explainability.
pub(crate) struct SignalMatrix {
    pub node_names: Vec<String>,
    pub name_to_idx: BTreeMap<String, usize>,
    pub signals: Vec<SignalStatus>,
    pub combined_adj: Vec<Vec<(usize, f64)>>,
    pub static_pairs: BTreeMap<(usize, usize), f64>,
    pub co_change_pairs: BTreeMap<(usize, usize), f64>,
    pub table_pairs: BTreeMap<(usize, usize), f64>,
    pub ownership_pairs: BTreeMap<(usize, usize), f64>,
}

/// Canonicalize visible nodes, normalize all active signals to `[0, 1]` and
/// combine them with honestly renormalized weights summing to `1.0`.
pub(crate) fn build_signal_matrix(
    input: &ClusteringInput<'_>,
    config: &ClusteringConfig,
) -> Result<SignalMatrix, SveloError> {
    config.validate()?;
    let (node_names, name_to_idx, id_to_idx) = canonical_nodes(input.view);
    let (s_static, static_pairs) = collect_static_signal(input.view, &id_to_idx, config);
    let (s_cochange, co_change_pairs) =
        collect_co_change_signal(input.co_change.as_ref(), &name_to_idx, config);
    let (s_tables, table_pairs) =
        collect_shared_tables_signal(input.shared_tables.as_ref(), &name_to_idx, config);
    let (s_owner, ownership_pairs) =
        collect_ownership_signal(input.ownership.as_ref(), &name_to_idx, config);

    let mut signals = vec![s_static, s_cochange, s_tables, s_owner];
    renormalize_weights(&mut signals)?;
    let combined_adj = combine_weighted_adjacency(
        node_names.len(),
        &signals,
        &[
            &static_pairs,
            &co_change_pairs,
            &table_pairs,
            &ownership_pairs,
        ],
    );
    Ok(SignalMatrix {
        node_names,
        name_to_idx,
        signals,
        combined_adj,
        static_pairs,
        co_change_pairs,
        table_pairs,
        ownership_pairs,
    })
}

fn canonical_nodes(
    view: &Graph,
) -> (
    Vec<String>,
    BTreeMap<String, usize>,
    BTreeMap<NodeId, usize>,
) {
    let mut ordered: Vec<(&str, NodeId)> =
        view.nodes.iter().map(|n| (n.name.as_str(), n.id)).collect();
    ordered.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
    let mut node_names = Vec::with_capacity(ordered.len());
    let mut name_to_idx = BTreeMap::new();
    let mut id_to_idx = BTreeMap::new();
    for (idx, (name, id)) in ordered.into_iter().enumerate() {
        node_names.push(name.to_string());
        name_to_idx.insert(name.to_string(), idx);
        id_to_idx.insert(id, idx);
    }
    (node_names, name_to_idx, id_to_idx)
}

fn collect_static_signal(
    view: &Graph,
    id_to_idx: &BTreeMap<NodeId, usize>,
    config: &ClusteringConfig,
) -> (SignalStatus, BTreeMap<(usize, usize), f64>) {
    if config.weight_static == 0.0 {
        return (
            SignalStatus {
                signal: SignalKind::StaticDep,
                status: SignalAvailability::Disabled,
                configured_weight: 0.0,
                effective_weight: 0.0,
                pairs_contributed: 0,
                reason: "Static dependency signal disabled by weight 0.0.".to_string(),
            },
            BTreeMap::new(),
        );
    }
    let mut raw: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    for edge in &view.edges {
        let (Some(&u), Some(&v)) = (id_to_idx.get(&edge.from), id_to_idx.get(&edge.to)) else {
            continue;
        };
        let w = edge.weight();
        if u == v || w == 0 {
            continue;
        }
        let pair = if u < v { (u, v) } else { (v, u) };
        *raw.entry(pair).or_default() += w;
    }
    let max_log = raw
        .values()
        .map(|&r| (1.0 + r as f64).ln())
        .fold(0.0_f64, f64::max);
    let pairs: BTreeMap<(usize, usize), f64> = if max_log > 0.0 {
        raw.into_iter()
            .map(|(pair, r)| (pair, (1.0 + r as f64).ln() / max_log))
            .collect()
    } else {
        BTreeMap::new()
    };
    let reason = if pairs.is_empty() {
        "Static dependency graph has no inter-node edges.".to_string()
    } else {
        "Normalized log-damped bidirectional static import weights.".to_string()
    };
    let status = SignalStatus {
        signal: SignalKind::StaticDep,
        status: SignalAvailability::Available,
        configured_weight: config.weight_static,
        effective_weight: 0.0,
        pairs_contributed: pairs.len(),
        reason,
    };
    (status, pairs)
}

fn collect_co_change_signal(
    input: Option<&CoChangeSignalInput>,
    name_to_idx: &BTreeMap<String, usize>,
    config: &ClusteringConfig,
) -> (SignalStatus, BTreeMap<(usize, usize), f64>) {
    let Some(cc) = input else {
        return unavailable_status(
            SignalKind::CoChange,
            config.weight_co_change,
            "Git co-change signal was not supplied.",
        );
    };
    if cc.status == SignalAvailability::Unavailable {
        return unavailable_status(SignalKind::CoChange, config.weight_co_change, &cc.reason);
    }
    if cc.status == SignalAvailability::Disabled || config.weight_co_change == 0.0 {
        return disabled_status(
            SignalKind::CoChange,
            config.weight_co_change,
            if cc.status == SignalAvailability::Disabled {
                &cc.reason
            } else {
                "Git co-change signal disabled by weight 0.0."
            },
        );
    }
    let mut pairs = BTreeMap::new();
    for item in &cc.pairs {
        let (Some(&u), Some(&v)) = (name_to_idx.get(&item.left), name_to_idx.get(&item.right))
        else {
            continue;
        };
        if u == v || !item.jaccard.is_finite() || item.jaccard <= 0.0 {
            continue;
        }
        let pair = if u < v { (u, v) } else { (v, u) };
        let val = item.jaccard.clamp(0.0, 1.0);
        pairs
            .entry(pair)
            .and_modify(|cur: &mut f64| *cur = cur.max(val))
            .or_insert(val);
    }
    let status = SignalStatus {
        signal: SignalKind::CoChange,
        status: cc.status,
        configured_weight: config.weight_co_change,
        effective_weight: 0.0,
        pairs_contributed: pairs.len(),
        reason: cc.reason.clone(),
    };
    (status, pairs)
}

fn collect_shared_tables_signal(
    input: Option<&SharedTablesSignalInput>,
    name_to_idx: &BTreeMap<String, usize>,
    config: &ClusteringConfig,
) -> (SignalStatus, BTreeMap<(usize, usize), f64>) {
    let Some(tables) = input else {
        return unavailable_status(
            SignalKind::SharedTables,
            config.weight_shared_tables,
            "SQL table signal was not supplied.",
        );
    };
    if tables.status == SignalAvailability::Unavailable {
        return unavailable_status(
            SignalKind::SharedTables,
            config.weight_shared_tables,
            &tables.reason,
        );
    }
    if tables.status == SignalAvailability::Disabled || config.weight_shared_tables == 0.0 {
        return disabled_status(
            SignalKind::SharedTables,
            config.weight_shared_tables,
            if tables.status == SignalAvailability::Disabled {
                &tables.reason
            } else {
                "Shared SQL tables signal disabled by weight 0.0."
            },
        );
    }
    let pairs = score_table_pairs(&tables.uses, name_to_idx);
    let status = SignalStatus {
        signal: SignalKind::SharedTables,
        status: tables.status,
        configured_weight: config.weight_shared_tables,
        effective_weight: 0.0,
        pairs_contributed: pairs.len(),
        reason: tables.reason.clone(),
    };
    (status, pairs)
}

type SchemaModes = BTreeMap<Option<String>, TableTouchKind>;
type NodeTables = BTreeMap<usize, BTreeMap<String, SchemaModes>>;

fn score_table_pairs(
    uses: &[NodeTableUse],
    name_to_idx: &BTreeMap<String, usize>,
) -> BTreeMap<(usize, usize), f64> {
    let mut node_tables: NodeTables = BTreeMap::new();
    let mut by_table: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    for u in uses {
        let Some(&idx) = name_to_idx.get(&u.node) else {
            continue;
        };
        let table = u.table.to_ascii_lowercase();
        let schema = u.schema.as_deref().map(str::to_ascii_lowercase);
        let entry = node_tables
            .entry(idx)
            .or_default()
            .entry(table.clone())
            .or_default();
        entry
            .entry(schema)
            .and_modify(|m| *m = (*m).max(u.mode))
            .or_insert(u.mode);
        by_table.entry(table).or_default().insert(idx);
    }
    let counts: BTreeMap<usize, usize> = node_tables
        .iter()
        .map(|(&idx, tables)| {
            let count = tables.values().map(logical_schema_count).sum();
            (idx, count)
        })
        .collect();

    let mut accum: BTreeMap<(usize, usize), (usize, f64)> = BTreeMap::new();
    for (table, nodes) in &by_table {
        let list: Vec<usize> = nodes.iter().copied().collect();
        for i in 0..list.len() {
            for &v in &list[i + 1..] {
                let u = list[i];
                let (matched, score) =
                    match_table_schemas(&node_tables[&u][table], &node_tables[&v][table]);
                if matched > 0 {
                    let slot = accum.entry((u, v)).or_insert((0, 0.0));
                    slot.0 += matched;
                    slot.1 += score;
                }
            }
        }
    }
    accum
        .into_iter()
        .map(|((u, v), (shared, score))| {
            let union = (counts[&u] + counts[&v]).saturating_sub(shared).max(1);
            ((u, v), (score / union as f64).clamp(0.0, 1.0))
        })
        .collect()
}

fn logical_schema_count(schemas: &SchemaModes) -> usize {
    let named = schemas.keys().filter(|k| k.is_some()).count();
    named.max(1)
}

fn match_table_schemas(left: &SchemaModes, right: &SchemaModes) -> (usize, f64) {
    let mut matched: BTreeMap<Option<&str>, TableTouchKind> = BTreeMap::new();
    for (sa, ma) in left {
        for (sb, mb) in right {
            if schemas_match(sa.as_deref(), sb.as_deref()) {
                let key = sa.as_deref().or(sb.as_deref());
                let mode = (*ma).max(*mb);
                matched
                    .entry(key)
                    .and_modify(|cur| *cur = (*cur).max(mode))
                    .or_insert(mode);
            }
        }
    }
    let score = matched
        .values()
        .map(|m| {
            if *m == TableTouchKind::Write {
                1.0
            } else {
                0.5
            }
        })
        .sum();
    (matched.len(), score)
}

fn collect_ownership_signal(
    input: Option<&OwnershipSignalInput>,
    name_to_idx: &BTreeMap<String, usize>,
    config: &ClusteringConfig,
) -> (SignalStatus, BTreeMap<(usize, usize), f64>) {
    let Some(ownership) = input else {
        return unavailable_status(
            SignalKind::Ownership,
            config.weight_ownership,
            "CODEOWNERS ownership signal was not supplied.",
        );
    };
    if ownership.status == SignalAvailability::Unavailable {
        return unavailable_status(
            SignalKind::Ownership,
            config.weight_ownership,
            &ownership.reason,
        );
    }
    if ownership.status == SignalAvailability::Disabled || config.weight_ownership == 0.0 {
        let reason = if ownership.status == SignalAvailability::Disabled {
            ownership.reason.as_str()
        } else {
            "CODEOWNERS available for Conway's-Law evaluation; excluded from clustering weights (weight_ownership = 0.0)."
        };
        return disabled_status(SignalKind::Ownership, config.weight_ownership, reason);
    }
    let pairs = score_ownership_pairs(&ownership.nodes, name_to_idx);
    let status = SignalStatus {
        signal: SignalKind::Ownership,
        status: ownership.status,
        configured_weight: config.weight_ownership,
        effective_weight: 0.0,
        pairs_contributed: pairs.len(),
        reason: ownership.reason.clone(),
    };
    (status, pairs)
}

fn score_ownership_pairs(
    nodes: &[NodeOwnership],
    name_to_idx: &BTreeMap<String, usize>,
) -> BTreeMap<(usize, usize), f64> {
    let mut node_owners: BTreeMap<usize, BTreeSet<&str>> = BTreeMap::new();
    let mut by_owner: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for entry in nodes {
        let Some(&idx) = name_to_idx.get(&entry.node) else {
            continue;
        };
        for (owner, &count) in &entry.owner_file_counts {
            if count > 0 {
                node_owners.entry(idx).or_default().insert(owner.as_str());
                by_owner.entry(owner.as_str()).or_default().insert(idx);
            }
        }
    }
    let mut shared_counts: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for members in by_owner.values() {
        let list: Vec<usize> = members.iter().copied().collect();
        for i in 0..list.len() {
            for &v in &list[i + 1..] {
                *shared_counts.entry((list[i], v)).or_default() += 1;
            }
        }
    }
    shared_counts
        .into_iter()
        .map(|((u, v), shared)| {
            let union = (node_owners[&u].len() + node_owners[&v].len())
                .saturating_sub(shared)
                .max(1);
            ((u, v), (shared as f64 / union as f64).clamp(0.0, 1.0))
        })
        .collect()
}

fn unavailable_status(
    signal: SignalKind,
    configured_weight: f64,
    reason: &str,
) -> (SignalStatus, BTreeMap<(usize, usize), f64>) {
    (
        SignalStatus {
            signal,
            status: SignalAvailability::Unavailable,
            configured_weight,
            effective_weight: 0.0,
            pairs_contributed: 0,
            reason: reason.to_string(),
        },
        BTreeMap::new(),
    )
}

fn disabled_status(
    signal: SignalKind,
    configured_weight: f64,
    reason: &str,
) -> (SignalStatus, BTreeMap<(usize, usize), f64>) {
    (
        SignalStatus {
            signal,
            status: SignalAvailability::Disabled,
            configured_weight,
            effective_weight: 0.0,
            pairs_contributed: 0,
            reason: reason.to_string(),
        },
        BTreeMap::new(),
    )
}

fn renormalize_weights(statuses: &mut [SignalStatus]) -> Result<(), SveloError> {
    let active_sum: f64 = statuses
        .iter()
        .filter(|s| s.status.is_active())
        .map(|s| s.configured_weight)
        .sum();
    if active_sum <= 0.0 {
        return Err(SveloError::Analysis(
            "no active clustering signals have positive weight after excluding unavailable/disabled signals"
                .to_string(),
        ));
    }
    for s in statuses {
        s.effective_weight = if s.status.is_active() {
            s.configured_weight / active_sum
        } else {
            0.0
        };
    }
    Ok(())
}

fn combine_weighted_adjacency(
    n: usize,
    statuses: &[SignalStatus],
    maps: &[&BTreeMap<(usize, usize), f64>],
) -> Vec<Vec<(usize, f64)>> {
    let mut combined: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for (status, map) in statuses.iter().zip(maps.iter()) {
        if status.effective_weight <= 0.0 {
            continue;
        }
        for (&pair, &score) in *map {
            let contrib = status.effective_weight * score;
            if contrib > 0.0 {
                *combined.entry(pair).or_default() += contrib;
            }
        }
    }
    let mut adj = vec![Vec::new(); n];
    for ((u, v), w) in combined {
        adj[u].push((v, w));
        adj[v].push((u, w));
    }
    for neighbors in &mut adj {
        neighbors.sort_by_key(|&(nbr, _)| nbr);
    }
    adj
}
