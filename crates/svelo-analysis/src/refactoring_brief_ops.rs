//! Operation-level description, invariants, and affected-module helpers
//! for [`crate::refactoring_brief`].
//!
//! Kept in a sibling module with a one-way dependency
//! (`refactoring_brief` -> `refactoring_brief_ops`) so `refactoring_brief.rs`
//! stays compact and no file-level dependency cycle is introduced.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use svelo_core::{Edge, Graph, NodeId, NodeKind, Ref, SveloError};

use crate::simulate::{SimNodeKind, SimOp, apply_ops, subtree};
use crate::simulate_add::resolve_node_kind;

/// Maximum deduplicated `file:line:raw` evidence entries stored per operation.
pub const MAX_BRIEF_EVIDENCE: usize = 50;

/// One refactoring operation with its concrete source evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefOperation {
    pub op: SimOp,
    pub summary: String,
    pub affected_files: Vec<String>,
    pub reference_count: u64,
    pub reference_lower_bound: bool,
    pub evidence: Vec<Ref>,
    pub evidence_truncated: bool,
}

/// Directed module/file edge that must have zero remaining subtree edges.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RemovedEdgeInvariant {
    pub from: String,
    pub to: String,
}

/// Node relocation expected after `SimOp::MoveNode`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RelocatedNodeInvariant {
    pub old_name: String,
    pub new_name: String,
}

/// Node merge expected after `SimOp::Merge`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MergedNodeInvariant {
    pub survivor: String,
    pub absorbed: String,
}

/// Planned node creation expected after `SimOp::AddNode`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AddedNodeInvariant {
    pub node: String,
    pub kind: SimNodeKind,
}

/// Planned directed dependency expected after `SimOp::AddEdge`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AddedEdgeInvariant {
    pub from: String,
    pub to: String,
}

pub(crate) struct OpInvariants {
    pub removed_edges: Vec<RemovedEdgeInvariant>,
    pub relocated_nodes: Vec<RelocatedNodeInvariant>,
    pub merged_nodes: Vec<MergedNodeInvariant>,
    pub added_nodes: Vec<AddedNodeInvariant>,
    pub added_edges: Vec<AddedEdgeInvariant>,
}

/// Resolve the [`SimNodeKind`] of an [`SimOp::AddNode`] using the same
/// path-extension inference rule as [`crate::simulate_add`].
pub(crate) fn resolve_sim_node_kind(path: &str, explicit: Option<SimNodeKind>) -> SimNodeKind {
    match resolve_node_kind(path, explicit) {
        NodeKind::File => SimNodeKind::File,
        NodeKind::Module => SimNodeKind::Module,
    }
}

pub(crate) fn collect_operations(
    file_graph: &Graph,
    ops: &[SimOp],
) -> Result<Vec<BriefOperation>, SveloError> {
    let mut work = file_graph.clone();
    let mut out = Vec::with_capacity(ops.len());
    for op in ops {
        out.push(describe_op(&work, op)?);
        work = apply_ops(&work, std::slice::from_ref(op))?;
    }
    Ok(out)
}

fn find_node(g: &Graph, name: &str) -> Result<NodeId, SveloError> {
    g.nodes
        .iter()
        .find(|n| n.name == name)
        .map(|n| n.id)
        .ok_or_else(|| SveloError::Analysis(format!("brief: no node named \"{name}\"")))
}

fn describe_op(g: &Graph, op: &SimOp) -> Result<BriefOperation, SveloError> {
    match op {
        SimOp::CutEdge { from, to } => describe_cut(g, op, from, to),
        SimOp::MoveNode { node, new_parent } => {
            describe_subtree_op(g, op, node, format!("Move {node} under {new_parent}"))
        }
        SimOp::Merge { survivor, absorbed } => {
            describe_subtree_op(g, op, absorbed, format!("Merge {absorbed} into {survivor}"))
        }
        SimOp::AddNode { node, kind } => Ok(describe_add_node(op, node, *kind)),
        SimOp::AddEdge { from, to } => describe_add_edge(g, op, from, to),
    }
}

fn describe_subtree_op(
    g: &Graph,
    op: &SimOp,
    target: &str,
    summary: String,
) -> Result<BriefOperation, SveloError> {
    let id = find_node(g, target)?;
    let sub = subtree(g, id);
    let files = subtree_files(g, &sub);
    let edges: Vec<&Edge> = g
        .edges
        .iter()
        .filter(|e| sub.contains(&e.from) || sub.contains(&e.to))
        .collect();
    Ok(build_op_evidence(op, summary, files, &edges))
}

fn describe_add_node(op: &SimOp, node: &str, kind: Option<SimNodeKind>) -> BriefOperation {
    let resolved = resolve_sim_node_kind(node, kind);
    let affected_files = match resolved {
        SimNodeKind::File => vec![node.to_string()],
        SimNodeKind::Module => Vec::new(),
    };
    BriefOperation {
        op: op.clone(),
        summary: format!("Add {} {node}", resolved.as_str()),
        affected_files,
        reference_count: 0,
        reference_lower_bound: false,
        evidence: Vec::new(),
        evidence_truncated: false,
    }
}

fn describe_add_edge(
    g: &Graph,
    op: &SimOp,
    from: &str,
    to: &str,
) -> Result<BriefOperation, SveloError> {
    let from_id = find_node(g, from)?;
    let _to_id = find_node(g, to)?;
    let affected_files = subtree_files(g, &subtree(g, from_id));
    Ok(BriefOperation {
        op: op.clone(),
        summary: format!("Add dependency {from} -> {to}"),
        affected_files,
        reference_count: 0,
        reference_lower_bound: false,
        evidence: Vec::new(),
        evidence_truncated: false,
    })
}

