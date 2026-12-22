//! Pure, deterministic pre-implementation plan validation (`validate_plan`).
//!
//! Evaluates a planned [`SimOp`] sequence on a cloned graph against declared
//! `[[layers]]`, module- and file-level cycle policies (`rules.deny_cycles`),
//! `[[dependency_rules]]`, and `[review]` KPI gates (`max_sdp_violations`,
//! `max_tangledness`, `max_propagation_cost`).
//!
//! # Pass / Fail semantics
//!
//! [`PlanValidation::status`] is [`PlanStatus::Fail`] whenever:
//! 1. At least one newly introduced finding has [`Severity::Error`] — i.e. a
//!    new declared layer violation, a new cycle in the active `deny_cycles`
//!    scope (`Module` -> module view; `File` -> module view + full file graph;
//!    `Off` -> cycles reported as `Warning` only), or a new `Error`-severity
//!    `[[dependency_rules]]` violation. Pre-existing unchanged findings do not
//!    fail the plan.
//! 2. Any configured `[review]` KPI gate is breached strictly (`>`) after
//!    simulation (`sdp_violations_after > max_sdp_violations`,
//!    `tangledness_after > max_tangledness`, or
//!    `max_propagation_cost_after > max_propagation_cost`), matching
//!    `check_gate::review_gate_findings`. Unconfigured (`None`) thresholds and
//!    exact boundary equality (`==`) never fail the plan.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use svelo_core::{
    Cut, DenyCycles, DependencyRule, Finding, Graph, LayerConfig, NodeId, ReviewConfig, Severity,
    SveloError, aggregate,
};

use crate::lakos::lakos_metrics_with_sccs;
use crate::layers::{collect_violations_with_sets, compile_layers};
use crate::pc::propagation_cost_with_sccs;
use crate::rules::check_dependency_rules;
use crate::scc::{Scc, find_sccs};
use crate::sdp::sdp_violations;
use crate::simulate::{SimOp, apply_ops, translate_cut};
use crate::tangles::tangledness_with_sccs;

/// Overall verdict of a pre-implementation plan validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pass,
    Fail,
}

/// Category of a finding introduced or resolved by planned operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanFindingKind {
    LayerViolation,
    ModuleCycle,
    FileCycle,
    DependencyRule,
}

/// One deterministic structural finding introduced or resolved by a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanFinding {
    pub kind: PlanFindingKind,
    pub id: String,
    pub severity: Severity,
    pub nodes: Vec<String>,
    pub message: String,
}

/// Before/after comparison of `[review]` KPI gates against configured limits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewGateComparison {
    pub sdp_violations_before: u32,
    pub sdp_violations_after: u32,
    pub max_sdp_violations: Option<u32>,
    pub tangledness_before: f64,
    pub tangledness_after: f64,
    pub max_tangledness: Option<f64>,
    pub max_propagation_cost_before: f64,
    pub max_propagation_cost_after: f64,
    pub max_propagation_cost_limit: Option<f64>,
    pub breached_gates: Vec<String>,
}

/// Rule policy evaluated by [`validate_plan`]: cycle scope and declared
/// `[[dependency_rules]]`.
#[derive(Debug, Clone, Default)]
pub struct PlanRules<'a> {
    pub deny_cycles: DenyCycles,
    pub dependency_rules: &'a [DependencyRule],
}

/// Complete deterministic result of [`validate_plan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanValidation {
    pub status: PlanStatus,
    pub introduced_findings: Vec<PlanFinding>,
    pub resolved_findings: Vec<PlanFinding>,
    pub acd_before: f64,
    pub acd_after: f64,
    pub scc_count_before: u32,
    pub scc_count_after: u32,
    pub review_gates: ReviewGateComparison,
}

/// Cycles keyed by the sorted source ids of their members.
type CycleMap = BTreeMap<Vec<NodeId>, PlanFinding>;
type DepKey = (String, Option<NodeId>, Option<NodeId>);
/// Absorbed node id -> the id it was merged into.
type Merged = HashMap<NodeId, NodeId>;

