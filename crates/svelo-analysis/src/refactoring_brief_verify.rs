//! Renumbering-proof verification of [`RefactoringBrief`] and [`TargetInvariants`] (ADR 0031).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use svelo_core::{Cut, DependencyRule, Graph, LayerConfig, NodeKind, Ref, SveloError, aggregate};

use crate::baseline::cycle_hash;
use crate::lakos::lakos_metrics_with_sccs;
use crate::refactoring_brief::{
    BRIEF_SCHEMA_VERSION, RefactoringBrief, TargetInvariants, declared_layer_pairs,
    scc_member_names,
};
use crate::rules::dependency_rule_violations;
use crate::scc::{Scc, find_sccs};
use crate::simulate::subtree;

/// Pass/fail status of a single check or the overall verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BriefCheckStatus {
    Pass,
    Fail,
}

/// One deterministic verification check with optional `file:line` evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefCheckItem {
    pub check: String,
    pub status: BriefCheckStatus,
    pub message: String,
    pub evidence: Vec<Ref>,
}

/// Actual vs expected structural metrics (informational, never fails alone).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BriefMetricsComparison {
    pub scc_count_expected: u32,
    pub scc_count_actual: u32,
    pub acd_expected: f64,
    pub acd_actual: f64,
}

/// Complete verification outcome for a [`RefactoringBrief`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BriefVerificationResult {
    pub brief_id: String,
    pub status: BriefCheckStatus,
    pub checks: Vec<BriefCheckItem>,
    pub metrics: BriefMetricsComparison,
    pub limitations: Vec<String>,
}

struct CurrentScc {
    id: String,
    hash: String,
    members: BTreeSet<String>,
    evidence: Vec<Ref>,
}

/// Verify `brief` against the current `file_graph` at `cut` under current
/// `layers` and `dependency_rules`.
pub fn verify_refactoring_brief(
    brief: &RefactoringBrief,
    file_graph: &Graph,
    cut: &Cut,
    layers: &[LayerConfig],
    dependency_rules: &[DependencyRule],
) -> Result<BriefVerificationResult, SveloError> {
    if brief.schema_version != BRIEF_SCHEMA_VERSION {
        return Err(SveloError::Analysis(format!(
            "unsupported refactoring brief schema_version {} (expected {})",
            brief.schema_version, BRIEF_SCHEMA_VERSION
        )));
    }
    verify_invariants(
        &brief.brief_id,
        &brief.target_invariants,
        file_graph,
        cut,
        layers,
        dependency_rules,
    )
}

/// Verify [`TargetInvariants`] directly (used by both [`verify_refactoring_brief`]
/// and MCP inline-invariant verification).
pub fn verify_invariants(
    brief_id: &str,
    inv: &TargetInvariants,
    file_graph: &Graph,
    cut: &Cut,
    layers: &[LayerConfig],
    dependency_rules: &[DependencyRule],
) -> Result<BriefVerificationResult, SveloError> {
    let view = aggregate(file_graph, cut);
    let raw_sccs = find_sccs(&view);
    let current_sccs = index_current_sccs(&view, &raw_sccs);
    let mut checks = Vec::new();
    check_resolved_cycles(inv, &current_sccs, &mut checks);
    check_removed_edges(inv, file_graph, &mut checks);
    check_moves_and_merges(inv, file_graph, &mut checks);
    check_added_nodes(inv, file_graph, &mut checks);
    check_added_edges(inv, file_graph, &mut checks);
    check_no_new_cycles(inv, &current_sccs, &mut checks);
    if inv.forbid_new_cycles && inv.check_file_cycles {
        check_no_new_file_cycles(inv, file_graph, &current_sccs, &mut checks);
    }
    check_no_new_layers(inv, &view, layers, &mut checks)?;
    check_no_new_dep_rules(inv, file_graph, dependency_rules, &mut checks)?;
    let (_, acd_actual, _) = lakos_metrics_with_sccs(&view, &raw_sccs);
    let status = if checks.iter().any(|c| c.status == BriefCheckStatus::Fail) {
        BriefCheckStatus::Fail
    } else {
        BriefCheckStatus::Pass
    };
    Ok(BriefVerificationResult {
        brief_id: brief_id.to_string(),
        status,
        checks,
        metrics: BriefMetricsComparison {
            scc_count_expected: inv.expected_scc_count_after,
            scc_count_actual: raw_sccs.len() as u32,
            acd_expected: inv.expected_acd_after,
            acd_actual,
        },
        limitations: vec![
            "Static verification checks structural invariants only and does not replace project tests."
                .into(),
        ],
    })
}

