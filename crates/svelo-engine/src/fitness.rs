//! Top-level orchestrator for declarative polyglot fitness rules and built-in
//! rule packs (ADR 0032).
//!
//! Returns `Vec::new()` immediately without invoking any extra scanners when
//! neither `[rules] packs` nor `[[rules.custom]]` is configured.

use std::collections::BTreeMap;
use std::path::Path;

use svelo_analysis::{
    NodeAttributes, check_fitness_dependency_rules, check_fitness_encapsulation_rules,
};
use svelo_core::{
    Config, CustomRule, Finding, FitnessRuleKind, Graph, NodeKind, Report, ReviewSources,
    ServiceTopology, SourceEvidence, SveloError,
};

use crate::fitness_metrics::{MetricEvalContext, evaluate_metric_rules};
use crate::fitness_ownership::{OwnershipEvalContext, evaluate_ownership_rules_with};
use crate::fitness_services::{ServiceEvalContext, evaluate_service_rules_with};
use crate::ownership::{OwnershipReport, OwnershipStatus, analyze_ownership};

/// Whether a fitness finding id is a non-suppressible coverage diagnostic
/// (`fitness-unmeasured:*` or `fitness-empty-scope:*`).
pub fn is_non_suppressible_fitness(id: &str) -> bool {
    id.starts_with("fitness-unmeasured:") || id.starts_with("fitness-empty-scope:")
}

struct LazyDomainInputs {
    source_paths: BTreeMap<String, String>,
    topology: Option<ServiceTopology>,
    ownership: Option<OwnershipReport>,
    attrs: NodeAttributes,
}

fn load_lazy_inputs(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
    rules: &[CustomRule],
) -> Result<LazyDomainInputs, SveloError> {
    let (needs_services, needs_ownership, needs_paths) = detect_needed_domains(rules);
    let source_paths = if needs_paths {
        crate::reference_paths::source_reference_paths(root, config)?
    } else {
        BTreeMap::new()
    };
    let topology = if needs_services {
        Some(svelo_services::analyze_services_with_config(
            root,
            &config.services,
            Some(file_graph),
        )?)
    } else {
        None
    };
    let service_map = topology
        .as_ref()
        .map(|topo| map_files_to_services(file_graph, &source_paths, topo));
    let ownership = if needs_ownership {
        let sources = build_review_sources(file_graph, &source_paths);
        Some(analyze_ownership(root, file_graph, &sources, &[])?)
    } else {
        None
    };
    let owners_map = ownership
        .as_ref()
        .filter(|rep| rep.status == OwnershipStatus::Available)
        .map(ownership_map_from_report);
    let attrs = NodeAttributes::build(
        file_graph,
        &config.layers,
        owners_map.as_ref(),
        service_map.as_ref(),
    )?;
    Ok(LazyDomainInputs {
        source_paths,
        topology,
        ownership,
        attrs,
    })
}

/// Evaluate all enabled built-in packs, `[[rules.custom]]`, and `[[rules.cypher]]`
/// rules over the original file `file_graph`. Strictly lazy across services,
/// ownership, semantic compiler analysis, and the graph store.
#[tracing::instrument(skip_all)]
pub fn evaluate_fitness_rules(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
    report: &Report,
) -> Result<Vec<Finding>, SveloError> {
    if !config.rules.has_fitness_rules() {
        return Ok(Vec::new());
    }
    let rules = crate::fitness_packs::effective_rules(&config.rules)?;
    if rules.is_empty() && config.rules.cypher.is_empty() {
        return Ok(Vec::new());
    }

    let mut findings = Vec::new();
    if !rules.is_empty() {
        evaluate_custom_rules(root, config, file_graph, report, &rules, &mut findings)?;
    }
    if !config.rules.cypher.is_empty() {
        findings.extend(crate::fitness_cypher::evaluate_cypher_rules(
            root, config, file_graph, report,
        )?);
    }

    findings.sort_by(|left, right| {
        left.severity
            .cmp(&right.severity)
            .then_with(|| left.id.cmp(&right.id))
    });
    findings.dedup_by(|a, b| a.id == b.id);
    Ok(findings)
}

