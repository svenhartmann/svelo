//! Deterministic ADR-to-code drift evaluator (F3).
//!
//! Evaluates [`ArchitectureDecision::guards`] against declared layers,
//! dependency rules, custom/pack fitness rules, openCypher rules, and active
//! [`Finding`]s using pre-built per-run lookup tables (O(V + F + G)).

use std::collections::{BTreeMap, BTreeSet};

use globset::{Glob, GlobSet, GlobSetBuilder};
use svelo_core::{
    ADR_DRIFT_SCHEMA_VERSION, AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrDriftSummary,
    AdrGuardAssessment, AdrGuardKind, AdrGuardStatus, ArchitectureDecision, Config, Finding,
    FindingKind, Graph, LayerConfig, NodeKind, resolve_pack,
};

/// Maximum number of finding IDs cloned into a single [`AdrGuardAssessment`].
///
/// Caps per-guard cloning and serialized output to O(G) even when many guards
/// reference a rule with thousands of findings; exact totals remain in `reason`.
pub(crate) const MAX_FINDING_IDS_PER_GUARD: usize = 50;

/// Evaluate all `decisions` against `config`, `graph`, and `findings`, producing
/// a deterministic [`AdrDriftReport`] in input decision order.
pub fn evaluate_adr_drift(
    decisions: &[ArchitectureDecision],
    config: &Config,
    graph: &Graph,
    findings: &[Finding],
) -> AdrDriftReport {
    let index = DriftIndex::build(config, graph, findings);
    let mut summary = AdrDriftSummary {
        total: decisions.len(),
        ..Default::default()
    };
    let mut assessed = Vec::with_capacity(decisions.len());

    for decision in decisions {
        let item = evaluate_decision(decision, &index);
        record_summary(&mut summary, item.status);
        assessed.push(item);
    }

    AdrDriftReport {
        schema_version: ADR_DRIFT_SCHEMA_VERSION,
        summary,
        decisions: assessed,
    }
}

/// Pre-indexed rule tables and finding lookups built once per evaluation run.
struct DriftIndex {
    layers: BTreeSet<String>,
    dep_rules: BTreeSet<String>,
    fitness_rules: BTreeSet<String>,
    cypher_rules: BTreeSet<String>,
    empty_layers: BTreeSet<String>,
    empty_dep_rules: BTreeSet<String>,
    layer_violations: BTreeMap<String, BTreeSet<String>>,
    dep_violations: BTreeMap<String, BTreeSet<String>>,
    fitness_violations: BTreeMap<String, BTreeSet<String>>,
    fitness_unmeasured: BTreeMap<String, BTreeSet<String>>,
}

enum UnmeasuredRef<'a> {
    Findings(&'a BTreeMap<String, BTreeSet<String>>),
    EmptyScope(&'a BTreeSet<String>, &'static str),
}

impl DriftIndex {
    fn build(config: &Config, graph: &Graph, findings: &[Finding]) -> Self {
        let layers: BTreeSet<String> = config.layers.iter().map(|l| l.name.clone()).collect();
        let dep_rules: BTreeSet<String> = config
            .dependency_rules
            .iter()
            .map(|r| r.name.clone())
            .collect();
        let fitness_rules = collect_fitness_rule_ids(config);
        let cypher_rules: BTreeSet<String> =
            config.rules.cypher.iter().map(|r| r.id.clone()).collect();

        let compiled_layers: Vec<Option<GlobSet>> = config
            .layers
            .iter()
            .map(|layer| compile_glob_set(&layer.contains))
            .collect();
        let node_layers = map_graph_node_layers(graph, &config.layers, &compiled_layers);
        let empty_layers: BTreeSet<String> = config
            .layers
            .iter()
            .zip(&compiled_layers)
            .filter(|(_, set)| {
                !set.as_ref()
                    .is_some_and(|gs| graph.nodes.iter().any(|n| gs.is_match(&n.name)))
            })
            .map(|(layer, _)| layer.name.clone())
            .collect();
        let empty_dep_rules: BTreeSet<String> = config
            .dependency_rules
            .iter()
            .filter(|rule| {
                !compile_glob_set(&rule.from).is_some_and(|gs| {
                    graph
                        .nodes
                        .iter()
                        .any(|n| n.kind == NodeKind::File && gs.is_match(&n.name))
                })
            })
            .map(|rule| rule.name.clone())
            .collect();

        let mut index = Self {
            layers,
            dep_rules,
            fitness_rules,
            cypher_rules,
            empty_layers,
            empty_dep_rules,
            layer_violations: BTreeMap::new(),
            dep_violations: BTreeMap::new(),
            fitness_violations: BTreeMap::new(),
            fitness_unmeasured: BTreeMap::new(),
        };
        for finding in findings {
            index.index_finding(finding, &config.layers, &compiled_layers, &node_layers);
        }
        index
    }