fn describe_cut(g: &Graph, op: &SimOp, from: &str, to: &str) -> Result<BriefOperation, SveloError> {
    let from_sub = subtree(g, find_node(g, from)?);
    let to_sub = subtree(g, find_node(g, to)?);
    let edges: Vec<&Edge> = g
        .edges
        .iter()
        .filter(|e| from_sub.contains(&e.from) && to_sub.contains(&e.to))
        .collect();
    let mut files = BTreeSet::new();
    for edge in &edges {
        if edge.refs.is_empty() {
            if let Some(name) = g.node_name(edge.from) {
                files.insert(name.to_string());
            }
        } else {
            for r in &edge.refs {
                files.insert(r.file.clone());
            }
        }
    }
    Ok(build_op_evidence(
        op,
        format!("Cut dependency {from} -> {to}"),
        files.into_iter().collect(),
        &edges,
    ))
}

fn subtree_files(g: &Graph, sub: &BTreeSet<NodeId>) -> Vec<String> {
    let mut files: Vec<String> = g
        .nodes
        .iter()
        .filter(|n| sub.contains(&n.id) && n.kind == NodeKind::File)
        .map(|n| n.name.clone())
        .collect();
    files.sort();
    files
}

fn build_op_evidence(
    op: &SimOp,
    summary: String,
    affected_files: Vec<String>,
    edges: &[&Edge],
) -> BriefOperation {
    let reference_count: u64 = edges.iter().map(|e| e.weight()).sum();
    let reference_lower_bound = edges.iter().any(|e| e.count.is_none());
    let unique: BTreeSet<(&str, u32, &str)> = edges
        .iter()
        .flat_map(|e| &e.refs)
        .map(|r| (r.file.as_str(), r.line, r.raw.as_str()))
        .collect();
    let evidence_truncated = unique.len() > MAX_BRIEF_EVIDENCE
        || edges
            .iter()
            .any(|e| e.count.is_none_or(|c| c > e.refs.len() as u64));
    let evidence = unique
        .into_iter()
        .take(MAX_BRIEF_EVIDENCE)
        .map(|(file, line, raw)| Ref {
            file: file.into(),
            line,
            raw: raw.into(),
        })
        .collect();
    BriefOperation {
        op: op.clone(),
        summary,
        affected_files,
        reference_count,
        reference_lower_bound,
        evidence,
        evidence_truncated,
    }
}

pub(crate) fn op_invariants(ops: &[SimOp]) -> OpInvariants {
    let mut removed = BTreeSet::new();
    let mut relocated = BTreeSet::new();
    let mut merged = BTreeSet::new();
    let mut added_nodes = BTreeSet::new();
    let mut added_edges = BTreeSet::new();
    for op in ops {
        match op {
            SimOp::CutEdge { from, to } => {
                removed.insert(RemovedEdgeInvariant {
                    from: from.clone(),
                    to: to.clone(),
                });
            }
            SimOp::MoveNode { node, new_parent } => {
                let base = node.rsplit('/').next().unwrap_or(node);
                relocated.insert(RelocatedNodeInvariant {
                    old_name: node.clone(),
                    new_name: format!("{new_parent}/{base}"),
                });
            }
            SimOp::Merge { survivor, absorbed } => {
                merged.insert(MergedNodeInvariant {
                    survivor: survivor.clone(),
                    absorbed: absorbed.clone(),
                });
            }
            SimOp::AddNode { node, kind } => {
                added_nodes.insert(AddedNodeInvariant {
                    node: node.clone(),
                    kind: resolve_sim_node_kind(node, *kind),
                });
            }
            SimOp::AddEdge { from, to } => {
                added_edges.insert(AddedEdgeInvariant {
                    from: from.clone(),
                    to: to.clone(),
                });
            }
        }
    }
    OpInvariants {
        removed_edges: removed.into_iter().collect(),
        relocated_nodes: relocated.into_iter().collect(),
        merged_nodes: merged.into_iter().collect(),
        added_nodes: added_nodes.into_iter().collect(),
        added_edges: added_edges.into_iter().collect(),
    }
}

fn record_node_modules(name: &str, is_module: bool, affected: &mut BTreeSet<String>) {
    let mut has_parent = false;
    for (idx, _) in name.match_indices('/') {
        affected.insert(name[..idx].to_string());
        has_parent = true;
    }
    if is_module || !has_parent {
        affected.insert(name.to_string());
    }
}

pub(crate) fn collect_op_affected_modules(
    ops: &[SimOp],
    after_graph: &Graph,
    affected: &mut BTreeSet<String>,
    forbidden: &mut BTreeSet<String>,
) {
    for op in ops {
        match op {
            SimOp::CutEdge { from, to } => {
                affected.extend([from.clone(), to.clone()]);
                forbidden.insert(format!("{from} -> {to} (cut target)"));
            }
            SimOp::MoveNode {
                node: a,
                new_parent: b,
            }
            | SimOp::Merge {
                survivor: a,
                absorbed: b,
            } => {
                affected.extend([a.clone(), b.clone()]);
            }
            SimOp::AddNode { node, kind } => {
                let is_mod = resolve_sim_node_kind(node, *kind) == SimNodeKind::Module;
                record_node_modules(node, is_mod, affected);
            }
            SimOp::AddEdge { from, to } => {
                for ep in [from, to] {
                    let is_mod = after_graph
                        .nodes
                        .iter()
                        .find(|n| n.name == *ep)
                        .is_some_and(|n| n.kind == NodeKind::Module);
                    record_node_modules(ep, is_mod, affected);
                }
            }
        }
    }
}