fn evaluate_custom_rules(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
    report: &Report,
    rules: &[CustomRule],
    findings: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    let inputs = load_lazy_inputs(root, config, file_graph, rules)?;
    findings.extend(check_fitness_dependency_rules(
        file_graph,
        &inputs.attrs,
        rules,
    )?);
    findings.extend(check_fitness_encapsulation_rules(
        file_graph,
        &inputs.attrs,
        rules,
    )?);
    let metric_ctx = MetricEvalContext {
        root,
        graph: file_graph,
        attrs: &inputs.attrs,
        module_metrics: &report.metrics,
        source_paths: &inputs.source_paths,
        modules_depth: config.modules.depth,
    };
    findings.extend(evaluate_metric_rules(&metric_ctx, config, rules)?);

    if let Some(topo) = inputs.topology {
        let svc_ctx = ServiceEvalContext {
            root,
            attrs: &inputs.attrs,
            source_paths: &inputs.source_paths,
        };
        findings.extend(evaluate_service_rules_with(&svc_ctx, rules, || Ok(topo))?);
    }
    if let Some(own) = inputs.ownership {
        let own_ctx = OwnershipEvalContext {
            root,
            graph: file_graph,
            attrs: &inputs.attrs,
            source_paths: &inputs.source_paths,
        };
        findings.extend(evaluate_ownership_rules_with(&own_ctx, rules, || Ok(own))?);
    }
    Ok(())
}

fn detect_needed_domains(rules: &[CustomRule]) -> (bool, bool, bool) {
    let mut needs_services = false;
    let mut needs_ownership = false;
    let mut needs_paths = false;
    for rule in rules {
        match rule.kind {
            Some(
                FitnessRuleKind::ForbidSharedTable
                | FitnessRuleKind::ForbidDirectTableAccess
                | FitnessRuleKind::ForbidSyncCallFromEventHandler
                | FitnessRuleKind::ForbidServiceSelfCall,
            ) => {
                needs_services = true;
                needs_paths = true;
            }
            Some(FitnessRuleKind::RequireOwner) => {
                needs_ownership = true;
                needs_paths = true;
            }
            Some(FitnessRuleKind::Metric) => {
                needs_paths = true;
            }
            _ => {}
        }
        for sel in rule_selector_strings(rule) {
            if sel.contains("service:") {
                needs_services = true;
                needs_paths = true;
            }
            if sel.contains("owner:") {
                needs_ownership = true;
                needs_paths = true;
            }
        }
    }
    (needs_services, needs_ownership, needs_paths)
}

fn rule_selector_strings(rule: &CustomRule) -> impl Iterator<Item = &str> {
    [
        rule.from.as_ref(),
        rule.to.as_ref(),
        rule.scope.as_ref(),
        rule.unless.as_ref(),
    ]
    .into_iter()
    .flatten()
    .flat_map(|list| list.iter().map(String::as_str))
}

/// Map each file node in `file_graph` to its deepest matching service directory
/// from `Service.build_context` or `ServiceProject.path`.
fn map_files_to_services(
    file_graph: &Graph,
    source_paths: &BTreeMap<String, String>,
    topology: &ServiceTopology,
) -> BTreeMap<String, String> {
    let mut roots: Vec<(String, String)> = Vec::new();
    for svc in &topology.services {
        if let Some(ctx) = &svc.build_context {
            let norm = normalize_dir_prefix(ctx);
            if !norm.is_empty() {
                roots.push((norm, svc.name.clone()));
            }
        }
    }
    for proj in &topology.projects {
        let norm = normalize_dir_prefix(&proj.path);
        if !norm.is_empty() {
            roots.push((norm, proj.name.clone()));
        }
    }
    roots.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut out = BTreeMap::new();
    for node in &file_graph.nodes {
        if node.kind != NodeKind::File {
            continue;
        }
        let rel = source_paths
            .get(&node.name)
            .map(String::as_str)
            .unwrap_or(node.name.as_str());
        if let Some((_, svc_name)) = roots
            .iter()
            .find(|(prefix, _)| rel == prefix || rel.starts_with(&format!("{prefix}/")))
        {
            out.insert(node.name.clone(), svc_name.clone());
        }
    }
    out
}

fn normalize_dir_prefix(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_matches('/')
        .to_string()
}

fn build_review_sources(
    file_graph: &Graph,
    source_paths: &BTreeMap<String, String>,
) -> ReviewSources {
    let files: Vec<SourceEvidence> = file_graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::File)
        .map(|node| SourceEvidence {
            node_id: node.id,
            path: source_paths
                .get(&node.name)
                .cloned()
                .or_else(|| Some(node.name.clone())),
            lines: None,
            changes: None,
            first_commit_ts: None,
            last_commit_ts: None,
            active_days: None,
        })
        .collect();
    let total = files.len() as u32;
    let mapped = files.iter().filter(|f| f.path.is_some()).count() as u32;
    ReviewSources {
        files,
        mapped_files: mapped,
        total_files: total,
        ..ReviewSources::default()
    }
}

fn ownership_map_from_report(report: &OwnershipReport) -> BTreeMap<String, Vec<String>> {
    report
        .assignments
        .iter()
        .filter(|a| !a.owners.is_empty())
        .map(|a| (a.name.clone(), a.owners.clone()))
        .collect()
}
