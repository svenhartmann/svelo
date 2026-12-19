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

use archguard_core::{
    ArchguardError, Cut, DenyCycles, DependencyRule, Graph, LayerConfig, NodeId, ReviewConfig,
    Severity, aggregate,
};
use serde::{Deserialize, Serialize};

use crate::baseline::cycle_hash;
use crate::lakos::lakos_metrics_with_sccs;
use crate::layers::{assign_layers, check_layers_with_sets, compile_layers};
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

struct PlanViews<'a> {
    before_graph: &'a Graph,
    after_graph: &'a Graph,
    before_view: &'a Graph,
    after_view: &'a Graph,
    before_sccs: &'a [Scc],
    after_sccs: &'a [Scc],
}

/// Validate planned [`SimOp`]s on a clone of `file_graph` against `layers`,
/// `rules` (cycle scope + `[[dependency_rules]]`), and `[review]` KPI gates.
///
/// Returns `Err(ArchguardError::Analysis(_))` when `ops` is empty or any op
/// fails [`apply_ops`], and `Err(ArchguardError::Config(_))` on invalid globs.
pub fn validate_plan(
    file_graph: &Graph,
    cut: &Cut,
    ops: &[SimOp],
    layers: &[LayerConfig],
    rules: &PlanRules<'_>,
    review: &ReviewConfig,
) -> Result<PlanValidation, ArchguardError> {
    if ops.is_empty() {
        return Err(ArchguardError::Analysis(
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
    let views = PlanViews {
        before_graph: file_graph,
        after_graph: &after_graph,
        before_view: &before_view,
        after_view: &after_view,
        before_sccs: &before_sccs,
        after_sccs: &after_sccs,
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

fn collect_finding_diffs(
    views: &PlanViews<'_>,
    layers: &[LayerConfig],
    compiled_layers: &[globset::GlobSet],
    rules: &PlanRules<'_>,
) -> Result<(Vec<PlanFinding>, Vec<PlanFinding>), ArchguardError> {
    let mut introduced = Vec::new();
    let mut resolved = Vec::new();

    let before_layers = collect_layer_findings(views.before_view, layers, compiled_layers);
    let after_layers = collect_layer_findings(views.after_view, layers, compiled_layers);
    diff_finding_maps(before_layers, after_layers, &mut introduced, &mut resolved);

    let cycle_severity = match rules.deny_cycles {
        DenyCycles::Module | DenyCycles::File => Severity::Error,
        DenyCycles::Off => Severity::Warning,
    };
    let before_mod = collect_cycle_findings(
        views.before_view,
        views.before_sccs,
        PlanFindingKind::ModuleCycle,
        "",
        cycle_severity,
    );
    let after_mod = collect_cycle_findings(
        views.after_view,
        views.after_sccs,
        PlanFindingKind::ModuleCycle,
        "",
        cycle_severity,
    );
    let before_mod_sets = cycle_member_sets(&before_mod);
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
    diff_finding_maps(before_dep, after_dep, &mut introduced, &mut resolved);

    sort_findings(&mut introduced);
    sort_findings(&mut resolved);
    Ok((introduced, resolved))
}

fn diff_file_cycles(
    views: &PlanViews<'_>,
    before_mod: &BTreeMap<String, PlanFinding>,
    after_mod: &BTreeMap<String, PlanFinding>,
    introduced: &mut Vec<PlanFinding>,
    resolved: &mut Vec<PlanFinding>,
) {
    let before_file_sccs = find_sccs(views.before_graph);
    let after_file_sccs = find_sccs(views.after_graph);
    let mut before_file = collect_cycle_findings(
        views.before_graph,
        &before_file_sccs,
        PlanFindingKind::FileCycle,
        "file-",
        Severity::Error,
    );
    let before_file_sets = cycle_member_sets(&before_file);
    let mut after_file = collect_cycle_findings(
        views.after_graph,
        &after_file_sccs,
        PlanFindingKind::FileCycle,
        "file-",
        Severity::Error,
    );
    before_file.retain(|hash, _| !before_mod.contains_key(hash));
    after_file.retain(|hash, _| !after_mod.contains_key(hash));
    diff_cycle_maps(
        &before_file,
        &after_file,
        &before_file_sets,
        introduced,
        resolved,
    );
}

fn collect_layer_findings(
    view: &Graph,
    layers: &[LayerConfig],
    compiled: &[globset::GlobSet],
) -> BTreeMap<(usize, usize), PlanFinding> {
    let assignment = assign_layers(view, compiled);
    let view_ids: HashMap<&str, NodeId> =
        view.nodes.iter().map(|n| (n.name.as_str(), n.id)).collect();
    let mut out = BTreeMap::new();
    for finding in check_layers_with_sets(view, layers, compiled) {
        let (Some(src), Some(tgt)) = (finding.nodes.first(), finding.nodes.get(1)) else {
            continue;
        };
        let (Some(&src_id), Some(&tgt_id)) =
            (view_ids.get(src.as_str()), view_ids.get(tgt.as_str()))
        else {
            continue;
        };
        let (Some(&from), Some(&to)) = (assignment.get(&src_id), assignment.get(&tgt_id)) else {
            continue;
        };
        let message = format!(
            "Layer \"{}\" cannot depend on \"{}\"",
            layers[from].name, layers[to].name
        );
        out.insert(
            (from, to),
            PlanFinding {
                kind: PlanFindingKind::LayerViolation,
                id: finding.id,
                severity: finding.severity,
                nodes: finding.nodes,
                message,
            },
        );
    }
    out
}

fn collect_cycle_findings(
    graph: &Graph,
    sccs: &[Scc],
    kind: PlanFindingKind,
    id_prefix: &str,
    severity: Severity,
) -> BTreeMap<String, PlanFinding> {
    let label = match kind {
        PlanFindingKind::FileCycle => "File cycle",
        _ => "Module cycle",
    };
    let mut out = BTreeMap::new();
    for scc in sccs {
        let members: Vec<String> = scc
            .node_ids
            .iter()
            .filter_map(|id| graph.node_name(*id).map(str::to_string))
            .collect();
        let hash = cycle_hash(&members);
        let id = format!("{id_prefix}{}", scc.id);
        let message = format!("{label} {id}: {}", members.join(", "));
        out.insert(
            hash,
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
) -> Result<BTreeMap<String, PlanFinding>, ArchguardError> {
    let mut out = BTreeMap::new();
    for finding in check_dependency_rules(graph, rules)? {
        let message = finding
            .message
            .unwrap_or_else(|| format!("Dependency rule violation {}", finding.id));
        out.insert(
            finding.id.clone(),
            PlanFinding {
                kind: PlanFindingKind::DependencyRule,
                id: finding.id,
                severity: finding.severity,
                nodes: finding.nodes,
                message,
            },
        );
    }
    Ok(out)
}

fn diff_finding_maps<K: Ord>(
    before: BTreeMap<K, PlanFinding>,
    after: BTreeMap<K, PlanFinding>,
    introduced: &mut Vec<PlanFinding>,
    resolved: &mut Vec<PlanFinding>,
) {
    for (key, finding) in &after {
        if !before.contains_key(key) {
            introduced.push(finding.clone());
        }
    }
    for (key, finding) in &before {
        if !after.contains_key(key) {
            resolved.push(finding.clone());
        }
    }
}

fn cycle_member_sets(cycles: &BTreeMap<String, PlanFinding>) -> Vec<HashSet<String>> {
    cycles
        .values()
        .map(|finding| finding.nodes.iter().cloned().collect())
        .collect()
}

fn diff_cycle_maps(
    before: &BTreeMap<String, PlanFinding>,
    after: &BTreeMap<String, PlanFinding>,
    before_sets: &[HashSet<String>],
    introduced: &mut Vec<PlanFinding>,
    resolved: &mut Vec<PlanFinding>,
) {
    for (hash, finding) in after {
        if before.contains_key(hash) {
            continue;
        }
        let is_subset = before_sets
            .iter()
            .any(|base| finding.nodes.iter().all(|n| base.contains(n.as_str())));
        if !is_subset {
            introduced.push(finding.clone());
        }
    }
    for (hash, finding) in before {
        if !after.contains_key(hash) {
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
