//! Engine assembler for correlated 5D hotspot profiles (ADR 0035, R5).
//!
//! Combines `ReviewSources` (LOC, churn, Git activity span), `KnowledgeReport`
//! (bus-factor-50 and contributor concentration), file-level `ModuleMetrics`
//! (instability and cycle membership), and opt-in `CodeMetricsReport`
//! complexity into a deterministically sorted [`HotspotProfilesReport`].

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

const MAX_REPO_CONTRIBUTORS: usize = 4096;

use svelo_analysis::{HotspotInput, classify_hotspots, compute_metrics, find_sccs};
use svelo_core::{
    CallAnalysis, Config, Cut, GitStatus, Graph, HotspotProfilesReport, HotspotThresholdsConfig,
    ModuleMetrics, NodeId, NodeKind, ReviewSources, SveloError, aggregate,
};
use svelo_semantic::code_metrics::{CodeMetricsReport, code_metrics};

use crate::knowledge_metrics::{KnowledgeMetric, KnowledgeReport, knowledge_metrics};
use crate::pipeline::{NamedGraph, build_graph_named, walk_files};
use crate::review_sources::collect_review_sources;

/// Run correlated 5D hotspot profile analysis on `root`.
///
/// Complexity is opt-in/lazy: pass `Some(&calls)` to include compiler/AST
/// complexity, or `None` to leave complexity honestly unmeasured.
#[tracing::instrument(skip_all)]
pub fn analyze_hotspot_profiles(
    root: &Path,
    config: &Config,
    calls: Option<&CallAnalysis>,
) -> Result<HotspotProfilesReport, SveloError> {
    analyze_hotspot_profiles_with_contributors(root, config, calls).map(|(report, _)| report)
}

#[tracing::instrument(skip_all)]
pub(crate) fn analyze_hotspot_profiles_with_contributors(
    root: &Path,
    config: &Config,
    calls: Option<&CallAnalysis>,
) -> Result<(HotspotProfilesReport, Option<usize>), SveloError> {
    crate::config::validate_review_since(&config.review.git_since)?;
    crate::fitness_validate::deep::validate_hotspot_thresholds(
        config.review.hotspot_thresholds.as_ref(),
    )?;
    let files = walk_files(root, config)?;
    let (graph, names, _) = build_graph_named(root, &files, config)?;
    let named = NamedGraph::from((&graph, &names));
    let sources = collect_review_sources(root, config, named, &config.review.git_since)?;
    let knowledge = knowledge_metrics(root, config, named)?;
    let file_view = aggregate(&graph, &Cut::at_depth(&graph, usize::MAX));
    let sccs = find_sccs(&file_view);
    let metrics = compute_metrics(&file_view, &sccs);
    let code = calls.map(code_metrics);
    let thresholds = config.review.hotspot_thresholds.clone().unwrap_or_default();
    Ok(build_report_with_contributors(
        &graph,
        &sources,
        &knowledge,
        &metrics,
        code.as_ref(),
        &thresholds,
    ))
}

/// Assemble a [`HotspotProfilesReport`] from precomputed graph, Git, knowledge,
/// dependency-metric, and optional complexity inputs.
pub fn analyze_hotspot_profiles_with_graph(
    graph: &Graph,
    sources: &ReviewSources,
    knowledge: &KnowledgeReport,
    metrics: &BTreeMap<String, ModuleMetrics>,
    code: Option<&CodeMetricsReport>,
    thresholds: &HotspotThresholdsConfig,
) -> HotspotProfilesReport {
    build_report_with_contributors(graph, sources, knowledge, metrics, code, thresholds).0
}

fn build_report_with_contributors(
    graph: &Graph,
    sources: &ReviewSources,
    knowledge: &KnowledgeReport,
    metrics: &BTreeMap<String, ModuleMetrics>,
    code: Option<&CodeMetricsReport>,
    thresholds: &HotspotThresholdsConfig,
) -> (HotspotProfilesReport, Option<usize>) {
    let node_names: BTreeMap<NodeId, &str> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::File)
        .map(|node| (node.id, node.name.as_str()))
        .collect();
    let knowledge_by_node: BTreeMap<&str, &KnowledgeMetric> = knowledge
        .files
        .iter()
        .map(|metric| (metric.node.as_str(), metric))
        .collect();
    let complexity = ComplexityIndex::from_report(code);
    let inputs = build_inputs(
        sources,
        &node_names,
        &knowledge_by_node,
        metrics,
        &complexity,
    );
    let git_available = sources.git.status == GitStatus::Available;
    let repo_contributors = distinct_repo_contributors(sources, knowledge);
    let mut report = classify_hotspots(
        &inputs,
        thresholds,
        git_available,
        complexity.any_measured,
        repo_contributors,
    );
    if git_available
        && (sources.git.shallow || sources.git.truncated)
        && let Some(msg) = &sources.git.message
        && !msg.is_empty()
        && !report.limitations.iter().any(|item| item == msg)
    {
        report.limitations.push(msg.clone());
    }
    (report, repo_contributors)
}

