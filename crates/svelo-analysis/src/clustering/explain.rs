//! Per-cluster explainability: cohesion/coupling, hypothesis labels,
//! shared-table warnings (ADR 0012 E11) and Conway's-Law alignment (ADR 0034).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use svelo_core::Graph;

use crate::clustering::signals::{
    ClusteringInput, NodeOwnership, NodeTableUse, SignalAvailability, SignalMatrix, TableTouchKind,
};

/// Weighted internal affinity contribution broken down by signal.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SignalBreakdown {
    pub static_dep: f64,
    pub co_change: f64,
    pub shared_tables: f64,
    pub ownership: f64,
}

/// One static directed dependency crossing a cluster's boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterCutEdge {
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_cluster: Option<String>,
    pub ref_count: u64,
    pub count_is_lower_bound: bool,
}

/// Reference to a SQL table owned by or shared across clusters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TableRef {
    pub table: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub mode: TableTouchKind,
}

/// Risk severity for a table touched by two or more clusters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedTableSeverity {
    /// At least one participating cluster writes the table.
    High,
    /// Read-only or declaration-only sharing across clusters.
    Medium,
}

/// Report-level warning for a table shared between two or more clusters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossClusterSharedTable {
    pub table: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub clusters: Vec<String>,
    pub writers: Vec<String>,
    pub readers: Vec<String>,
    pub severity: SharedTableSeverity,
    pub warning: String,
}

/// Conway's-Law alignment classification for a proposed cluster (ADR 0034 E7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConwayAlignment {
    Aligned,
    Shared,
    Fragmented,
    Unknown,
}

/// File ownership share for one team inside a cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnerShare {
    pub owner: String,
    pub files: u32,
    pub share: f64,
}

/// Per-cluster Conway's-Law ownership evaluation from local `CODEOWNERS`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterOwnershipAlignment {
    pub alignment: ConwayAlignment,
    pub owned_files: u32,
    pub unowned_files: u32,
    pub team_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dominant_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dominant_share: Option<f64>,
    pub owners: Vec<OwnerShare>,
}

/// Team whose owned files span multiple proposed bounded contexts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerClusterSplit {
    pub owner: String,
    pub clusters: Vec<String>,
    pub files_by_cluster: BTreeMap<String, u32>,
}

/// Report-level Conway's-Law alignment summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConwaySummary {
    pub status: SignalAvailability,
    pub aligned_clusters: usize,
    pub shared_clusters: usize,
    pub fragmented_clusters: usize,
    pub unknown_clusters: usize,
    pub cross_cluster_owner_splits: Vec<OwnerClusterSplit>,
}

/// Computed per-cluster explanation bundled for assembly in `mod.rs`.
pub(crate) struct ClusterExplain {
    pub label: String,
    pub internal_weight: f64,
    pub external_weight: f64,
    pub cohesion_ratio: f64,
    pub signal_breakdown: SignalBreakdown,
    pub internal_static_edges: usize,
    pub cut_edges: Vec<ClusterCutEdge>,
    pub owned_tables: Vec<TableRef>,
    pub shared_tables: Vec<TableRef>,
    pub ownership: ClusterOwnershipAlignment,
}

/// Compute explainability metrics, shared-table warnings and Conway's-Law
/// alignment for all clusters in canonical `bc-1..bc-k` order.
pub(crate) fn explain_clusters(
    input: &ClusteringInput<'_>,
    matrix: &SignalMatrix,
    clusters: &[Vec<usize>],
) -> (
    Vec<ClusterExplain>,
    Vec<CrossClusterSharedTable>,
    ConwaySummary,
) {
    let cluster_ids: Vec<String> = (0..clusters.len())
        .map(|i| format!("bc-{}", i + 1))
        .collect();
    let mut node_to_cluster: BTreeMap<usize, usize> = BTreeMap::new();
    for (ci, members) in clusters.iter().enumerate() {
        for &idx in members {
            node_to_cluster.insert(idx, ci);
        }
    }

    let (owned_per_cluster, shared_per_cluster, cross_tables) = classify_tables(
        input
            .shared_tables
            .as_ref()
            .filter(|s| s.status.is_active())
            .map(|s| s.uses.as_slice()),
        &matrix.name_to_idx,
        &node_to_cluster,
        &cluster_ids,
    );
    let (ownership_per_cluster, conway_summary) = evaluate_conway(
        input.ownership.as_ref(),
        &matrix.name_to_idx,
        &node_to_cluster,
        &cluster_ids,
    );

    let explains = clusters
        .iter()
        .enumerate()
        .map(|(ci, members)| {
            let member_names: Vec<String> = members
                .iter()
                .map(|&idx| matrix.node_names[idx].clone())
                .collect();
            let (internal_weight, external_weight, signal_breakdown) =
                compute_weights(members, ci, matrix, &node_to_cluster);
            let total = internal_weight + external_weight;
            let cohesion_ratio = if total > 0.0 {
                internal_weight / total
            } else {
                0.0
            };
            let (internal_static_edges, cut_edges) = compute_static_boundary(
                input.view,
                ci,
                &matrix.name_to_idx,
                &node_to_cluster,
                &cluster_ids,
            );
            let label = derive_cluster_label(&member_names, members, ci, matrix, &node_to_cluster);
            ClusterExplain {
                label,
                internal_weight,
                external_weight,
                cohesion_ratio,
                signal_breakdown,
                internal_static_edges,
                cut_edges,
                owned_tables: owned_per_cluster[ci].clone(),
                shared_tables: shared_per_cluster[ci].clone(),
                ownership: ownership_per_cluster[ci].clone(),
            }
        })
        .collect();

    (explains, cross_tables, conway_summary)
}

