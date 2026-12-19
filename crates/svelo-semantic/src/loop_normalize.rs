//! Shared normalization and identity rewriting for lexical loop-depth evidence.

use std::collections::BTreeMap;

use svelo_core::{CallAnalysis, MethodLoopDepth, SemanticDetails};

/// Normalize `method_loops` and `call_loops` on a `CallAnalysis` report when details exist.
pub(crate) fn normalize_report_loops(mut report: CallAnalysis) -> CallAnalysis {
    if let Some(details) = &mut report.details {
        normalize_loops(details);
    }
    report
}

/// Rewrite loop-depth method identities to match `CallAnalysis::reidentify`.
pub(crate) fn reidentify_loops(details: &mut SemanticDetails, identity: &dyn Fn(&str) -> String) {
    for entry in &mut details.method_loops {
        entry.method_id = identity(&entry.method_id);
    }
    for site in &mut details.call_loops {
        site.from_method = identity(&site.from_method);
        site.to_method = site.to_method.as_deref().map(identity);
    }
}

/// Deduplicate and stably sort `method_loops` and `call_loops` on `details`.
pub(crate) fn normalize_loops(details: &mut SemanticDetails) {
    if !details.method_loops.is_empty() {
        let mut by_method: BTreeMap<String, u32> = BTreeMap::new();
        for entry in details.method_loops.drain(..) {
            by_method
                .entry(entry.method_id)
                .and_modify(|depth| *depth = (*depth).max(entry.max_loop_depth))
                .or_insert(entry.max_loop_depth);
        }
        details.method_loops = by_method
            .into_iter()
            .map(|(method_id, max_loop_depth)| MethodLoopDepth {
                method_id,
                max_loop_depth,
            })
            .collect();
    }
    if !details.call_loops.is_empty() {
        details.call_loops.retain(|site| site.loop_depth > 0);
        details.call_loops.sort_by(|a, b| {
            (&a.file, a.line, &a.from_method, &a.to_method, a.loop_depth).cmp(&(
                &b.file,
                b.line,
                &b.from_method,
                &b.to_method,
                b.loop_depth,
            ))
        });
        details.call_loops.dedup();
    }
}
