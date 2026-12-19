//! Bridge from bounded-context proposals into Svelo's frozen `SimOp`
//! virtual refactoring simulation (ADR 0034 §5, ADR 0011).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use svelo_core::{Cut, Graph, LayerConfig, NodeKind, SveloError};

use crate::clustering::explain::ClusterCutEdge;
use crate::clustering::signals::{ClusteringInput, SignalMatrix};
use crate::simulate::{SimDelta, SimOp, apply_ops, simulate, simulate_applied};

/// Ready-to-run simulation plan (`Vec<SimOp>`) paired with its precomputed [`SimDelta`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterSimulationPreview {
    pub ops: Vec<SimOp>,
    pub delta: SimDelta,
}

/// Candidate `SimOp::MoveNode` omitted from `rehome_sim` because `apply_ops` rejected it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedRehomeMove {
    pub node: String,
    pub target_parent: String,
    pub reason: String,
}

/// Validated re-homing plan moving outlier cluster members under the cluster's
/// dominant existing `NodeKind::Module` parent (`>= 50%` of members).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RehomeSimulationPreview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_parent: Option<String>,
    pub ops: Vec<SimOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<SimDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_moves: Vec<SkippedRehomeMove>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Per-cluster and global simulation previews built from the frozen `SimOp` API.
pub(crate) struct SimulationPreviews {
    pub extraction: Vec<ClusterSimulationPreview>,
    pub rehome: Vec<RehomeSimulationPreview>,
    pub decomposition: ClusterSimulationPreview,
}

/// Build validated `extraction_sim`, `rehome_sim` and `decomposition_sim`
/// previews without altering the frozen [`SimOp`] contract.
pub(crate) fn build_simulation_previews(
    input: &ClusteringInput<'_>,
    matrix: &SignalMatrix,
    clusters: &[Vec<usize>],
    cluster_cut_edges: &[&[ClusterCutEdge]],
) -> Result<SimulationPreviews, SveloError> {
    let view_cut = Cut::new(input.view.nodes.iter().map(|n| n.id));
    let (full_graph, cut, layers): (&Graph, &Cut, &[LayerConfig]) = match input.simulation {
        Some(ctx) => (ctx.full_graph, ctx.cut, ctx.layers),
        None => (input.view, &view_cut, &[]),
    };

    let mut extraction = Vec::with_capacity(clusters.len());
    let mut rehome = Vec::with_capacity(clusters.len());
    for (member_idxs, cut_edges) in clusters.iter().zip(cluster_cut_edges.iter()) {
        let ops = cut_edges_to_ops(cut_edges);
        // CutEdge on visible cut nodes is exact on the aggregated view and
        // avoids re-aggregating full_graph for every cluster.
        let delta = simulate(input.view, &view_cut, &ops, layers)?;
        extraction.push(ClusterSimulationPreview { ops, delta });

        let members: Vec<&str> = member_idxs
            .iter()
            .map(|&idx| matrix.node_names[idx].as_str())
            .collect();
        rehome.push(build_rehome_preview(full_graph, cut, layers, &members)?);
    }

    let decomp_ops = full_decomposition_ops(input.view, matrix, clusters);
    let decomp_delta = simulate(input.view, &view_cut, &decomp_ops, layers)?;
    let decomposition = ClusterSimulationPreview {
        ops: decomp_ops,
        delta: decomp_delta,
    };

    Ok(SimulationPreviews {
        extraction,
        rehome,
        decomposition,
    })
}

fn cut_edges_to_ops(cut_edges: &[ClusterCutEdge]) -> Vec<SimOp> {
    let mut pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    for edge in cut_edges {
        pairs.insert((edge.from.as_str(), edge.to.as_str()));
    }
    pairs
        .into_iter()
        .map(|(from, to)| SimOp::CutEdge {
            from: from.to_string(),
            to: to.to_string(),
        })
        .collect()
}