fn index_current_sccs(view: &Graph, sccs: &[Scc]) -> Vec<CurrentScc> {
    let refs_of: BTreeMap<(u32, u32), &Vec<Ref>> = view
        .edges
        .iter()
        .map(|e| ((e.from.0, e.to.0), &e.refs))
        .collect();
    sccs.iter()
        .map(|scc| {
            let names = scc_member_names(view, scc);
            let hash = cycle_hash(&names);
            let mut ev: Vec<Ref> = scc
                .edges
                .iter()
                .filter_map(|(f, t)| refs_of.get(&(f.0, t.0)).copied())
                .flatten()
                .cloned()
                .collect();
            ev.sort_by(|a, b| (&a.file, a.line, &a.raw).cmp(&(&b.file, b.line, &b.raw)));
            ev.dedup();
            ev.truncate(10);
            CurrentScc {
                id: scc.id.clone(),
                hash,
                members: names.into_iter().collect(),
                evidence: ev,
            }
        })
        .collect()
}

fn check_resolved_cycles(
    inv: &TargetInvariants,
    current_sccs: &[CurrentScc],
    checks: &mut Vec<BriefCheckItem>,
) {
    // Moving a target cycle does not break it: also compare under the old names.
    let moves = moved_back(inv);
    let before_moves: Vec<HashSet<String>> = current_sccs
        .iter()
        .map(|scc| original_members(&moves, &scc.members).into_iter().collect())
        .collect();
    for target in &inv.resolved_cycles {
        let hit = current_sccs.iter().zip(&before_moves).find(|(scc, old)| {
            scc.hash == target.cycle_hash
                || (!target.members.is_empty() && target.members.iter().all(|m| old.contains(m)))
                || (!target.members.is_empty()
                    && target.members.iter().all(|m| scc.members.contains(m)))
        });
        match hit {
            Some((scc, _)) => checks.push(BriefCheckItem {
                check: "resolved_cycle".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "Target cycle {} ({}) still present in current SCC {} ({})",
                    target.before_id,
                    target.members.join(", "),
                    scc.id,
                    scc.members.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
                evidence: scc.evidence.clone(),
            }),
            None => checks.push(BriefCheckItem {
                check: "resolved_cycle".into(),
                status: BriefCheckStatus::Pass,
                message: format!(
                    "Target cycle {} ({}) broken",
                    target.before_id,
                    target.members.join(", ")
                ),
                evidence: Vec::new(),
            }),
        }
    }
}

fn remaining_subtree_edges(
    file_graph: &Graph,
    from_sub: &BTreeSet<svelo_core::NodeId>,
    to_sub: &BTreeSet<svelo_core::NodeId>,
) -> (usize, Vec<Ref>) {
    let mut count = 0usize;
    let mut refs = Vec::new();
    for edge in &file_graph.edges {
        if !from_sub.contains(&edge.from) || !to_sub.contains(&edge.to) {
            continue;
        }
        count += 1;
        if !edge.refs.is_empty() {
            refs.extend(edge.refs.iter().cloned());
        } else if let Some(name) = file_graph.node_name(edge.from) {
            let to_name = file_graph.node_name(edge.to).unwrap_or("");
            refs.push(Ref {
                file: name.to_string(),
                line: 0,
                raw: format!("{name} -> {to_name}"),
            });
        }
    }
    refs.sort_by(|a, b| (&a.file, a.line, &a.raw).cmp(&(&b.file, b.line, &b.raw)));
    refs.dedup();
    refs.truncate(20);
    (count, refs)
}

fn check_removed_edges(
    inv: &TargetInvariants,
    file_graph: &Graph,
    checks: &mut Vec<BriefCheckItem>,
) {
    for target in &inv.removed_edges {
        let from_id = file_graph.nodes.iter().find(|n| n.name == target.from);
        let to_id = file_graph.nodes.iter().find(|n| n.name == target.to);
        let Some((from_node, to_node)) = from_id.zip(to_id) else {
            checks.push(BriefCheckItem {
                check: "removed_edge".into(),
                status: BriefCheckStatus::Pass,
                message: format!("Edge {} -> {} removed", target.from, target.to),
                evidence: Vec::new(),
            });
            continue;
        };
        let from_sub = subtree(file_graph, from_node.id);
        let to_sub = subtree(file_graph, to_node.id);
        let (remaining_edges, remaining_refs) =
            remaining_subtree_edges(file_graph, &from_sub, &to_sub);
        if remaining_edges > 0 {
            checks.push(BriefCheckItem {
                check: "removed_edge".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "Edge {} -> {} still has {} remaining dependency edge(s)",
                    target.from, target.to, remaining_edges
                ),
                evidence: remaining_refs,
            });
        } else {
            checks.push(BriefCheckItem {
                check: "removed_edge".into(),
                status: BriefCheckStatus::Pass,
                message: format!("Edge {} -> {} removed", target.from, target.to),
                evidence: Vec::new(),
            });
        }
    }
}