fn compute_weights(
    members: &[usize],
    ci: usize,
    matrix: &SignalMatrix,
    node_to_cluster: &BTreeMap<usize, usize>,
) -> (f64, f64, SignalBreakdown) {
    let mut internal_weight = 0.0;
    let mut external_weight = 0.0;
    let mut breakdown = SignalBreakdown::default();
    let w_eff = [
        matrix.signals[0].effective_weight,
        matrix.signals[1].effective_weight,
        matrix.signals[2].effective_weight,
        matrix.signals[3].effective_weight,
    ];
    for &u in members {
        for &(v, w) in &matrix.combined_adj[u] {
            let same = node_to_cluster.get(&v).copied() == Some(ci);
            if !same {
                external_weight += w;
            } else if u < v {
                internal_weight += w;
                let pair = (u, v);
                breakdown.static_dep +=
                    w_eff[0] * matrix.static_pairs.get(&pair).copied().unwrap_or(0.0);
                breakdown.co_change +=
                    w_eff[1] * matrix.co_change_pairs.get(&pair).copied().unwrap_or(0.0);
                breakdown.shared_tables +=
                    w_eff[2] * matrix.table_pairs.get(&pair).copied().unwrap_or(0.0);
                breakdown.ownership +=
                    w_eff[3] * matrix.ownership_pairs.get(&pair).copied().unwrap_or(0.0);
            }
        }
    }
    (internal_weight, external_weight, breakdown)
}

fn compute_static_boundary(
    view: &Graph,
    ci: usize,
    name_to_idx: &BTreeMap<String, usize>,
    node_to_cluster: &BTreeMap<usize, usize>,
    cluster_ids: &[String],
) -> (usize, Vec<ClusterCutEdge>) {
    let mut internal_static_edges = 0usize;
    let mut cut_edges = Vec::new();
    for edge in &view.edges {
        let (Some(from_name), Some(to_name)) = (view.node_name(edge.from), view.node_name(edge.to))
        else {
            continue;
        };
        let (Some(&u), Some(&v)) = (name_to_idx.get(from_name), name_to_idx.get(to_name)) else {
            continue;
        };
        if u == v {
            continue;
        }
        let cu = node_to_cluster.get(&u).copied();
        let cv = node_to_cluster.get(&v).copied();
        if cu == Some(ci) && cv == Some(ci) {
            internal_static_edges += 1;
        } else if cu == Some(ci) || cv == Some(ci) {
            let other = if cu == Some(ci) { cv } else { cu };
            cut_edges.push(ClusterCutEdge {
                from: from_name.to_string(),
                to: to_name.to_string(),
                other_cluster: other.map(|idx| cluster_ids[idx].clone()),
                ref_count: edge.weight(),
                count_is_lower_bound: edge.count.is_none(),
            });
        }
    }
    cut_edges.sort_by(|a, b| {
        b.ref_count
            .cmp(&a.ref_count)
            .then_with(|| a.from.cmp(&b.from))
            .then_with(|| a.to.cmp(&b.to))
    });
    (internal_static_edges, cut_edges)
}

