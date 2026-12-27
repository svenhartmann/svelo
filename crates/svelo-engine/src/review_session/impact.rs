//! Change targets, impact projection, and architecture/pattern assessment.
use super::model::{ReviewFinding, error};
use super::quality_evidence::QualityEvidence;
use crate::change_context::DiffSelection;
use crate::config::LoadedConfig;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::{
    Config, Graph, NodeId, NodeKind, Report, ReviewSources, ServiceTopology, SveloError,
};

pub(super) struct ImpactScope<'a> {
    pub(super) root: &'a Path,
    pub(super) config: &'a Config,
    pub(super) graph: &'a Graph,
    pub(super) report: &'a Report,
    pub(super) base: Option<&'a str>,
    pub(super) findings: &'a [ReviewFinding],
    pub(super) sources: &'a ReviewSources,
    pub(super) names: &'a BTreeMap<NodeId, &'a str>,
    pub(super) quality: &'a QualityEvidence,
    pub(super) services: &'a ServiceTopology,
}

pub(super) fn source_and_base_fingerprint(
    root: &Path,
    loaded: &LoadedConfig,
    base: Option<&str>,
) -> Result<([u8; 32], Option<String>), SveloError> {
    let source = crate::change_context::input_revision(root, loaded)?;
    let base_commit = base
        .map(|b| crate::change_context::changed_files(root, b).map(|d| d.commit))
        .transpose()?;
    Ok((source, base_commit))
}

pub(super) fn pattern_fingerprint(root: &Path, config: &Config) -> String {
    crate::patterns::pattern_inputs_fingerprint(root, config)
}

/// Change impact on files, tests and modeled components. Returns the
/// `changes`, `impact` and `architecture` report sections.
pub(super) fn project_impact(
    scope: &ImpactScope<'_>,
    gaps: &mut Vec<Value>,
) -> Result<(Option<Value>, Value, Value), SveloError> {
    let diff = scope
        .base
        .map(|b| crate::change_context::changed_files(scope.root, b))
        .transpose()?;
    let (targets, unresolved) = targets(diff.as_ref(), scope.findings, scope.sources, scope.names);
    let affected = affected_files(scope.graph, &targets);
    let target_list: Vec<_> = targets.iter().take(256).cloned().collect();
    let test_impact = scope.quality.test_impact(scope.graph, &target_list);
    if targets.len() > 256 {
        gaps.push(json!({
            "source": "impact",
            "status": "partial",
            "reason": "Test recommendations are limited to the first 256 targets.",
            "targets_total": targets.len(),
        }));
    }
    if !unresolved.is_empty() {
        gaps.push(json!({
            "source": "changes",
            "status": "partial",
            "reason": "Some changed files have no current source identity. Former callers of deletions are not reconstructed.",
            "files": unresolved,
        }));
    }
    let (architecture, affected_components) = architecture(scope, &affected)?;
    let changes = diff.map(|d| {
        json!({
            "base_commit": d.commit,
            "files": d.files,
            "unresolved": unresolved,
        })
    });
    let impact = json!({
        "selection": if scope.base.is_some() { "changed_sources" } else { "finding_sources" },
        "targets": targets,
        "affected_files": affected,
        "affected_components": affected_components,
        "tests": test_impact,
        "safe_to_skip_other_tests": false,
    });
    Ok((changes, impact, architecture))
}

/// Changed sources with one current identity; without a base, the finding nodes.
/// Returns the targets and the changed files that could not be mapped.
fn targets(
    diff: Option<&DiffSelection>,
    findings: &[ReviewFinding],
    sources: &ReviewSources,
    names: &BTreeMap<NodeId, &str>,
) -> (BTreeSet<String>, Vec<Value>) {
    let mut targets = BTreeSet::new();
    let mut unresolved = Vec::new();
    let Some(diff) = diff else {
        for f in findings {
            targets.extend(f.nodes.clone());
        }
        return (targets, unresolved);
    };
    for (path, status) in &diff.files {
        let matches: Vec<_> = sources
            .files
            .iter()
            .filter(|f| f.path.as_deref() == Some(path))
            .filter_map(|f| names.get(&f.node_id).copied())
            .collect();
        if status != "D" && matches.len() == 1 {
            targets.insert(matches[0].to_owned());
        } else {
            let reason = if status == "D" {
                "deleted_source_former_callers_not_reconstructed"
            } else {
                "not_uniquely_mapped_source"
            };
            unresolved.push(json!({"path": path, "status": status, "reason": reason}));
        }
    }
    (targets, unresolved)
}

/// Architecture context with pattern assessment, and the modeled
/// components that contain an affected file.
fn architecture(
    scope: &ImpactScope<'_>,
    affected: &BTreeSet<String>,
) -> Result<(Value, Vec<String>), SveloError> {
    let context = crate::architecture::architecture_context(
        scope.root,
        scope.config,
        scope.graph,
        scope.report,
    );
    let affected_components: Vec<_> = context
        .observed
        .target_model
        .as_ref()
        .map(|m| {
            m.components
                .iter()
                .filter(|c| c.nodes.iter().any(|n| affected.contains(n)))
                .map(|c| c.name.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut architecture = serde_json::to_value(context).map_err(error)?;
    architecture["patterns"] =
        serde_json::to_value(crate::patterns::analyze_architecture_patterns(
            scope.root,
            scope.config,
            scope.graph,
            &svelo_semantic::analyze_calls(scope.root, scope.config),
            scope.services,
        ))
        .map_err(error)?;
    Ok((architecture, affected_components))
}

fn affected_files(graph: &Graph, targets: &BTreeSet<String>) -> BTreeSet<String> {
    let mut selected = BTreeSet::new();
    for node in &graph.nodes {
        if targets.iter().any(|t| {
            node.name == *t
                || node
                    .name
                    .strip_prefix(t)
                    .is_some_and(|s| s.starts_with('/'))
        }) {
            selected.insert(node.id);
        }
    }
    let mut reverse = BTreeMap::<_, Vec<_>>::new();
    for edge in &graph.edges {
        reverse.entry(edge.to).or_default().push(edge.from);
    }
    let mut stack: Vec<_> = selected.iter().copied().collect();
    while let Some(id) = stack.pop() {
        for from in reverse.get(&id).into_iter().flatten() {
            if selected.insert(*from) {
                stack.push(*from);
            }
        }
    }
    graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::File && !n.name.ends_with("/*") && selected.contains(&n.id))
        .map(|n| n.name.clone())
        .collect()
}
