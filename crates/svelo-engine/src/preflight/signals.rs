//! Impact, hotspot, and CODEOWNERS reviewer signal collectors for `svelo preflight`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use svelo_analysis::{compute_metrics, find_sccs};
use svelo_core::{
    Cut, GitStatus, HotspotSeverity, ImpactNodeKind, MAX_EXPLICIT_TARGETS, NodeId,
    PreflightEvidenceStatus, PreflightRiskLevel, PreflightSection, ReviewSources, SveloError,
    aggregate,
};

use crate::effective::AnalysisRun;
use crate::hotspot_profiles::analyze_hotspot_profiles_with_graph;
use crate::impact::{ImpactOptions, analyze_impact};
use crate::knowledge_metrics::knowledge_metrics;
use crate::ownership::{OwnershipStatus, analyze_ownership};
use crate::pipeline::NamedGraph;

use super::risks::RiskAccumulator;
use super::scope::TargetSet;

const MAX_IMPACT_DEPTH: usize = 3;

pub(super) fn build_impact(
    root: &Path,
    run: &AnalysisRun,
    targets: &TargetSet,
    risk: &mut RiskAccumulator,
) -> PreflightSection {
    let mut reverse = BTreeMap::<NodeId, Vec<NodeId>>::new();
    for edge in &run.graph.edges {
        reverse.entry(edge.to).or_default().push(edge.from);
    }
    let mut visited = targets.node_ids.clone();
    let mut queue: VecDeque<(NodeId, usize)> = targets.node_ids.iter().map(|id| (*id, 0)).collect();
    let mut dependents = BTreeSet::new();
    while let Some((node, depth)) = queue.pop_front() {
        if depth >= MAX_IMPACT_DEPTH {
            continue;
        }
        for &caller in reverse.get(&node).into_iter().flatten() {
            if visited.insert(caller) {
                let label = display_node(run, targets, caller);
                dependents.insert(format!("dependent (code, hop {}): {label}", depth + 1));
                queue.push_back((caller, depth + 1));
            }
        }
    }
    let cross_layer = collect_cross_layer_impact(root, targets, &mut dependents);
    if cross_layer || dependents.len() >= 5 {
        risk.raise(PreflightRiskLevel::Medium);
    }
    let items: Vec<String> = dependents.into_iter().collect();
    PreflightSection {
        status: targets.status_for_scope(),
        summary: format!("{} impacted dependent/artifact(s)", items.len()),
        count: Some(items.len()),
        items,
    }
}

fn display_node(run: &AnalysisRun, targets: &TargetSet, id: NodeId) -> String {
    targets
        .node_to_file
        .get(&id)
        .cloned()
        .or_else(|| run.graph.node_name(id).map(str::to_string))
        .unwrap_or_else(|| format!("node:{}", id.0))
}

fn collect_cross_layer_impact(
    root: &Path,
    targets: &TargetSet,
    items: &mut BTreeSet<String>,
) -> bool {
    let file_targets: Vec<String> = targets
        .node_ids
        .iter()
        .filter_map(|id| targets.node_to_file.get(id))
        .take(MAX_EXPLICIT_TARGETS)
        .map(|f| format!("file:{f}"))
        .collect();
    if file_targets.is_empty() {
        return false;
    }
    let opts = ImpactOptions {
        targets: file_targets,
        max_depth: MAX_IMPACT_DEPTH,
        ..Default::default()
    };
    let Ok(report) = analyze_impact(root, &opts) else {
        return false;
    };
    let mut cross_layer = false;
    for node in &report.nodes {
        if matches!(
            node.kind,
            ImpactNodeKind::File | ImpactNodeKind::Symbol | ImpactNodeKind::Test
        ) {
            continue;
        }
        cross_layer = true;
        items.insert(format!(
            "cross-layer ({}): {}",
            node.layer.as_str(),
            node.id
        ));
    }
    cross_layer
}