fn derive_cluster_label(
    member_names: &[String],
    member_idxs: &[usize],
    ci: usize,
    matrix: &SignalMatrix,
    node_to_cluster: &BTreeMap<usize, usize>,
) -> String {
    let prefix = longest_common_path_prefix(member_names);
    if !prefix.is_empty() {
        return prefix;
    }
    let mut best_hub = member_idxs[0];
    let mut best_deg = -1.0_f64;
    for &u in member_idxs {
        let deg: f64 = matrix.combined_adj[u]
            .iter()
            .filter(|&&(v, _)| node_to_cluster.get(&v).copied() == Some(ci))
            .map(|&(_, w)| w)
            .sum();
        if deg > best_deg + 1e-12 {
            best_deg = deg;
            best_hub = u;
        }
    }
    let hub_name = &matrix.node_names[best_hub];
    let top = hub_name.split('/').next().unwrap_or(hub_name);
    format!("{top} (mixed)")
}

fn longest_common_path_prefix(members: &[String]) -> String {
    if members.is_empty() {
        return String::new();
    }
    if members.len() == 1 {
        return members[0].clone();
    }
    let mut common: Vec<&str> = members[0].split('/').collect();
    for name in &members[1..] {
        let segs: Vec<&str> = name.split('/').collect();
        let len = common
            .iter()
            .zip(segs.iter())
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(len);
        if common.is_empty() {
            break;
        }
    }
    common.join("/")
}

#[derive(Default, Clone, Copy)]
struct ModeFlags {
    has_decl: bool,
    has_read: bool,
    has_write: bool,
}

impl ModeFlags {
    fn record(&mut self, mode: TableTouchKind) {
        match mode {
            TableTouchKind::Declaration => self.has_decl = true,
            TableTouchKind::Read => self.has_read = true,
            TableTouchKind::Write => self.has_write = true,
        }
    }

    fn merge(&mut self, other: Self) {
        self.has_decl |= other.has_decl;
        self.has_read |= other.has_read;
        self.has_write |= other.has_write;
    }

    fn strongest(self) -> TableTouchKind {
        if self.has_write {
            TableTouchKind::Write
        } else if self.has_read {
            TableTouchKind::Read
        } else {
            TableTouchKind::Declaration
        }
    }
}

type TableClusterMap = BTreeMap<String, BTreeMap<Option<String>, BTreeMap<usize, ModeFlags>>>;

fn classify_tables(
    uses: Option<&[NodeTableUse]>,
    name_to_idx: &BTreeMap<String, usize>,
    node_to_cluster: &BTreeMap<usize, usize>,
    cluster_ids: &[String],
) -> (
    Vec<Vec<TableRef>>,
    Vec<Vec<TableRef>>,
    Vec<CrossClusterSharedTable>,
) {
    let k = cluster_ids.len();
    let mut owned: Vec<BTreeSet<TableRef>> = vec![BTreeSet::new(); k];
    let mut shared: Vec<BTreeSet<TableRef>> = vec![BTreeSet::new(); k];
    let mut cross = Vec::new();
    let Some(uses) = uses else {
        return (vec![Vec::new(); k], vec![Vec::new(); k], cross);
    };

    let by_table = group_table_uses(uses, name_to_idx, node_to_cluster);
    for (table, schemas) in by_table {
        let buckets = expand_table_schema_buckets(&schemas);
        for (schema, participants) in buckets {
            record_table_bucket(
                &table,
                schema,
                &participants,
                cluster_ids,
                (&mut owned, &mut shared, &mut cross),
            );
        }
    }
    cross.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.table.cmp(&b.table))
            .then_with(|| a.schema.cmp(&b.schema))
    });
    let owned_vec = owned.into_iter().map(|s| s.into_iter().collect()).collect();
    let shared_vec = shared
        .into_iter()
        .map(|s| s.into_iter().collect())
        .collect();
    (owned_vec, shared_vec, cross)
}

fn group_table_uses(
    uses: &[NodeTableUse],
    name_to_idx: &BTreeMap<String, usize>,
    node_to_cluster: &BTreeMap<usize, usize>,
) -> TableClusterMap {
    let mut by_table: TableClusterMap = BTreeMap::new();
    for u in uses {
        let Some(&idx) = name_to_idx.get(&u.node) else {
            continue;
        };
        let Some(&ci) = node_to_cluster.get(&idx) else {
            continue;
        };
        let table = u.table.to_ascii_lowercase();
        let schema = u.schema.as_deref().map(str::to_ascii_lowercase);
        by_table
            .entry(table)
            .or_default()
            .entry(schema)
            .or_default()
            .entry(ci)
            .or_default()
            .record(u.mode);
    }
    by_table
}