fn check_moves_and_merges(
    inv: &TargetInvariants,
    file_graph: &Graph,
    checks: &mut Vec<BriefCheckItem>,
) {
    let names: BTreeSet<&str> = file_graph.nodes.iter().map(|n| n.name.as_str()).collect();
    for reloc in &inv.relocated_nodes {
        let old_present = names.contains(reloc.old_name.as_str());
        let new_present = names.contains(reloc.new_name.as_str());
        let ok = !old_present && new_present;
        checks.push(BriefCheckItem {
            check: "relocated_node".into(),
            status: if ok {
                BriefCheckStatus::Pass
            } else {
                BriefCheckStatus::Fail
            },
            message: if ok {
                format!("Moved {} -> {}", reloc.old_name, reloc.new_name)
            } else {
                format!(
                    "Expected {} to move to {} (old_present={}, new_present={})",
                    reloc.old_name, reloc.new_name, old_present, new_present
                )
            },
            evidence: Vec::new(),
        });
    }
    for merged in &inv.merged_nodes {
        let absorbed_present = names.contains(merged.absorbed.as_str());
        let survivor_present = names.contains(merged.survivor.as_str());
        let ok = !absorbed_present && survivor_present;
        checks.push(BriefCheckItem {
            check: "merged_node".into(),
            status: if ok {
                BriefCheckStatus::Pass
            } else {
                BriefCheckStatus::Fail
            },
            message: if ok {
                format!("Merged {} into {}", merged.absorbed, merged.survivor)
            } else {
                format!(
                    "Expected {} to merge into {} (absorbed_present={}, survivor_present={})",
                    merged.absorbed, merged.survivor, absorbed_present, survivor_present
                )
            },
            evidence: Vec::new(),
        });
    }
}

fn node_kind_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::File => "file",
        NodeKind::Module => "module",
    }
}

fn check_added_nodes(inv: &TargetInvariants, file_graph: &Graph, checks: &mut Vec<BriefCheckItem>) {
    let by_name: BTreeMap<&str, NodeKind> = file_graph
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.kind))
        .collect();
    for target in &inv.added_nodes {
        let expected = target.kind.to_node_kind();
        match by_name.get(target.node.as_str()).copied() {
            Some(actual) if actual == expected => checks.push(BriefCheckItem {
                check: "added_node".into(),
                status: BriefCheckStatus::Pass,
                message: format!("Added {} {} exists", target.kind.as_str(), target.node),
                evidence: Vec::new(),
            }),
            Some(actual) => checks.push(BriefCheckItem {
                check: "added_node".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "Expected {} {}, found {} instead",
                    target.kind.as_str(),
                    target.node,
                    node_kind_label(actual)
                ),
                evidence: Vec::new(),
            }),
            None => checks.push(BriefCheckItem {
                check: "added_node".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "Planned {} {} is missing from the graph",
                    target.kind.as_str(),
                    target.node
                ),
                evidence: Vec::new(),
            }),
        }
    }
}

fn check_added_edges(inv: &TargetInvariants, file_graph: &Graph, checks: &mut Vec<BriefCheckItem>) {
    for target in &inv.added_edges {
        let from_node = file_graph.nodes.iter().find(|n| n.name == target.from);
        let to_node = file_graph.nodes.iter().find(|n| n.name == target.to);
        let Some((from, to)) = from_node.zip(to_node) else {
            checks.push(BriefCheckItem {
                check: "added_edge".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "Planned edge {} -> {} is missing (from_present={}, to_present={})",
                    target.from,
                    target.to,
                    from_node.is_some(),
                    to_node.is_some()
                ),
                evidence: Vec::new(),
            });
            continue;
        };
        let from_sub = subtree(file_graph, from.id);
        let to_sub = subtree(file_graph, to.id);
        let (present_edges, _) = remaining_subtree_edges(file_graph, &from_sub, &to_sub);
        if present_edges > 0 {
            checks.push(BriefCheckItem {
                check: "added_edge".into(),
                status: BriefCheckStatus::Pass,
                message: format!(
                    "Planned edge {} -> {} present ({present_edges} edge(s))",
                    target.from, target.to
                ),
                evidence: Vec::new(),
            });
        } else {
            checks.push(BriefCheckItem {
                check: "added_edge".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "Planned edge {} -> {} is missing from the graph",
                    target.from, target.to
                ),
                evidence: Vec::new(),
            });
        }
    }
}