    fn index_finding(
        &mut self,
        finding: &Finding,
        layers: &[LayerConfig],
        compiled_layers: &[Option<GlobSet>],
        node_layers: &BTreeMap<String, String>,
    ) {
        match finding.kind {
            FindingKind::LayerViolation => {
                if let Some(layer_name) =
                    resolve_violated_layer(finding, layers, compiled_layers, node_layers)
                {
                    self.layer_violations
                        .entry(layer_name)
                        .or_default()
                        .insert(finding.id.clone());
                }
            }
            FindingKind::DependencyRule => {
                if let Some(rule_name) = extract_dep_rule_name(&finding.id) {
                    self.dep_violations
                        .entry(rule_name.to_string())
                        .or_default()
                        .insert(finding.id.clone());
                }
            }
            FindingKind::FitnessRule => self.index_fitness_finding(&finding.id),
            _ => {}
        }
    }

    fn index_fitness_finding(&mut self, finding_id: &str) {
        if let Some(rule_id) = extract_fitness_violation_rule_id(finding_id) {
            self.fitness_violations
                .entry(rule_id.to_string())
                .or_default()
                .insert(finding_id.to_string());
        } else if let Some(rule_id) =
            extract_fitness_unmeasured_rule_id(finding_id, &self.fitness_rules, &self.cypher_rules)
        {
            self.fitness_unmeasured
                .entry(rule_id.to_string())
                .or_default()
                .insert(finding_id.to_string());
        }
    }
}

fn evaluate_decision(decision: &ArchitectureDecision, index: &DriftIndex) -> AdrAssessment {
    if is_superseded_status(&decision.status) {
        return AdrAssessment {
            id: decision.id.clone(),
            title: decision.title.clone(),
            decision_status: decision.status.clone(),
            status: AdrDriftStatus::Superseded,
            guards: Vec::new(),
        };
    }
    if decision.guards.is_empty() {
        return AdrAssessment {
            id: decision.id.clone(),
            title: decision.title.clone(),
            decision_status: decision.status.clone(),
            status: AdrDriftStatus::PaperAdr,
            guards: Vec::new(),
        };
    }

    let guards: Vec<AdrGuardAssessment> = decision
        .guards
        .iter()
        .map(|raw| evaluate_guard(raw, index))
        .collect();
    let status = aggregate_guard_statuses(&guards);

    AdrAssessment {
        id: decision.id.clone(),
        title: decision.title.clone(),
        decision_status: decision.status.clone(),
        status,
        guards,
    }
}

fn evaluate_guard(raw: &str, index: &DriftIndex) -> AdrGuardAssessment {
    let (kind, target) = parse_guard(raw);
    match kind {
        AdrGuardKind::Invalid => AdrGuardAssessment {
            guard: raw.to_string(),
            kind,
            target: target.to_string(),
            status: AdrGuardStatus::MissingRule,
            finding_ids: Vec::new(),
            reason: Some(format!(
                "Invalid guard syntax '{raw}'; expected layer:<name>, dep:<name>, rule:<id>, or cypher:<id>"
            )),
        },
        AdrGuardKind::Layer => assess_rule_guard(
            raw,
            kind,
            target,
            &index.layers,
            &index.layer_violations,
            UnmeasuredRef::EmptyScope(&index.empty_layers, "Layer"),
        ),
        AdrGuardKind::DependencyRule => assess_rule_guard(
            raw,
            kind,
            target,
            &index.dep_rules,
            &index.dep_violations,
            UnmeasuredRef::EmptyScope(&index.empty_dep_rules, "Dependency rule source"),
        ),
        AdrGuardKind::FitnessRule => assess_rule_guard(
            raw,
            kind,
            target,
            &index.fitness_rules,
            &index.fitness_violations,
            UnmeasuredRef::Findings(&index.fitness_unmeasured),
        ),
        AdrGuardKind::CypherRule => assess_rule_guard(
            raw,
            kind,
            target,
            &index.cypher_rules,
            &index.fitness_violations,
            UnmeasuredRef::Findings(&index.fitness_unmeasured),
        ),
    }
}

