//! Predicate evaluation, cache lookup, and edge attribution for architecture bisect (ADR 0029).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use svelo_analysis::{Scc, check_layer_pairs, cycle_hash};
use svelo_core::{Config, Graph, NodeId, SharedDatastoreScope, SveloError, schemas_match};

use crate::history::{StaticSnapshot, extract_static_snapshot};
use crate::history_cache::HistoryFrame;
use crate::snapshot::Snapshot;
use crate::staged::{edge_changes, graph_edges};

const MAX_BLAME_EDGES: usize = 50;

/// How a [`BlameTarget::Cycle`] matches cyclic SCCs in historical commits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CycleMatchMode {
    #[default]
    Exact,
    Overlap,
}

impl CycleMatchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Overlap => "overlap",
        }
    }
}

impl fmt::Display for CycleMatchMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CycleMatchMode {
    type Err = SveloError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "exact" => Ok(Self::Exact),
            "overlap" => Ok(Self::Overlap),
            other => Err(SveloError::Config(format!(
                "invalid cycle match mode {other:?}; expected exact or overlap"
            ))),
        }
    }
}

/// Finding predicate searched across commit history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlameTarget {
    Cycle {
        cycle_hash: String,
        #[serde(default)]
        nodes: Vec<String>,
        #[serde(default)]
        match_mode: CycleMatchMode,
    },
    CycleEdge {
        from: String,
        to: String,
    },
    LayerViolation {
        from: String,
        to: String,
    },
    SharedTable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schema: Option<String>,
        table: String,
    },
}

impl BlameTarget {
    pub(crate) fn needs_services(&self) -> bool {
        matches!(self, Self::SharedTable { .. })
    }

    pub(crate) fn target_modules(&self) -> Vec<String> {
        match self {
            Self::Cycle { nodes, .. } => nodes.clone(),
            Self::CycleEdge { from, to } | Self::LayerViolation { from, to } => {
                vec![from.clone(), to.clone()]
            }
            Self::SharedTable { .. } => Vec::new(),
        }
    }
}

/// One newly introduced or modified import edge attributed to the culprit commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlameEdgeEvidence {
    pub from: String,
    pub to: String,
    pub file: String,
    pub line: u32,
    pub raw: String,
}

/// Smaller cyclic SCC already present at the parent commit before expanding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredecessorCycle {
    pub cycle_hash: String,
    pub nodes: Vec<String>,
    pub added_nodes: Vec<String>,
}

/// Resolve a cycle finding ID (like `scc-1`) or bare `cycle_hash` against `--to`.
pub(crate) fn resolve_target_at_to(target: &BlameTarget, snap: &StaticSnapshot) -> BlameTarget {
    let BlameTarget::Cycle {
        cycle_hash: raw_id,
        nodes,
        match_mode,
    } = target
    else {
        return target.clone();
    };
    let scc_entries = cyclic_scc_members(&snap.view, &snap.sccs);
    if let Some((_, hash, members)) = scc_entries
        .iter()
        .find(|(id, hash, _)| id == raw_id || hash == raw_id)
    {
        return BlameTarget::Cycle {
            cycle_hash: hash.clone(),
            nodes: members.clone(),
            match_mode: *match_mode,
        };
    }
    if !nodes.is_empty() {
        let computed = cycle_hash(nodes);
        return BlameTarget::Cycle {
            cycle_hash: computed,
            nodes: nodes.clone(),
            match_mode: *match_mode,
        };
    }
    target.clone()
}

/// Check cached `.svelo/history/` snapshot and replay frame before checking out a commit.
pub(crate) fn probe_from_cache(
    target: &BlameTarget,
    snapshot: Option<&Snapshot>,
    frame: Option<&HistoryFrame>,
) -> Option<bool> {
    match target {
        BlameTarget::Cycle {
            cycle_hash,
            match_mode: CycleMatchMode::Exact,
            ..
        } => {
            if let Some(snap) = snapshot {
                return Some(snap.cycle_hashes.iter().any(|h| h == cycle_hash));
            }
            frame.map(|f| f.cycle_hashes.iter().any(|h| h == cycle_hash))
        }
        BlameTarget::Cycle {
            nodes,
            match_mode: CycleMatchMode::Overlap,
            ..
        } => frame.map(|f| frame_has_overlap(f, nodes)),
        BlameTarget::CycleEdge { from, to } => frame.filter(|f| !f.truncated).map(|f| {
            f.edges
                .iter()
                .any(|e| e.cyclic && e.from == *from && e.to == *to)
        }),
        BlameTarget::LayerViolation { from, to } => frame.filter(|f| !f.truncated).map(|f| {
            f.edges
                .iter()
                .any(|e| e.layer_violation && e.from == *from && e.to == *to)
        }),
        BlameTarget::SharedTable {
            schema: None,
            table,
        } => {
            let needle = table.trim().to_ascii_lowercase();
            snapshot
                .and_then(|s| s.services_summary.as_ref())
                .map(|summary| summary.shared_table_names.iter().any(|t| t == &needle))
        }
        BlameTarget::SharedTable {
            schema: Some(_), ..
        } => None,
    }
}