struct PlanViews<'a> {
    before_graph: &'a Graph,
    after_graph: &'a Graph,
    before_view: &'a Graph,
    after_view: &'a Graph,
    before_sccs: &'a [Scc],
    after_sccs: &'a [Scc],
    merged: &'a Merged,
}

/// Validate planned [`SimOp`]s on a clone of `file_graph` against `layers`,
/// `rules` (cycle scope + `[[dependency_rules]]`), and `[review]` KPI gates.
///
/// Returns `Err(SveloError::Analysis(_))` when `ops` is empty or any op
/// fails [`apply_ops`], and `Err(SveloError::Config(_))` on invalid globs.
pub fn validate_plan(
    file_graph: &Graph,
    cut: &Cut,
    ops: &[SimOp],
    layers: &[LayerConfig],
    rules: &PlanRules<'_>,
    review: &ReviewConfig,
) -> Result<PlanValidation, SveloError> {
    if ops.is_empty() {
        return Err(SveloError::Analysis(
            "validate_plan requires at least one operation".into(),
        ));
    }
    let compiled_layers = compile_layers(layers)?;
    let after_graph = apply_ops(file_graph, ops)?;
    let before_view = aggregate(file_graph, cut);
    let after_cut = translate_cut(file_graph, &after_graph, cut, ops);
    let after_view = aggregate(&after_graph, &after_cut);

    let before_sccs = find_sccs(&before_view);
    let after_sccs = find_sccs(&after_view);
    let merged = merged_ids(file_graph, &after_graph, ops);
    let views = PlanViews {
        before_graph: file_graph,
        after_graph: &after_graph,
        before_view: &before_view,
        after_view: &after_view,
        before_sccs: &before_sccs,
        after_sccs: &after_sccs,
        merged: &merged,
    };

    let (introduced_findings, resolved_findings) =
        collect_finding_diffs(&views, layers, &compiled_layers, rules)?;
    let review_gates = evaluate_review_gates(&views, review);
    let (_, acd_before, _) = lakos_metrics_with_sccs(&before_view, &before_sccs);
    let (_, acd_after, _) = lakos_metrics_with_sccs(&after_view, &after_sccs);

    let has_blocking_finding = introduced_findings
        .iter()
        .any(|f| f.severity == Severity::Error);
    let status = if has_blocking_finding || !review_gates.breached_gates.is_empty() {
        PlanStatus::Fail
    } else {
        PlanStatus::Pass
    };

    Ok(PlanValidation {
        status,
        introduced_findings,
        resolved_findings,
        acd_before,
        acd_after,
        scc_count_before: before_sccs.len() as u32,
        scc_count_after: after_sccs.len() as u32,
        review_gates,
    })
}

/// Where each node removed by a merge ended up, following later moves and
/// merges. Only the "is it new?" side uses this; "resolved" does not.
fn merged_ids(before: &Graph, after: &Graph, ops: &[SimOp]) -> Merged {
    let ids = source_ids(after);
    let kept: HashSet<NodeId> = after.nodes.iter().map(|n| n.id).collect();
    let mut out = Merged::new();
    for node in before.nodes.iter().filter(|n| !kept.contains(&n.id)) {
        let mut name = node.name.clone();
        for op in ops {
            let (old, new) = match op {
                SimOp::MoveNode { node, new_parent } => {
                    let base = node.rsplit('/').next().unwrap_or(node);
                    (node, format!("{new_parent}/{base}"))
                }
                SimOp::Merge { survivor, absorbed } => (absorbed, survivor.clone()),
                SimOp::CutEdge { .. } | SimOp::AddNode { .. } | SimOp::AddEdge { .. } => continue,
            };
            match name.strip_prefix(old.as_str()) {
                Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                    name = format!("{new}{rest}");
                }
                _ => {}
            }
        }
        if let Some(&id) = ids.get(name.as_str()) {
            out.insert(node.id, id);
        }
    }
    out
}

fn survivor(merged: &Merged, id: NodeId) -> NodeId {
    merged.get(&id).copied().unwrap_or(id)
}