fn distinct_repo_contributors(
    sources: &ReviewSources,
    knowledge: &KnowledgeReport,
) -> Option<usize> {
    if sources.git.status != GitStatus::Available
        || sources.git.shallow
        || sources.git.truncated
        || knowledge.status != "ready"
    {
        return None;
    }
    let mut authors: HashSet<&str> = HashSet::new();
    let mut max_file_contributors = 0usize;
    for file in &knowledge.files {
        max_file_contributors = max_file_contributors.max(file.contributors);
        for contributor in &file.authors {
            let author = contributor.author.trim();
            if author.is_empty() {
                continue;
            }
            if authors.len() >= MAX_REPO_CONTRIBUTORS {
                return Some(authors.len().max(max_file_contributors));
            }
            authors.insert(author);
        }
    }
    Some(authors.len().max(max_file_contributors))
}

fn build_inputs(
    sources: &ReviewSources,
    node_names: &BTreeMap<NodeId, &str>,
    knowledge_by_node: &BTreeMap<&str, &KnowledgeMetric>,
    metrics: &BTreeMap<String, ModuleMetrics>,
    complexity: &ComplexityIndex<'_>,
) -> Vec<HotspotInput> {
    let mut inputs = Vec::with_capacity(sources.files.len());
    for file in &sources.files {
        let Some(&node_name) = node_names.get(&file.node_id) else {
            continue;
        };
        let km = knowledge_by_node.get(node_name).copied();
        let mm = metrics.get(node_name);
        inputs.push(HotspotInput {
            node: node_name.to_owned(),
            path: file.path.clone(),
            complexity: complexity.lookup(node_name, file.path.as_deref()),
            lines: file.lines,
            churn: file.changes.map(u64::from),
            contributors: km.map(|k| k.contributors),
            bus_factor_50: km
                .and_then(|k| k.bus_factor_50)
                .and_then(|v| u32::try_from(v).ok()),
            active_days: file.active_days,
            first_commit_ts: file.first_commit_ts,
            last_commit_ts: file.last_commit_ts,
            instability: mm.map(|m| m.instability),
            in_cycle: mm.is_some_and(|m| m.in_cycle),
        });
    }
    inputs
}

#[derive(Default)]
struct ComplexityIndex<'a> {
    wmc_by_node: BTreeMap<&'a str, u64>,
    wmc_by_file: BTreeMap<&'a str, u64>,
    cog_by_node: BTreeMap<&'a str, u64>,
    cog_by_file: BTreeMap<&'a str, u64>,
    any_measured: bool,
}

impl<'a> ComplexityIndex<'a> {
    fn from_report(code: Option<&'a CodeMetricsReport>) -> Self {
        let Some(report) = code else {
            return Self::default();
        };
        let mut index = Self::default();
        for class in &report.classes {
            if let Some(wmc) = class.wmc.value {
                index.any_measured = true;
                *index.wmc_by_node.entry(class.node.as_str()).or_default() += wmc;
                *index.wmc_by_file.entry(class.file.as_str()).or_default() += wmc;
            }
        }
        for method in &report.methods {
            if let Some(cog) = method.cognitive {
                index.any_measured = true;
                let value = u64::from(cog);
                if let Some(node) = method.node.as_deref() {
                    *index.cog_by_node.entry(node).or_default() += value;
                }
                *index.cog_by_file.entry(method.file.as_str()).or_default() += value;
            }
        }
        index
    }

    fn lookup(&self, node: &str, path: Option<&str>) -> Option<f64> {
        let wmc = self
            .wmc_by_node
            .get(node)
            .or_else(|| path.and_then(|p| self.wmc_by_file.get(p)))
            .or_else(|| self.wmc_by_file.get(node))
            .copied();
        let cog = self
            .cog_by_node
            .get(node)
            .or_else(|| path.and_then(|p| self.cog_by_file.get(p)))
            .or_else(|| self.cog_by_file.get(node))
            .copied();
        match (wmc, cog) {
            (Some(w), Some(c)) => Some((w as f64).max(c as f64)),
            (Some(w), None) => Some(w as f64),
            (None, Some(c)) => Some(c as f64),
            (None, None) => None,
        }
    }
}