/// `new_name -> old_name` of the brief's moves; a merge has no unique way back.
struct Moves<'a> {
    names: BTreeMap<&'a str, &'a str>,
    /// Lengths of the new names: the only prefixes of a name worth looking up.
    lengths: BTreeSet<usize>,
}

fn moved_back(inv: &TargetInvariants) -> Moves<'_> {
    let names: BTreeMap<_, _> = inv
        .relocated_nodes
        .iter()
        .map(|r| (r.new_name.as_str(), r.old_name.as_str()))
        .collect();
    let lengths = names.keys().map(|name| name.len()).collect();
    Moves { names, lengths }
}

/// `name` as it was before the moves, matching whole path segments only.
fn original_name(moves: &Moves<'_>, name: &str) -> String {
    let mut name = name.to_string();
    // shortcut: at most 8 stacked moves of one subtree, raise if a brief needs more.
    for _ in 0..8 {
        // Longest first, and only where a path segment ends.
        let ends = moves.lengths.range(..=name.len()).rev().copied();
        let mapped = ends
            .filter(|&end| end == name.len() || name.as_bytes()[end] == b'/')
            .filter_map(|end| moves.names.get(&name[..end]).map(|old| (end, *old)))
            .next()
            .map(|(end, old)| format!("{old}{}", &name[end..]));
        match mapped {
            Some(mapped) => name = mapped,
            None => break,
        }
    }
    name
}

fn original_members(moves: &Moves<'_>, members: &BTreeSet<String>) -> Vec<String> {
    members.iter().map(|m| original_name(moves, m)).collect()
}

fn check_no_new_cycles(
    inv: &TargetInvariants,
    current_sccs: &[CurrentScc],
    checks: &mut Vec<BriefCheckItem>,
) {
    if !inv.forbid_new_cycles {
        return;
    }
    let baseline: BTreeSet<&str> = inv
        .baseline_cycle_hashes
        .iter()
        .map(String::as_str)
        .collect();
    let resolved_sets: Vec<HashSet<&str>> = inv
        .resolved_cycles
        .iter()
        .map(|c| c.members.iter().map(String::as_str).collect())
        .collect();
    let moves = moved_back(inv);
    let mut new_found = false;
    for scc in current_sccs {
        let members = original_members(&moves, &scc.members);
        let is_known = baseline.contains(cycle_hash(&members).as_str())
            || resolved_sets
                .iter()
                .any(|base| members.iter().all(|m| base.contains(m.as_str())));
        if !is_known {
            new_found = true;
            checks.push(BriefCheckItem {
                check: "no_new_cycles".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "New cycle detected: {} ({})",
                    scc.id,
                    scc.members.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
                evidence: scc.evidence.clone(),
            });
        }
    }
    if !new_found {
        checks.push(BriefCheckItem {
            check: "no_new_cycles".into(),
            status: BriefCheckStatus::Pass,
            message: "No new cycles introduced".into(),
            evidence: Vec::new(),
        });
    }
}