fn collect_finding_diffs(
    views: &PlanViews<'_>,
    layers: &[LayerConfig],
    compiled_layers: &[globset::GlobSet],
    rules: &PlanRules<'_>,
) -> Result<(Vec<PlanFinding>, Vec<PlanFinding>), SveloError> {
    let mut introduced = Vec::new();
    let mut resolved = Vec::new();

    diff_layer_findings(
        views,
        layers,
        compiled_layers,
        &mut introduced,
        &mut resolved,
    );

    let cycle_severity = match rules.deny_cycles {
        DenyCycles::Module | DenyCycles::File => Severity::Error,
        DenyCycles::Off => Severity::Warning,
    };
    let before_mod = collect_cycle_findings(
        views.before_view,
        views.before_graph,
        views.before_sccs,
        PlanFindingKind::ModuleCycle,
        "",
        cycle_severity,
    );
    let after_mod = collect_cycle_findings(
        views.after_view,
        views.after_graph,
        views.after_sccs,
        PlanFindingKind::ModuleCycle,
        "",
        cycle_severity,
    );
    let before_mod_sets = cycle_member_sets(&before_mod, views.merged);
    if rules.deny_cycles == DenyCycles::File {
        diff_file_cycles(
            views,
            &before_mod,
            &after_mod,
            &mut introduced,
            &mut resolved,
        );
    }
    diff_cycle_maps(
        &before_mod,
        &after_mod,
        &before_mod_sets,
        &mut introduced,
        &mut resolved,
    );

    let before_dep = collect_dep_rule_findings(views.before_graph, rules.dependency_rules)?;
    let after_dep = collect_dep_rule_findings(views.after_graph, rules.dependency_rules)?;
    diff_dep_maps(
        before_dep,
        after_dep,
        views.merged,
        &mut introduced,
        &mut resolved,
    );

    sort_findings(&mut introduced);
    sort_findings(&mut resolved);
    Ok((introduced, resolved))
}

fn diff_file_cycles(
    views: &PlanViews<'_>,
    before_mod: &CycleMap,
    after_mod: &CycleMap,
    introduced: &mut Vec<PlanFinding>,
    resolved: &mut Vec<PlanFinding>,
) {
    let before_file_sccs = find_sccs(views.before_graph);
    let after_file_sccs = find_sccs(views.after_graph);
    let mut before_file = collect_cycle_findings(
        views.before_graph,
        views.before_graph,
        &before_file_sccs,
        PlanFindingKind::FileCycle,
        "file-",
        Severity::Error,
    );
    let before_file_sets = cycle_member_sets(&before_file, views.merged);
    let mut after_file = collect_cycle_findings(
        views.after_graph,
        views.after_graph,
        &after_file_sccs,
        PlanFindingKind::FileCycle,
        "file-",
        Severity::Error,
    );
    before_file.retain(|ids, _| !before_mod.contains_key(ids));
    after_file.retain(|ids, _| !after_mod.contains_key(ids));
    diff_cycle_maps(
        &before_file,
        &after_file,
        &before_file_sets,
        introduced,
        resolved,
    );
}

/// Name -> source node id: ids survive moves, names do not. Lookups of view,
/// cycle and rule-finding names cannot miss: all are copies of this graph's
/// node names (`svelo_core::aggregate` clones them into the view).
fn source_ids(source: &Graph) -> HashMap<&str, NodeId> {
    source
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.id))
        .collect()
}

