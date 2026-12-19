//! Review-level performance & Martin A/I zone entry points that combine
//! `review_sources`, `semantic_calls`, and `performance` (ADR 0026).
use std::path::Path;

use svelo_core::{Config, Graph, PerformanceReport, SveloError, ZoneStats};

/// The review chain behind the structural performance report: review
/// sources, configured entry points, call analysis (runs compiler helpers
/// such as javac, hence expensive) and [`svelo_semantic::analyze_performance`].
pub fn review_performance(
    root: &Path,
    config: &Config,
    full: &Graph,
    view: &Graph,
) -> Result<PerformanceReport, SveloError> {
    let sources = crate::review_sources::collect_review_sources(
        root,
        config,
        full,
        &config.review.git_since,
    )?;
    let ids =
        svelo_analysis::match_review_entry_points(full, &sources, &config.review.entry_points)?;
    let calls = svelo_semantic::analyze_calls(root, config);
    svelo_semantic::analyze_performance(root, config, full, view, &sources, &calls, &ids)
}

/// Opt-in zone measurement for consumers whose pipeline KPI block leaves
/// `zones` unmeasured: [`review_performance`] then [`svelo_semantic::review_zones`].
pub fn measure_review_zones(
    root: &Path,
    config: &Config,
    full: &Graph,
    view: &Graph,
) -> Result<Option<ZoneStats>, SveloError> {
    Ok(svelo_semantic::review_zones(
        view,
        &review_performance(root, config, full, view)?,
    ))
}