fn assess_rule_guard(
    raw: &str,
    kind: AdrGuardKind,
    target: &str,
    declared: &BTreeSet<String>,
    violations: &BTreeMap<String, BTreeSet<String>>,
    unmeasured: UnmeasuredRef<'_>,
) -> AdrGuardAssessment {
    if !declared.contains(target) {
        return AdrGuardAssessment {
            guard: raw.to_string(),
            kind,
            target: target.to_string(),
            status: AdrGuardStatus::MissingRule,
            finding_ids: Vec::new(),
            reason: Some(format!("Guard target '{target}' is not configured")),
        };
    }
    if let Some(ids) = violations.get(target)
        && !ids.is_empty()
    {
        let reason = format!("{} violation finding(s) matched", ids.len());
        return capped_guard_assessment(raw, kind, target, AdrGuardStatus::Violated, ids, reason);
    }
    match unmeasured {
        UnmeasuredRef::Findings(map) => {
            if let Some(ids) = map.get(target)
                && !ids.is_empty()
            {
                let reason = "Guard rule could not be measured with available evidence".into();
                return capped_guard_assessment(
                    raw,
                    kind,
                    target,
                    AdrGuardStatus::Unmeasured,
                    ids,
                    reason,
                );
            }
        }
        UnmeasuredRef::EmptyScope(empty, label) => {
            if empty.contains(target) {
                return AdrGuardAssessment {
                    guard: raw.to_string(),
                    kind,
                    target: target.to_string(),
                    status: AdrGuardStatus::Unmeasured,
                    finding_ids: Vec::new(),
                    reason: Some(format!("{label} '{target}' matched zero graph nodes")),
                };
            }
        }
    }
    AdrGuardAssessment {
        guard: raw.to_string(),
        kind,
        target: target.to_string(),
        status: AdrGuardStatus::Enforced,
        finding_ids: Vec::new(),
        reason: None,
    }
}

fn capped_guard_assessment(
    raw: &str,
    kind: AdrGuardKind,
    target: &str,
    status: AdrGuardStatus,
    ids: &BTreeSet<String>,
    base_reason: String,
) -> AdrGuardAssessment {
    let reason = if ids.len() > MAX_FINDING_IDS_PER_GUARD {
        match status {
            AdrGuardStatus::Violated => {
                format!("{base_reason} (showing first {MAX_FINDING_IDS_PER_GUARD})")
            }
            _ => format!(
                "{base_reason} ({} finding(s), showing first {MAX_FINDING_IDS_PER_GUARD})",
                ids.len()
            ),
        }
    } else {
        base_reason
    };
    AdrGuardAssessment {
        guard: raw.to_string(),
        kind,
        target: target.to_string(),
        status,
        finding_ids: ids
            .iter()
            .take(MAX_FINDING_IDS_PER_GUARD)
            .cloned()
            .collect(),
        reason: Some(reason),
    }
}

fn parse_guard(raw: &str) -> (AdrGuardKind, &str) {
    let Some((prefix, rest)) = raw.split_once(':') else {
        return (AdrGuardKind::Invalid, "");
    };
    let target = rest.trim();
    if target.is_empty() {
        return (AdrGuardKind::Invalid, "");
    }
    let kind = match prefix {
        "layer" => AdrGuardKind::Layer,
        "dep" => AdrGuardKind::DependencyRule,
        "rule" => AdrGuardKind::FitnessRule,
        "cypher" => AdrGuardKind::CypherRule,
        _ => AdrGuardKind::Invalid,
    };
    (kind, target)
}

fn aggregate_guard_statuses(guards: &[AdrGuardAssessment]) -> AdrDriftStatus {
    let mut has_unmeasured = false;
    for guard in guards {
        match guard.status {
            AdrGuardStatus::Violated | AdrGuardStatus::MissingRule => {
                return AdrDriftStatus::Drifted;
            }
            AdrGuardStatus::Unmeasured => has_unmeasured = true,
            AdrGuardStatus::Enforced => {}
        }
    }
    if has_unmeasured {
        AdrDriftStatus::Unmeasured
    } else {
        AdrDriftStatus::Enforced
    }
}