/// One finding per layer pair: introduced lists only the edges (by source id)
/// the pair did not have before; resolved means the pair is gone entirely.
fn diff_layer_findings(
    views: &PlanViews<'_>,
    layers: &[LayerConfig],
    compiled: &[globset::GlobSet],
    introduced: &mut Vec<PlanFinding>,
    resolved: &mut Vec<PlanFinding>,
) {
    let before = collect_violations_with_sets(views.before_view, layers, compiled);
    let after = collect_violations_with_sets(views.after_view, layers, compiled);
    let before_ids = source_ids(views.before_graph);
    let after_ids = source_ids(views.after_graph);
    for (index, (&key, violation)) in after.iter().enumerate() {
        let known: HashSet<_> = before
            .get(&key)
            .into_iter()
            .flat_map(|v| &v.pairs)
            .map(|(a, b)| {
                let now = |name: &str| before_ids.get(name).map(|&id| survivor(views.merged, id));
                (now(a), now(b))
            })
            .collect();
        let new: Vec<&(String, String)> = violation
            .pairs
            .iter()
            .filter(|(a, b)| {
                !known.contains(&(
                    after_ids.get(a.as_str()).copied(),
                    after_ids.get(b.as_str()).copied(),
                ))
            })
            .collect();
        if !new.is_empty() {
            let mut finding = layer_finding(layers, key, index, violation.severity, &new);
            let plural = if new.len() == 1 { "" } else { "s" };
            finding.message = format!("{} ({} new edge{plural})", finding.message, new.len());
            introduced.push(finding);
        }
    }
    for (index, (&key, violation)) in before.iter().enumerate() {
        if !after.contains_key(&key) {
            let pairs: Vec<_> = violation.pairs.iter().collect();
            resolved.push(layer_finding(
                layers,
                key,
                index,
                violation.severity,
                &pairs,
            ));
        }
    }
}

fn layer_finding(
    layers: &[LayerConfig],
    (from, to): (usize, usize),
    index: usize,
    severity: Severity,
    pairs: &[&(String, String)],
) -> PlanFinding {
    PlanFinding {
        kind: PlanFindingKind::LayerViolation,
        id: format!("layer-{}", index + 1),
        severity,
        nodes: pairs
            .iter()
            .take(10)
            .flat_map(|(a, b)| [a.clone(), b.clone()])
            .collect(),
        message: format!(
            "Layer \"{}\" cannot depend on \"{}\"",
            layers[from].name, layers[to].name
        ),
    }
}

fn collect_cycle_findings(
    graph: &Graph,
    source: &Graph,
    sccs: &[Scc],
    kind: PlanFindingKind,
    id_prefix: &str,
    severity: Severity,
) -> CycleMap {
    let label = match kind {
        PlanFindingKind::FileCycle => "File cycle",
        _ => "Module cycle",
    };
    let ids = source_ids(source);
    let mut out = BTreeMap::new();
    for scc in sccs {
        let members: Vec<String> = scc
            .node_ids
            .iter()
            .filter_map(|id| graph.node_name(*id).map(str::to_string))
            .collect();
        let mut key: Vec<NodeId> = members
            .iter()
            .filter_map(|name| ids.get(name.as_str()).copied())
            .collect();
        key.sort_unstable();
        let id = format!("{id_prefix}{}", scc.id);
        let message = format!("{label} {id}: {}", members.join(", "));
        out.insert(
            key,
            PlanFinding {
                kind,
                id,
                severity,
                nodes: members,
                message,
            },
        );
    }
    out
}

fn collect_dep_rule_findings(
    graph: &Graph,
    rules: &[DependencyRule],
) -> Result<BTreeMap<DepKey, PlanFinding>, SveloError> {
    let ids = source_ids(graph);
    let mut out = BTreeMap::new();
    for finding in check_dependency_rules(graph, rules)? {
        let rule = finding
            .id
            .strip_prefix("dependency-rule:")
            .and_then(|rest| rest.rsplit_once(':'))
            .map_or(finding.id.as_str(), |(name, _)| name)
            .to_string();
        let (from, to) = direction(&finding);
        let key = (rule, ids.get(from).copied(), ids.get(to).copied());
        let mut nodes = vec![from.to_string(), to.to_string()];
        nodes.dedup();
        let message = finding
            .message
            .unwrap_or_else(|| format!("Dependency rule violation {}", finding.id));
        out.insert(
            key,
            PlanFinding {
                kind: PlanFindingKind::DependencyRule,
                id: finding.id,
                severity: finding.severity,
                nodes,
                message,
            },
        );
    }
    Ok(out)
}

