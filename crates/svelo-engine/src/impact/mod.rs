//! Cross-layer impact analysis engine (ADR 0028).
pub mod correlate_data;
pub mod correlate_service;
pub mod correlate_ui_test;
pub mod graph_builder;
pub mod project_set;
pub mod target;
pub mod traverse;

#[cfg(test)]
mod correlate_data_tests;
#[cfg(test)]
mod correlate_service_tests;
#[cfg(test)]
mod project_set_tests;
#[cfg(test)]
mod target_tests;
#[cfg(test)]
mod traverse_tests;

pub use correlate_data::{DataCodeDomainInput, correlate_data_code_domain};
pub use correlate_service::{ServiceContractInput, correlate_service_contract_event};
pub use correlate_ui_test::{UiTestInput, correlate_ui_and_tests};
pub use graph_builder::{GraphEdge, GraphNode, ImpactGraph};
pub use project_set::{
    analyze_impact, analyze_impact_set, analyze_impact_set_file, link_cross_project,
};
pub use target::{
    ImpactOptions, ResolvedSeed, SeedResolution, TargetUniverse, resolve_git_diff_seeds,
    resolve_targets,
};
pub use traverse::{
    IMPACT_LIMITATIONS, RequiredAnalyzers, TraverseParams, compute_revision, traverse_impact,
};

/// Runs [`crate::change_context::build_change_context`], and only when
/// `options.include_impact` is `true`, appends a compact
/// `kind: "cross_layer_impact_summary"` record with canonical selectors for
/// drill-down via `impact_analysis`. When `false`, output is byte-identical.
pub fn build_change_context_with_impact(
    root: &std::path::Path,
    options: &crate::change_context::ChangeContextOptions,
) -> Result<crate::change_context::ChangeContext, svelo_core::SveloError> {
    let mut ctx = crate::change_context::build_change_context(root, options)?;
    if !options.include_impact {
        return Ok(ctx);
    }
    let mut targets: Vec<String> = options
        .targets
        .iter()
        .map(|t| {
            if t.contains(':') {
                t.clone()
            } else {
                format!("file:{t}")
            }
        })
        .chain(options.symbols.iter().map(|s| format!("symbol:{s}")))
        .collect();
    targets.truncate(svelo_core::MAX_EXPLICIT_TARGETS);
    let impact_opts = ImpactOptions {
        targets,
        base: options.base.clone(),
        max_depth: options.depth.clamp(1, svelo_core::DEFAULT_IMPACT_DEPTH),
        ..Default::default()
    };
    if let Ok(report) = analyze_impact(root, &impact_opts) {
        ctx.items.push(compact_impact_summary(&report));
    }
    Ok(ctx)
}

fn compact_impact_summary(report: &svelo_core::ImpactReport) -> serde_json::Value {
    let top_of = |kind: svelo_core::ImpactNodeKind| -> Vec<&str> {
        report
            .nodes
            .iter()
            .filter(|n| n.kind == kind)
            .take(5)
            .map(|n| n.id.as_str())
            .collect()
    };
    serde_json::json!({
        "kind": "cross_layer_impact_summary",
        "impact_revision": report.revision,
        "complete": report.coverage.complete,
        "nodes": report.summary.nodes,
        "edges": report.summary.edges,
        "gaps": report.summary.gaps,
        "truncated_branches": report.coverage.truncated_branches,
        "by_layer": report.summary.by_layer,
        "top_tables": top_of(svelo_core::ImpactNodeKind::Table),
        "top_services": top_of(svelo_core::ImpactNodeKind::Service),
        "top_screens": top_of(svelo_core::ImpactNodeKind::Screen),
        "top_tests": top_of(svelo_core::ImpactNodeKind::Test),
        "drill_down": {
            "tool": "impact_analysis",
            "targets": report.selection.resolved,
        }
    })
}