/// Apply ADR 0012 E11: an unnamed schema (`None`) merges into every explicit
/// schema for the same table; distinct explicit schemas remain separate tables.
fn expand_table_schema_buckets(
    schemas: &BTreeMap<Option<String>, BTreeMap<usize, ModeFlags>>,
) -> Vec<(Option<String>, BTreeMap<usize, ModeFlags>)> {
    let unnamed = schemas.get(&None);
    let named: Vec<(&String, &BTreeMap<usize, ModeFlags>)> = schemas
        .iter()
        .filter_map(|(k, v)| k.as_ref().map(|s| (s, v)))
        .collect();
    if named.is_empty() {
        return unnamed.map(|u| vec![(None, u.clone())]).unwrap_or_default();
    }
    named
        .into_iter()
        .map(|(schema, members)| {
            let mut merged = members.clone();
            if let Some(u) = unnamed {
                for (&ci, &flags) in u {
                    merged.entry(ci).or_default().merge(flags);
                }
            }
            (Some(schema.clone()), merged)
        })
        .collect()
}

type TableOutputs<'a> = (
    &'a mut [BTreeSet<TableRef>],
    &'a mut [BTreeSet<TableRef>],
    &'a mut Vec<CrossClusterSharedTable>,
);

fn record_table_bucket(
    table: &str,
    schema: Option<String>,
    participants: &BTreeMap<usize, ModeFlags>,
    cluster_ids: &[String],
    out: TableOutputs<'_>,
) {
    let (owned, shared, cross) = out;
    if participants.len() == 1 {
        let (&ci, &flags) = participants.iter().next().expect("single participant");
        owned[ci].insert(TableRef {
            table: table.to_string(),
            schema,
            mode: flags.strongest(),
        });
        return;
    }
    let mut clusters = Vec::with_capacity(participants.len());
    let mut writers = Vec::new();
    let mut readers = Vec::new();
    for (&ci, &flags) in participants {
        let cid = cluster_ids[ci].clone();
        clusters.push(cid.clone());
        if flags.has_write {
            writers.push(cid.clone());
        }
        if flags.has_read {
            readers.push(cid);
        }
        shared[ci].insert(TableRef {
            table: table.to_string(),
            schema: schema.clone(),
            mode: flags.strongest(),
        });
    }
    let severity = if writers.is_empty() {
        SharedTableSeverity::Medium
    } else {
        SharedTableSeverity::High
    };
    let qualified = match &schema {
        Some(s) => format!("{s}.{table}"),
        None => table.to_string(),
    };
    let warning = if writers.is_empty() {
        format!(
            "Table \"{qualified}\" is read/declared by {} clusters ({}).",
            clusters.len(),
            clusters.join(", ")
        )
    } else {
        format!(
            "Table \"{qualified}\" has cross-cluster write coupling across {} ({} write(s): {}).",
            clusters.join(", "),
            writers.len(),
            writers.join(", ")
        )
    };
    cross.push(CrossClusterSharedTable {
        table: table.to_string(),
        schema,
        clusters,
        writers,
        readers,
        severity,
        warning,
    });
}

fn evaluate_conway(
    ownership: Option<&crate::clustering::signals::OwnershipSignalInput>,
    name_to_idx: &BTreeMap<String, usize>,
    node_to_cluster: &BTreeMap<usize, usize>,
    cluster_ids: &[String],
) -> (Vec<ClusterOwnershipAlignment>, ConwaySummary) {
    let k = cluster_ids.len();
    let status = ownership.map_or(SignalAvailability::Unavailable, |o| o.status);
    if !status.is_active() {
        let alignments = (0..k).map(|_| unknown_alignment(0)).collect();
        return (
            alignments,
            ConwaySummary {
                status,
                aligned_clusters: 0,
                shared_clusters: 0,
                fragmented_clusters: 0,
                unknown_clusters: k,
                cross_cluster_owner_splits: Vec::new(),
            },
        );
    }
    let nodes = ownership.map_or(&[][..], |o| o.nodes.as_slice());
    let mut per_cluster: Vec<(u32, u32, BTreeMap<String, u32>)> = vec![(0, 0, BTreeMap::new()); k];
    for entry in nodes {
        accumulate_node_ownership(entry, name_to_idx, node_to_cluster, &mut per_cluster);
    }

    let mut alignments = Vec::with_capacity(k);
    let mut owner_clusters: BTreeMap<String, BTreeMap<String, u32>> = BTreeMap::new();
    let mut counts_by_kind = [0usize; 4];
    for (ci, (owned_files, unowned_files, counts)) in per_cluster.into_iter().enumerate() {
        for (owner, &files) in &counts {
            if files > 0 {
                owner_clusters
                    .entry(owner.clone())
                    .or_default()
                    .insert(cluster_ids[ci].clone(), files);
            }
        }
        let align = classify_cluster_ownership(owned_files, unowned_files, counts);
        counts_by_kind[align.alignment as usize] += 1;
        alignments.push(align);
    }
    let summary = ConwaySummary {
        status,
        aligned_clusters: counts_by_kind[ConwayAlignment::Aligned as usize],
        shared_clusters: counts_by_kind[ConwayAlignment::Shared as usize],
        fragmented_clusters: counts_by_kind[ConwayAlignment::Fragmented as usize],
        unknown_clusters: counts_by_kind[ConwayAlignment::Unknown as usize],
        cross_cluster_owner_splits: build_owner_splits(owner_clusters),
    };
    (alignments, summary)
}