pub(super) fn build_hotspots(
    root: &Path,
    run: &AnalysisRun,
    targets: &TargetSet,
    sources: &ReviewSources,
    risk: &mut RiskAccumulator,
) -> Result<PreflightSection, SveloError> {
    let knowledge = knowledge_metrics(
        root,
        &run.config,
        NamedGraph::from((&run.graph, &run.source_names)),
    )?;
    let file_view = aggregate(&run.graph, &Cut::at_depth(&run.graph, usize::MAX));
    let sccs = find_sccs(&file_view);
    let metrics = compute_metrics(&file_view, &sccs);
    let thresholds = run
        .config
        .review
        .hotspot_thresholds
        .clone()
        .unwrap_or_default();
    let report = analyze_hotspot_profiles_with_graph(
        &run.graph,
        sources,
        &knowledge,
        &metrics,
        None,
        &thresholds,
    );
    let mut items = Vec::new();
    for profile in report
        .profiles
        .iter()
        .filter(|p| targets.node_names.contains(&p.node))
    {
        risk.record_hotspot(profile.severity);
        let sev = hotspot_severity_label(profile.severity);
        items.push(format!(
            "{} ({sev}, score {:.2})",
            profile.node, profile.score
        ));
    }
    let git_ok = sources.git.status == GitStatus::Available;
    if !git_ok && items.is_empty() {
        return Ok(PreflightSection {
            status: PreflightEvidenceStatus::Unavailable,
            summary: "Git history unavailable; 5D hotspot metrics unmeasured.".into(),
            count: None,
            items,
        });
    }
    let status = if git_ok && report.unmeasured_dimensions.is_empty() {
        PreflightEvidenceStatus::Ready
    } else {
        PreflightEvidenceStatus::Partial
    };
    Ok(PreflightSection {
        status,
        summary: format!("{} target hotspot(s) identified", items.len()),
        count: Some(items.len()),
        items,
    })
}

fn hotspot_severity_label(severity: HotspotSeverity) -> &'static str {
    match severity {
        HotspotSeverity::Critical => "critical",
        HotspotSeverity::High => "high",
        HotspotSeverity::Medium => "medium",
        HotspotSeverity::Low => "low",
    }
}

pub(super) fn build_reviewers(
    root: &Path,
    run: &AnalysisRun,
    targets: &TargetSet,
    sources: &ReviewSources,
    risk: &mut RiskAccumulator,
) -> Result<PreflightSection, SveloError> {
    let ownership = analyze_ownership(root, &run.graph, sources, &run.config.ownership_rules)?;
    if ownership.status != OwnershipStatus::Available {
        return Ok(PreflightSection {
            status: PreflightEvidenceStatus::Unavailable,
            summary: "CODEOWNERS unavailable; reviewers unknown.".into(),
            count: None,
            items: Vec::new(),
        });
    }
    let mut by_owner = BTreeMap::<String, BTreeSet<String>>::new();
    for assignment in &ownership.assignments {
        let matched = targets.node_ids.contains(&assignment.node_id)
            || assignment
                .path
                .as_deref()
                .is_some_and(|path| targets.files.contains(path));
        if !matched {
            continue;
        }
        let label = assignment
            .path
            .clone()
            .unwrap_or_else(|| assignment.name.clone());
        for owner in &assignment.owners {
            by_owner
                .entry(owner.clone())
                .or_default()
                .insert(label.clone());
        }
    }
    for finding in ownership
        .findings
        .iter()
        .filter(|f| targets.matches_finding(f))
    {
        risk.record_severity(finding.severity);
    }
    let items: Vec<String> = by_owner
        .into_iter()
        .map(|(owner, files)| {
            let list: Vec<String> = files.into_iter().collect();
            format!("{owner} ({})", list.join(", "))
        })
        .collect();
    Ok(PreflightSection {
        status: targets.status_for_scope(),
        summary: format!("{} CODEOWNERS reviewer(s) matched", items.len()),
        count: Some(items.len()),
        items,
    })
}