fn check_no_new_file_cycles(
    inv: &TargetInvariants,
    file_graph: &Graph,
    current_mod_sccs: &[CurrentScc],
    checks: &mut Vec<BriefCheckItem>,
) {
    let raw_file_sccs = find_sccs(file_graph);
    let current_file_sccs = index_current_sccs(file_graph, &raw_file_sccs);
    let mod_hashes: BTreeSet<&str> = current_mod_sccs.iter().map(|s| s.hash.as_str()).collect();
    let baseline_hashes: BTreeSet<&str> = inv
        .baseline_file_cycles
        .iter()
        .map(|c| c.cycle_hash.as_str())
        .collect();
    let baseline_sets: Vec<HashSet<&str>> = inv
        .baseline_file_cycles
        .iter()
        .map(|c| c.members.iter().map(String::as_str).collect())
        .collect();
    let moves = moved_back(inv);
    let mut new_found = false;
    for scc in &current_file_sccs {
        if mod_hashes.contains(scc.hash.as_str()) {
            continue;
        }
        let members = original_members(&moves, &scc.members);
        let is_known = baseline_hashes.contains(cycle_hash(&members).as_str())
            || baseline_sets
                .iter()
                .any(|base| members.iter().all(|m| base.contains(m.as_str())));
        if !is_known {
            new_found = true;
            checks.push(BriefCheckItem {
                check: "no_new_file_cycles".into(),
                status: BriefCheckStatus::Fail,
                message: format!(
                    "New file cycle detected: file-{} ({})",
                    scc.id,
                    scc.members.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
                evidence: scc.evidence.clone(),
            });
        }
    }
    if !new_found {
        checks.push(BriefCheckItem {
            check: "no_new_file_cycles".into(),
            status: BriefCheckStatus::Pass,
            message: "No new file cycles introduced".into(),
            evidence: Vec::new(),
        });
    }
}

fn check_no_new_layers(
    inv: &TargetInvariants,
    view: &Graph,
    layers: &[LayerConfig],
    checks: &mut Vec<BriefCheckItem>,
) -> Result<(), SveloError> {
    if !inv.forbid_new_layer_violations {
        return Ok(());
    }
    let baseline: BTreeSet<(&str, &str)> = inv
        .baseline_layer_pairs
        .iter()
        .map(|p| (p.from_layer.as_str(), p.to_layer.as_str()))
        .collect();
    let current = declared_layer_pairs(view, layers)?;
    let mut new_found = false;
    for ((from_layer, to_layer), evidence) in current {
        if !baseline.contains(&(from_layer.as_str(), to_layer.as_str())) {
            new_found = true;
            checks.push(BriefCheckItem {
                check: "no_new_layer_violations".into(),
                status: BriefCheckStatus::Fail,
                message: format!("New declared layer violation: {from_layer} -> {to_layer}"),
                evidence,
            });
        }
    }
    if !new_found {
        checks.push(BriefCheckItem {
            check: "no_new_layer_violations".into(),
            status: BriefCheckStatus::Pass,
            message: "No new declared layer violations".into(),
            evidence: Vec::new(),
        });
    }
    Ok(())
}

fn check_no_new_dep_rules(
    inv: &TargetInvariants,
    file_graph: &Graph,
    dependency_rules: &[DependencyRule],
    checks: &mut Vec<BriefCheckItem>,
) -> Result<(), SveloError> {
    if !inv.forbid_new_dependency_violations {
        return Ok(());
    }
    let baseline: BTreeSet<(&str, &str, &str)> = inv
        .baseline_dependency_violations
        .iter()
        .map(|v| (v.rule.as_str(), v.from.as_str(), v.to.as_str()))
        .collect();
    let current = dependency_rule_violations(file_graph, dependency_rules)?;
    let moves = moved_back(inv);
    let mut new_found = false;
    for (rule, from, to, evidence) in current {
        let was_from = original_name(&moves, &from);
        let was_to = original_name(&moves, &to);
        if !baseline.contains(&(rule.as_str(), was_from.as_str(), was_to.as_str())) {
            new_found = true;
            checks.push(BriefCheckItem {
                check: "no_new_dependency_violations".into(),
                status: BriefCheckStatus::Fail,
                message: format!("New dependency-rule violation ({rule}): {from} -> {to}"),
                evidence,
            });
        }
    }
    if !new_found {
        checks.push(BriefCheckItem {
            check: "no_new_dependency_violations".into(),
            status: BriefCheckStatus::Pass,
            message: "No new dependency-rule violations".into(),
            evidence: Vec::new(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_validation_tests::build;
    use crate::refactoring_brief::{BriefMeta, build_refactoring_brief};
    use crate::simulate::SimOp;
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    #[test]
    fn mapping_a_name_back_does_not_look_up_every_folder_level() {
        let module = NodeKind::Module;
        let g = build(
            &[
                ("p", module, None),
                ("p/a", module, Some("p")),
                ("r", module, None),
            ],
            &[],
        );
        let ops = [SimOp::MoveNode {
            node: "p/a".into(),
            new_parent: "r".into(),
        }];
        let cut = Cut::at_depth(&g, 1);
        let inv = build_refactoring_brief(&g, &cut, &ops, &[], &[], BriefMeta::default())
            .expect("brief")
            .target_invariants;
        let moves = moved_back(&inv);
        let names = |depth: usize| -> Vec<String> {
            (0..2000)
                .map(|i| format!("r/a/{}f{i}.ts", "d/".repeat(depth)))
                .collect()
        };
        let (shallow, deep) = (names(8), names(320));
        let map = |names: &[String]| {
            for name in names {
                std::hint::black_box(original_name(&moves, name));
            }
        };
        let (small, large) = fastest_pair(3, || map(&shallow), || map(&deep));
        assert!(small >= MIN_SMALL_SECS, "small run too short: {small}s");
        assert!(
            large / small < 8.0,
            "40x depth took {:.1}x CPU ({small}s -> {large}s)",
            large / small
        );
    }
}