fn build_owner_splits(
    owner_clusters: BTreeMap<String, BTreeMap<String, u32>>,
) -> Vec<OwnerClusterSplit> {
    let mut splits: Vec<OwnerClusterSplit> = owner_clusters
        .into_iter()
        .filter(|(_, by_cluster)| by_cluster.len() >= 2)
        .map(|(owner, files_by_cluster)| OwnerClusterSplit {
            owner,
            clusters: files_by_cluster.keys().cloned().collect(),
            files_by_cluster,
        })
        .collect();
    splits.sort_by(|a, b| {
        b.clusters
            .len()
            .cmp(&a.clusters.len())
            .then_with(|| a.owner.cmp(&b.owner))
    });
    splits
}

fn accumulate_node_ownership(
    entry: &NodeOwnership,
    name_to_idx: &BTreeMap<String, usize>,
    node_to_cluster: &BTreeMap<usize, usize>,
    per_cluster: &mut [(u32, u32, BTreeMap<String, u32>)],
) {
    let Some(&idx) = name_to_idx.get(&entry.node) else {
        return;
    };
    let Some(&ci) = node_to_cluster.get(&idx) else {
        return;
    };
    per_cluster[ci].0 += entry.owned_files;
    per_cluster[ci].1 += entry.unowned_files;
    for (owner, &count) in &entry.owner_file_counts {
        if count > 0 {
            *per_cluster[ci].2.entry(owner.clone()).or_default() += count;
        }
    }
}

fn unknown_alignment(unowned_files: u32) -> ClusterOwnershipAlignment {
    ClusterOwnershipAlignment {
        alignment: ConwayAlignment::Unknown,
        owned_files: 0,
        unowned_files,
        team_count: 0,
        dominant_owner: None,
        dominant_share: None,
        owners: Vec::new(),
    }
}

fn classify_cluster_ownership(
    owned_files: u32,
    unowned_files: u32,
    counts: BTreeMap<String, u32>,
) -> ClusterOwnershipAlignment {
    let total_assignments: u32 = counts.values().sum();
    if owned_files == 0 || total_assignments == 0 {
        return unknown_alignment(unowned_files);
    }
    let mut owners: Vec<OwnerShare> = counts
        .into_iter()
        .filter(|(_, files)| *files > 0)
        .map(|(owner, files)| OwnerShare {
            owner,
            files,
            share: files as f64 / total_assignments as f64,
        })
        .collect();
    owners.sort_by(|a, b| b.files.cmp(&a.files).then_with(|| a.owner.cmp(&b.owner)));
    let team_count = owners.len();
    let dominant_owner = Some(owners[0].owner.clone());
    let dominant_share = Some(owners[0].share);
    let alignment = classify_alignment(team_count, owners[0].share);
    ClusterOwnershipAlignment {
        alignment,
        owned_files,
        unowned_files,
        team_count,
        dominant_owner,
        dominant_share,
        owners,
    }
}

fn classify_alignment(team_count: usize, dominant_share: f64) -> ConwayAlignment {
    if team_count == 0 {
        ConwayAlignment::Unknown
    } else if team_count == 1 || dominant_share >= 0.80 - 1e-12 {
        ConwayAlignment::Aligned
    } else if team_count == 2 || dominant_share >= 0.50 - 1e-12 {
        ConwayAlignment::Shared
    } else {
        ConwayAlignment::Fragmented
    }
}
