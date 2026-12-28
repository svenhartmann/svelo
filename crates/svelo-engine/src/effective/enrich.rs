//! Cache extraction, semantic integration, review KPI computation, and
//! report/ownership/unranked-layer enrichment for effective analysis runs.

use std::path::Path;

use svelo_analysis::{DerivedLayers, Scc, find_sccs, infer_layers};
use svelo_core::{
    Config, Cut, Finding, FindingKind, Graph, LayerOrigin, Report, Severity, Status, SveloError,
    aggregate,
};
use svelo_extract::SourceFile;

use crate::kpi_payload::FileScans;
use crate::pipeline::{self, Level, NamedGraph, SourceNames};

/// Nodes named in the unranked hint.
pub(super) const MAX_UNRANKED_NODES: usize = 10;
/// Id of the single [`FindingKind::LayerUnranked`] finding.
pub(super) const UNRANKED_FINDING_ID: &str = "layers-unranked";

/// Extracted graph and side-channel outputs produced by walk/cache/semantic
/// integration and consumed by KPI enrichment and report building.
pub(super) struct ExtractedGraph {
    pub(super) files: Vec<SourceFile>,
    pub(super) graph: Graph,
    pub(super) names: SourceNames,
    pub(super) warnings: Vec<String>,
    pub(super) cached_scans: Option<FileScans>,
    pub(super) cache_hit: bool,
}

/// Already-computed view data passed from an effective run into report
/// generation so the view, SCCs and layer inference run once.
pub(super) struct PrecomputedView<'a> {
    pub(super) view: &'a Graph,
    pub(super) sccs: &'a [Scc],
    pub(super) derived: Option<&'a DerivedLayers>,
}

/// Kap. 6 steps 3–6: walk (or reuse prewalked files), extract through cache,
/// and integrate the semantic graph overlay.
pub(super) fn extract_and_integrate(
    root: &Path,
    config: &Config,
    prewalked: Option<Vec<SourceFile>>,
    cached: bool,
) -> Result<ExtractedGraph, SveloError> {
    let files = pipeline::walk_or_reuse_files(root, config, prewalked)?;
    let (mut graph, names, warnings, cached_scans, cache_hit) =
        crate::cache::extract(root, &files, config, cached)?;
    crate::semantic_graph::integrate_graph_named(root, &files, config, &mut graph, Some(&names))?;
    Ok(ExtractedGraph {
        files,
        graph,
        names,
        warnings,
        cached_scans,
        cache_hit,
    })
}

/// Aggregate the graph at the effective view depth and compute SCCs once.
pub(super) fn build_view_and_sccs(
    graph: &Graph,
    config: &Config,
    level: Level,
) -> (Graph, Vec<Scc>) {
    let depth = if level == Level::File {
        usize::MAX
    } else {
        config.modules.depth as usize
    };
    let view = aggregate(graph, &Cut::at_depth(graph, depth));
    let sccs = find_sccs(&view);
    (view, sccs)
}

/// R23: attach the review KPIs against the fully effective config.
pub(super) fn attach_review_kpis(
    root: &Path,
    config: &Config,
    level: Level,
    extracted: &mut ExtractedGraph,
    view_sccs: (&Graph, &[Scc]),
) -> Result<(), SveloError> {
    let scans = extracted
        .cached_scans
        .take()
        .unwrap_or_else(|| FileScans::collect(&extracted.files, &config.project.source_roots));
    let precomputed = matches!(level, Level::Module).then_some(view_sccs);
    extracted.graph.review_kpis = Some(crate::kpi_payload::compute_review_kpis_with_view(
        root,
        config,
        &extracted.graph,
        scans,
        precomputed,
    )?);
    Ok(())
}

/// Kap. 6 steps 8–10: build the report and enrich it with ownership findings
/// and the unranked-layer hint.
pub(super) fn build_report(
    root: &Path,
    named: NamedGraph<'_>,
    config: &Config,
    level: Level,
    precomputed: Option<PrecomputedView<'_>>,
) -> Result<(Report, Vec<String>), SveloError> {
    let graph = named.graph;
    let view_sccs = precomputed.as_ref().map(|p| (p.view, p.sccs));
    let mut report = pipeline::build_report_with_view(graph, config, level, view_sccs)?;
    let warnings = apply_ownership(root, named, config, &mut report)?;
    if let Some(hint) = unranked_hint(graph, config, level, precomputed) {
        report.findings.push(hint);
        report
            .findings
            .sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
    }
    Ok((report, warnings))
}

fn apply_ownership(
    root: &Path,
    named: NamedGraph<'_>,
    config: &Config,
    report: &mut Report,
) -> Result<Vec<String>, SveloError> {
    if config.ownership_rules.is_empty() {
        return Ok(Vec::new());
    }
    let sources = crate::review_sources::collect_file_sources(root, config, named)?;
    let ownership =
        crate::ownership::analyze_ownership(root, named.graph, &sources, &config.ownership_rules)?;
    if ownership.status != crate::ownership::OwnershipStatus::Available || !ownership.complete {
        let preview = ownership
            .warnings
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        return Err(SveloError::Config(format!(
            "ownership_rules require complete CODEOWNERS coverage: {preview}"
        )));
    }
    report.findings.extend(ownership.findings);
    report
        .findings
        .sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
    if report
        .findings
        .iter()
        .any(|f| f.severity == Severity::Error)
    {
        report.summary.status = Status::Fail;
    }
    Ok(ownership.warnings)
}

fn unranked_hint(
    graph: &Graph,
    config: &Config,
    level: Level,
    precomputed: Option<PrecomputedView<'_>>,
) -> Option<Finding> {
    let has_derived = config
        .layers
        .iter()
        .any(|l| l.origin == LayerOrigin::Derived);
    if !has_derived || !config.derive_layers {
        return None;
    }
    let owned = precomputed.is_none().then(|| {
        let depth = if level == Level::File {
            usize::MAX
        } else {
            config.modules.depth as usize
        };
        let view = aggregate(graph, &Cut::at_depth(graph, depth));
        infer_layers(&view, &find_sccs(&view))
    });
    let derived = precomputed.and_then(|p| p.derived).or(owned.as_ref())?;
    if derived.unranked.is_empty() {
        return None;
    }
    Some(Finding {
        message: None,
        evidence: Vec::new(),
        kind: FindingKind::LayerUnranked,
        id: UNRANKED_FINDING_ID.to_string(),
        severity: Severity::Info,
        nodes: derived
            .unranked
            .iter()
            .take(MAX_UNRANKED_NODES)
            .cloned()
            .collect(),
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    })
}