/// Evaluate `target` directly against a materialized commit working root.
pub(crate) fn evaluate_materialized(
    work_root: &Path,
    config: &Config,
    target: &BlameTarget,
) -> Result<(bool, Option<StaticSnapshot>), SveloError> {
    if let BlameTarget::SharedTable { schema, table } = target {
        let present = evaluate_shared_table(work_root, schema.as_deref(), table)?;
        return Ok((present, None));
    }
    let snap = extract_static_snapshot(work_root, config)?;
    let present = evaluate_on_snapshot(&snap, config, target)?;
    Ok((present, Some(snap)))
}

/// Evaluate `target` on an already-extracted [`StaticSnapshot`].
pub(crate) fn evaluate_on_snapshot(
    snap: &StaticSnapshot,
    config: &Config,
    target: &BlameTarget,
) -> Result<bool, SveloError> {
    match target {
        BlameTarget::Cycle {
            cycle_hash: hash,
            nodes,
            match_mode,
        } => Ok(match_cycle(
            &snap.view,
            &snap.sccs,
            hash,
            nodes,
            *match_mode,
        )),
        BlameTarget::CycleEdge { from, to } => Ok(has_cycle_edge(&snap.view, &snap.sccs, from, to)),
        BlameTarget::LayerViolation { from, to } => {
            let pairs = check_layer_pairs(&snap.view, &config.layers)?;
            Ok(pairs
                .iter()
                .any(|f| f.nodes.len() >= 2 && f.nodes[0] == *from && f.nodes[1] == *to))
        }
        BlameTarget::SharedTable { .. } => Ok(false),
    }
}

/// Find a smaller cyclic subset at the parent commit when an SCC grew at `culprit`.
pub(crate) fn find_predecessor_cycle(
    parent_snap: &StaticSnapshot,
    target: &BlameTarget,
) -> Option<PredecessorCycle> {
    let BlameTarget::Cycle {
        nodes,
        match_mode: CycleMatchMode::Exact,
        ..
    } = target
    else {
        return None;
    };
    if nodes.len() < 3 {
        return None;
    }
    let target_set: BTreeSet<&str> = nodes.iter().map(String::as_str).collect();
    let mut best: Option<(String, Vec<String>)> = None;
    for (_, hash, members) in cyclic_scc_members(&parent_snap.view, &parent_snap.sccs) {
        let is_strict_subset = members.len() >= 2
            && members.len() < nodes.len()
            && members.iter().all(|m| target_set.contains(m.as_str()));
        if is_strict_subset
            && best
                .as_ref()
                .is_none_or(|(_, prev)| members.len() > prev.len())
        {
            best = Some((hash, members));
        }
    }
    let (hash, prev_nodes) = best?;
    let prev_set: BTreeSet<&str> = prev_nodes.iter().map(String::as_str).collect();
    let added_nodes: Vec<String> = nodes
        .iter()
        .filter(|n| !prev_set.contains(n.as_str()))
        .cloned()
        .collect();
    Some(PredecessorCycle {
        cycle_hash: hash,
        nodes: prev_nodes,
        added_nodes,
    })
}

/// Attribute newly added/changed import edges between `parent` and `culprit` using
/// [`crate::staged::edge_changes`], and detect newly created/renamed target modules.
pub(crate) fn attribute_commit_edges(
    parent: Option<&StaticSnapshot>,
    culprit: &StaticSnapshot,
    target: &BlameTarget,
) -> (Vec<BlameEdgeEvidence>, Vec<String>) {
    let mut gaps = Vec::new();
    if let Some(prev) = parent {
        let prev_modules: BTreeSet<&str> =
            prev.view.nodes.iter().map(|n| n.name.as_str()).collect();
        let curr_modules: BTreeSet<&str> =
            culprit.view.nodes.iter().map(|n| n.name.as_str()).collect();
        for module in target.target_modules() {
            if curr_modules.contains(module.as_str()) && !prev_modules.contains(module.as_str()) {
                gaps.push(format!(
                    "module_created_or_renamed_at_commit: module `{module}` did not exist at the parent commit path"
                ));
            }
        }
    }
    let before = parent.map(|p| graph_edges(&p.view)).unwrap_or_default();
    let after = graph_edges(&culprit.view);
    let (added, _, changed) = edge_changes(&before, &after);
    let mut relevant = Vec::new();
    let mut fallback = Vec::new();
    for change in added.into_iter().chain(changed) {
        let old_refs: BTreeSet<(&str, u32, &str)> = change
            .before
            .iter()
            .map(|r| (r.file.as_str(), r.line, r.raw.as_str()))
            .collect();
        let is_rel = edge_matches_target(&change.from, &change.to, target);
        for r in &change.after {
            if old_refs.contains(&(r.file.as_str(), r.line, r.raw.as_str())) {
                continue;
            }
            let item = BlameEdgeEvidence {
                from: change.from.clone(),
                to: change.to.clone(),
                file: r.file.clone(),
                line: r.line,
                raw: r.raw.clone(),
            };
            if is_rel {
                relevant.push(item);
            } else {
                fallback.push(item);
            }
        }
    }
    let mut chosen = if relevant.is_empty() {
        fallback
    } else {
        relevant
    };
    chosen.truncate(MAX_BLAME_EDGES);
    (chosen, gaps)
}