fn full_decomposition_ops(
    view: &Graph,
    matrix: &SignalMatrix,
    clusters: &[Vec<usize>],
) -> Vec<SimOp> {
    let mut node_to_cluster: BTreeMap<usize, usize> = BTreeMap::new();
    for (ci, members) in clusters.iter().enumerate() {
        for &idx in members {
            node_to_cluster.insert(idx, ci);
        }
    }
    let mut pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    for edge in &view.edges {
        let (Some(from_name), Some(to_name)) = (view.node_name(edge.from), view.node_name(edge.to))
        else {
            continue;
        };
        let (Some(&u), Some(&v)) = (
            matrix.name_to_idx.get(from_name),
            matrix.name_to_idx.get(to_name),
        ) else {
            continue;
        };
        if let (Some(&cu), Some(&cv)) = (node_to_cluster.get(&u), node_to_cluster.get(&v))
            && cu != cv
        {
            pairs.insert((from_name, to_name));
        }
    }
    pairs
        .into_iter()
        .map(|(from, to)| SimOp::CutEdge {
            from: from.to_string(),
            to: to.to_string(),
        })
        .collect()
}

fn build_rehome_preview(
    full_graph: &Graph,
    cut: &Cut,
    layers: &[LayerConfig],
    members: &[&str],
) -> Result<RehomeSimulationPreview, SveloError> {
    let Some(target_parent) = dominant_module_parent(full_graph, members) else {
        return Ok(RehomeSimulationPreview {
            target_parent: None,
            ops: Vec::new(),
            delta: None,
            skipped_moves: Vec::new(),
            note: Some(
                "No existing module parent covers >= 50% of cluster members; re-homing requires a new container."
                    .to_string(),
            ),
        });
    };

    let candidates = outlier_members(full_graph, members, &target_parent);
    if candidates.is_empty() {
        return Ok(RehomeSimulationPreview {
            target_parent: Some(target_parent),
            ops: Vec::new(),
            delta: None,
            skipped_moves: Vec::new(),
            note: Some(
                "All cluster members already reside under the dominant module parent.".to_string(),
            ),
        });
    }

    let mut work = full_graph.clone();
    let mut valid_ops = Vec::new();
    let mut skipped_moves = Vec::new();
    for node in candidates {
        let op = SimOp::MoveNode {
            node: node.clone(),
            new_parent: target_parent.clone(),
        };
        match apply_ops(&work, std::slice::from_ref(&op)) {
            Ok(next) => {
                work = next;
                valid_ops.push(op);
            }
            Err(err) => {
                skipped_moves.push(SkippedRehomeMove {
                    node,
                    target_parent: target_parent.clone(),
                    reason: err.to_string(),
                });
            }
        }
    }

    let delta = if valid_ops.is_empty() {
        None
    } else {
        Some(simulate_applied(
            full_graph, &work, cut, &valid_ops, layers,
        )?)
    };
    let note = if skipped_moves.is_empty() {
        None
    } else {
        Some(format!(
            "{} candidate re-homing move(s) were skipped because applying them would conflict with the current graph.",
            skipped_moves.len()
        ))
    };

    Ok(RehomeSimulationPreview {
        target_parent: Some(target_parent),
        ops: valid_ops,
        delta,
        skipped_moves,
        note,
    })
}

fn dominant_module_parent(full_graph: &Graph, members: &[&str]) -> Option<String> {
    if members.is_empty() {
        return None;
    }
    let by_name: BTreeMap<&str, &svelo_core::Node> = full_graph
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n))
        .collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for &name in members {
        let Some(node) = by_name.get(name) else {
            continue;
        };
        let Some(parent) = node.parent.and_then(|pid| full_graph.node(pid)) else {
            continue;
        };
        if parent.kind == NodeKind::Module {
            *counts.entry(parent.name.as_str()).or_default() += 1;
        }
    }
    let (best_name, best_count) = counts
        .into_iter()
        .max_by(|(na, ca), (nb, cb)| ca.cmp(cb).then_with(|| nb.cmp(na)))?;
    (best_count * 2 >= members.len()).then(|| best_name.to_string())
}

fn outlier_members(full_graph: &Graph, members: &[&str], target_parent: &str) -> Vec<String> {
    let by_name: BTreeMap<&str, &svelo_core::Node> = full_graph
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n))
        .collect();
    let mut out = Vec::new();
    for &name in members {
        if name == target_parent {
            continue;
        }
        let parent_name = by_name
            .get(name)
            .and_then(|n| n.parent)
            .and_then(|pid| full_graph.node_name(pid));
        if parent_name != Some(target_parent) {
            out.push(name.to_string());
        }
    }
    out.sort();
    out
}
