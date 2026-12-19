//! Engine orchestrator for call-graph dead-code screening (ADR 0035, R4).
//!
//! Combines compiler/AST call analysis with statically discovered HTTP/UI-flow
//! route handlers, domain/integration event handlers, and configured
//! `review.entry_points`.

use std::path::Path;

use svelo_core::{CallAnalysis, Config, DeadCodeReport, SveloError};
use svelo_extract::strip_root;
use svelo_flow_common::extract_ctx::ExtractContext;
use svelo_semantic::dead_code::DeadCodeEntryPoints;

/// Run call analysis on `root` and screen for statically unreferenced symbols.
#[tracing::instrument(skip_all)]
pub fn analyze_dead_code(root: &Path, config: &Config) -> Result<DeadCodeReport, SveloError> {
    let calls = svelo_semantic::analyze_calls(root, config);
    analyze_dead_code_with_calls(root, config, &calls)
}

/// Screen a precomputed [`CallAnalysis`] for unreferenced symbols, enriching
/// entry-point exclusions with HTTP/UI-flow route handlers and domain event
/// handlers discovered under `root`.
#[tracing::instrument(skip_all)]
pub fn analyze_dead_code_with_calls(
    root: &Path,
    config: &Config,
    calls: &CallAnalysis,
) -> Result<DeadCodeReport, SveloError> {
    let mut entry_points = DeadCodeEntryPoints::default();
    let mut extra_limitations = Vec::new();
    let ctx = ExtractContext::new(root, config);

    collect_ui_flow_handlers(&ctx, config, &mut entry_points, &mut extra_limitations);
    collect_domain_event_handlers(&ctx, config, &mut entry_points, &mut extra_limitations);
    if has_rust_symbols(calls) {
        svelo_semantic::dead_code::collect_rust_exclusions(root, config, &mut entry_points);
    }

    let globs = expanded_entry_point_globs(config);
    let mut report = svelo_semantic::dead_code::analyze_dead_code(calls, &globs, &entry_points)?;
    report.limitations.extend(extra_limitations);
    Ok(report)
}

fn add_site_with_stripped(
    entry_points: &mut DeadCodeEntryPoints,
    file: &str,
    line: u32,
    source_roots: &[String],
) {
    entry_points.add_site(file, line);
    let stripped = strip_root(file, source_roots);
    if stripped != file {
        entry_points.add_site(&stripped, line);
    }
}

fn collect_ui_flow_handlers(
    ctx: &ExtractContext,
    config: &Config,
    entry_points: &mut DeadCodeEntryPoints,
    limitations: &mut Vec<String>,
) {
    match crate::ui_flow::analyze_with(ctx) {
        Ok(flow) => {
            let roots = &config.project.source_roots;
            for site in &flow.handler_sites {
                add_site_with_stripped(entry_points, &site.file, site.line, roots);
                entry_points.add_symbol(&site.handler);
            }
            for endpoint in &flow.endpoints {
                add_site_with_stripped(entry_points, &endpoint.file, endpoint.line, roots);
                if let Some(handler) = &endpoint.handler {
                    entry_points.add_symbol(handler);
                }
            }
        }
        Err(err) => limitations.push(format!(
            "HTTP/UI-flow route handler discovery skipped due to extractor error: {err}"
        )),
    }
}

fn collect_domain_event_handlers(
    ctx: &ExtractContext,
    config: &Config,
    entry_points: &mut DeadCodeEntryPoints,
    limitations: &mut Vec<String>,
) {
    match crate::domain_model::analyze_with(ctx) {
        Ok(model) => {
            let roots = &config.project.source_roots;
            for site in &model.event_handler_sites {
                add_site_with_stripped(entry_points, &site.file, site.line, roots);
                entry_points.add_symbol(&site.handler);
            }
            for event in &model.events {
                for handler in &event.handled_by {
                    entry_points.add_symbol(handler);
                }
            }
            for event in &model.integration_events {
                for handler in &event.handled_by {
                    entry_points.add_symbol(handler);
                }
            }
            for handler in &model.message_handlers {
                add_site_with_stripped(entry_points, &handler.file, handler.line, roots);
                entry_points.add_symbol(&handler.id);
            }
        }
        Err(err) => limitations.push(format!(
            "Domain/integration event handler discovery skipped due to extractor error: {err}"
        )),
    }
}

fn has_rust_symbols(calls: &CallAnalysis) -> bool {
    calls.analyzers.iter().any(|a| a.language == "rust")
        || calls.methods.iter().any(|m| m.file.ends_with(".rs"))
        || calls.classes.iter().any(|c| c.file.ends_with(".rs"))
}

fn expanded_entry_point_globs(config: &Config) -> Vec<String> {
    let mut out = config.review.entry_points.clone();
    for pattern in &config.review.entry_points {
        for root in &config.project.source_roots {
            let prefix = format!("{}/", root.trim_matches('/'));
            if let Some(stripped) = pattern.strip_prefix(&prefix)
                && !stripped.is_empty()
                && !out.iter().any(|p| p == stripped)
            {
                out.push(stripped.to_owned());
            }
        }
    }
    out
}