fn evaluate_shared_table(
    work_root: &Path,
    schema: Option<&str>,
    table: &str,
) -> Result<bool, SveloError> {
    let target_table = table.trim().to_ascii_lowercase();
    let target_schema = schema
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let topo = svelo_services::analyze_services(work_root)?;
    for shared in &topo.datastores.shared {
        if shared.scope != SharedDatastoreScope::Table
            || !shared.tables.iter().any(|t| t == &target_table)
        {
            continue;
        }
        let Some(ref expected_schema) = target_schema else {
            return Ok(true);
        };
        let matching_services = services_with_schema(
            &topo.datastores,
            &shared.services,
            &target_table,
            expected_schema,
        );
        if matching_services >= 2 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn services_with_schema(
    ds: &svelo_core::ServiceDatastores,
    shared_services: &[String],
    table: &str,
    schema: &str,
) -> usize {
    let allowed: BTreeSet<&str> = shared_services.iter().map(String::as_str).collect();
    let mut matched = BTreeSet::new();
    for entry in &ds.tables {
        if allowed.contains(entry.service.as_str())
            && entry.name == table
            && schemas_match(entry.schema.as_deref(), Some(schema))
        {
            matched.insert(entry.service.as_str());
        }
    }
    for access in &ds.accesses {
        if allowed.contains(access.service.as_str())
            && access.table == table
            && schemas_match(access.schema.as_deref(), Some(schema))
        {
            matched.insert(access.service.as_str());
        }
    }
    matched.len()
}

fn cyclic_scc_members(view: &Graph, sccs: &[Scc]) -> Vec<(String, String, Vec<String>)> {
    let names: BTreeMap<NodeId, &str> =
        view.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
    sccs.iter()
        .filter(|s| s.node_ids.len() > 1)
        .map(|scc| {
            let mut members: Vec<String> = scc
                .node_ids
                .iter()
                .filter_map(|id| names.get(id).map(|n| (*n).to_string()))
                .collect();
            members.sort();
            let hash = cycle_hash(&members);
            (scc.id.clone(), hash, members)
        })
        .collect()
}

fn match_cycle(
    view: &Graph,
    sccs: &[Scc],
    target_hash: &str,
    target_nodes: &[String],
    mode: CycleMatchMode,
) -> bool {
    let entries = cyclic_scc_members(view, sccs);
    match mode {
        CycleMatchMode::Exact => entries.iter().any(|(_, hash, _)| hash == target_hash),
        CycleMatchMode::Overlap => {
            let wanted: BTreeSet<&str> = target_nodes.iter().map(String::as_str).collect();
            entries.iter().any(|(_, _, members)| {
                members
                    .iter()
                    .filter(|m| wanted.contains(m.as_str()))
                    .count()
                    >= 2
            })
        }
    }
}

fn has_cycle_edge(view: &Graph, sccs: &[Scc], from: &str, to: &str) -> bool {
    let mut scc_of: BTreeMap<&str, usize> = BTreeMap::new();
    let names: BTreeMap<NodeId, &str> =
        view.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
    for (idx, scc) in sccs.iter().filter(|s| s.node_ids.len() > 1).enumerate() {
        for id in &scc.node_ids {
            if let Some(name) = names.get(id) {
                scc_of.insert(*name, idx);
            }
        }
    }
    let same_scc = scc_of.contains_key(from) && scc_of.get(from) == scc_of.get(to);
    same_scc
        && view.edges.iter().any(|e| {
            names.get(&e.from).copied() == Some(from) && names.get(&e.to).copied() == Some(to)
        })
}

fn frame_has_overlap(frame: &HistoryFrame, target_nodes: &[String]) -> bool {
    let wanted: BTreeSet<&str> = target_nodes.iter().map(String::as_str).collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for node in &frame.nodes {
        if let Some(scc_id) = node.scc_id.as_deref()
            && wanted.contains(node.name.as_str())
        {
            *counts.entry(scc_id).or_default() += 1;
        }
    }
    counts.values().any(|&c| c >= 2)
}

fn edge_matches_target(from: &str, to: &str, target: &BlameTarget) -> bool {
    match target {
        BlameTarget::Cycle { nodes, .. } => {
            nodes.iter().any(|n| n == from) && nodes.iter().any(|n| n == to)
        }
        BlameTarget::CycleEdge {
            from: want_from,
            to: want_to,
        }
        | BlameTarget::LayerViolation {
            from: want_from,
            to: want_to,
        } => from == want_from && to == want_to,
        BlameTarget::SharedTable { .. } => false,
    }
}