fn is_superseded_status(status: &str) -> bool {
    let first_word: String = status
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    matches!(
        first_word.as_str(),
        "superseded" | "deprecated" | "rejected"
    )
}

fn record_summary(summary: &mut AdrDriftSummary, status: AdrDriftStatus) {
    match status {
        AdrDriftStatus::Enforced => summary.enforced += 1,
        AdrDriftStatus::Drifted => summary.drifted += 1,
        AdrDriftStatus::PaperAdr => summary.paper_adr += 1,
        AdrDriftStatus::Unmeasured => summary.unmeasured += 1,
        AdrDriftStatus::Superseded => summary.superseded += 1,
    }
}

fn collect_fitness_rule_ids(config: &Config) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = config.rules.custom.iter().map(|r| r.id.clone()).collect();
    let disabled: BTreeSet<&str> = config
        .rules
        .pack_overrides
        .disabled
        .iter()
        .map(String::as_str)
        .collect();
    for spec in &config.rules.packs {
        if let Ok(pack) = resolve_pack(spec) {
            for rule in pack.rules {
                if !disabled.contains(rule.id) {
                    ids.insert(rule.id.to_string());
                }
            }
        }
    }
    ids
}

fn compile_glob_set(patterns: &[String]) -> Option<GlobSet> {
    if patterns.is_empty() {
        return None;
    }
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        if pattern.trim().is_empty() {
            return None;
        }
        builder.add(Glob::new(pattern).ok()?);
    }
    builder.build().ok()
}

fn map_graph_node_layers(
    graph: &Graph,
    layers: &[LayerConfig],
    compiled: &[Option<GlobSet>],
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for node in &graph.nodes {
        if let Some(layer_name) = match_layer_name(&node.name, layers, compiled) {
            map.insert(node.name.clone(), layer_name.to_string());
        }
    }
    map
}

fn match_layer_name<'a>(
    node_name: &str,
    layers: &'a [LayerConfig],
    compiled: &[Option<GlobSet>],
) -> Option<&'a str> {
    layers
        .iter()
        .zip(compiled)
        .find(|(_, set)| set.as_ref().is_some_and(|gs| gs.is_match(node_name)))
        .map(|(layer, _)| layer.name.as_str())
}

fn resolve_violated_layer(
    finding: &Finding,
    layers: &[LayerConfig],
    compiled: &[Option<GlobSet>],
    node_layers: &BTreeMap<String, String>,
) -> Option<String> {
    let source_node = finding.nodes.first()?;
    if let Some(layer_name) = node_layers.get(source_node) {
        return Some(layer_name.clone());
    }
    match_layer_name(source_node, layers, compiled).map(str::to_string)
}

fn extract_dep_rule_name(finding_id: &str) -> Option<&str> {
    let rest = finding_id.strip_prefix("dependency-rule:")?;
    let (rule_name, digest) = rest.rsplit_once(':')?;
    (!rule_name.is_empty() && !digest.is_empty()).then_some(rule_name)
}

fn extract_fitness_violation_rule_id(finding_id: &str) -> Option<&str> {
    let rest = finding_id.strip_prefix("fitness:")?;
    let (rule_id, digest) = rest.rsplit_once(':')?;
    (!rule_id.is_empty() && !digest.is_empty()).then_some(rule_id)
}

fn extract_fitness_unmeasured_rule_id<'a>(
    finding_id: &'a str,
    fitness_rules: &BTreeSet<String>,
    cypher_rules: &BTreeSet<String>,
) -> Option<&'a str> {
    if let Some(rule_id) = finding_id.strip_prefix("fitness-empty-scope:") {
        return (!rule_id.is_empty()).then_some(rule_id);
    }
    let rest = finding_id.strip_prefix("fitness-unmeasured:")?;
    if rest.is_empty() {
        return None;
    }
    if fitness_rules.contains(rest) || cypher_rules.contains(rest) {
        return Some(rest);
    }
    let rule_id = rest.split_once(':').map_or(rest, |(id, _)| id);
    (!rule_id.is_empty()).then_some(rule_id)
}