/// `(from, to)` of a rule finding. Its `nodes` are sorted, so the direction
/// comes from the `from → to` suffix `check_dependency_rules` puts in the message.
fn direction(finding: &Finding) -> (&str, &str) {
    let first = finding.nodes.first().map_or("", String::as_str);
    let last = finding.nodes.last().map_or("", String::as_str);
    let message = finding.message.as_deref().unwrap_or("");
    if message.ends_with(&format!("forbids {last} → {first}."))
        || message.ends_with(&format!("({last} → {first})"))
    {
        (last, first)
    } else {
        (first, last)
    }
}

fn diff_dep_maps(
    before: BTreeMap<DepKey, PlanFinding>,
    after: BTreeMap<DepKey, PlanFinding>,
    merged: &Merged,
    introduced: &mut Vec<PlanFinding>,
    resolved: &mut Vec<PlanFinding>,
) {
    let now = |id: Option<NodeId>| id.map(|id| survivor(merged, id));
    let known: HashSet<DepKey> = before
        .keys()
        .map(|(rule, from, to)| (rule.clone(), now(*from), now(*to)))
        .collect();
    for (key, finding) in &after {
        if !known.contains(key) {
            introduced.push(finding.clone());
        }
    }
    for (key, finding) in &before {
        if !after.contains_key(key) {
            resolved.push(finding.clone());
        }
    }
}

fn cycle_member_sets(cycles: &CycleMap, merged: &Merged) -> Vec<HashSet<NodeId>> {
    cycles
        .keys()
        .map(|ids| ids.iter().map(|&id| survivor(merged, id)).collect())
        .collect()
}

fn diff_cycle_maps(
    before: &CycleMap,
    after: &CycleMap,
    before_sets: &[HashSet<NodeId>],
    introduced: &mut Vec<PlanFinding>,
    resolved: &mut Vec<PlanFinding>,
) {
    for (ids, finding) in after {
        if before.contains_key(ids) {
            continue;
        }
        let is_subset = before_sets
            .iter()
            .any(|base| ids.iter().all(|id| base.contains(id)));
        if !is_subset {
            introduced.push(finding.clone());
        }
    }
    for (ids, finding) in before {
        if !after.contains_key(ids) {
            resolved.push(finding.clone());
        }
    }
}

fn sort_findings(findings: &mut [PlanFinding]) {
    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.nodes.cmp(&b.nodes))
    });
}

fn evaluate_review_gates(views: &PlanViews<'_>, review: &ReviewConfig) -> ReviewGateComparison {
    let sdp_violations_before = sdp_violations(views.before_view).len() as u32;
    let sdp_violations_after = sdp_violations(views.after_view).len() as u32;
    let tangledness_before = tangledness_with_sccs(views.before_view, views.before_sccs).quote;
    let tangledness_after = tangledness_with_sccs(views.after_view, views.after_sccs).quote;
    let max_propagation_cost_before = max_propagation_cost(views.before_view, views.before_sccs);
    let max_propagation_cost_after = max_propagation_cost(views.after_view, views.after_sccs);

    let mut breached_gates = Vec::new();
    if review
        .max_sdp_violations
        .is_some_and(|max| sdp_violations_after > max)
    {
        breached_gates.push("max_sdp_violations".to_string());
    }
    if review
        .max_tangledness
        .is_some_and(|max| tangledness_after > max)
    {
        breached_gates.push("max_tangledness".to_string());
    }
    if review
        .max_propagation_cost
        .is_some_and(|max| max_propagation_cost_after > max)
    {
        breached_gates.push("max_propagation_cost".to_string());
    }
    breached_gates.sort();

    ReviewGateComparison {
        sdp_violations_before,
        sdp_violations_after,
        max_sdp_violations: review.max_sdp_violations,
        tangledness_before,
        tangledness_after,
        max_tangledness: review.max_tangledness,
        max_propagation_cost_before,
        max_propagation_cost_after,
        max_propagation_cost_limit: review.max_propagation_cost,
        breached_gates,
    }
}

fn max_propagation_cost(view: &Graph, sccs: &[Scc]) -> f64 {
    propagation_cost_with_sccs(view, sccs)
        .into_iter()
        .map(|entry| entry.pc)
        .fold(0.0_f64, f64::max)
}
