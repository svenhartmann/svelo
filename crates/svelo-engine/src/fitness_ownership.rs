//! CODEOWNERS coverage fitness evaluator (`require_owner`) with lazy ownership
//! loading and honest `on_unmeasured` diagnostics (ADR 0032).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use svelo_analysis::{
    CompiledSelector, NodeAttributes, fitness_empty_scope_finding, fitness_finding_id,
    fitness_unmeasured_finding,
};
use svelo_core::{
    CustomRule, Finding, FindingKind, FitnessRuleKind, Graph, NodeId, Ref, ReviewSources,
    StringOrList, SveloError,
};

use crate::ownership::{OwnershipReport, OwnershipStatus, analyze_ownership};

/// Shared read-only inputs for evaluating `require_owner` fitness rules.
pub struct OwnershipEvalContext<'a> {
    pub root: &'a Path,
    pub graph: &'a Graph,
    pub attrs: &'a NodeAttributes,
    pub source_paths: &'a BTreeMap<String, String>,
}

/// Evaluate all `require_owner` rules, running `analyze_ownership` lazily at most once
/// and only when at least one `require_owner` rule is present.
#[tracing::instrument(skip_all)]
pub fn evaluate_ownership_rules(
    ctx: &OwnershipEvalContext<'_>,
    sources: &ReviewSources,
    rules: &[CustomRule],
) -> Result<Vec<Finding>, SveloError> {
    evaluate_ownership_rules_with(ctx, rules, || {
        analyze_ownership(ctx.root, ctx.graph, sources, &[])
    })
}

/// Evaluate all `require_owner` rules using a caller-supplied lazy ownership loader.
pub fn evaluate_ownership_rules_with<F>(
    ctx: &OwnershipEvalContext<'_>,
    rules: &[CustomRule],
    load_ownership: F,
) -> Result<Vec<Finding>, SveloError>
where
    F: FnOnce() -> Result<OwnershipReport, SveloError>,
{
    let active: Vec<&CustomRule> = rules
        .iter()
        .filter(|r| r.kind == Some(FitnessRuleKind::RequireOwner))
        .collect();
    if active.is_empty() {
        return Ok(Vec::new());
    }
    let report = load_ownership()?;
    let mut findings = Vec::new();
    for rule in active {
        evaluate_require_owner_rule(ctx, &report, rule, &mut findings)?;
    }
    findings.sort_by(|left, right| {
        left.severity
            .cmp(&right.severity)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(findings)
}

fn evaluate_require_owner_rule(
    ctx: &OwnershipEvalContext<'_>,
    report: &OwnershipReport,
    rule: &CustomRule,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    if report.status == OwnershipStatus::Unavailable {
        out.push(fitness_unmeasured_finding(
            &rule.id,
            "codeowners",
            rule.on_unmeasured.unwrap_or_default().severity(),
            format!(
                "Rule {:?}: CODEOWNERS file is unavailable; ownership coverage cannot be verified.",
                rule.id
            ),
            Vec::new(),
        ));
        return Ok(());
    }
    let scope = match &rule.scope {
        Some(list) => Some(CompiledSelector::compile(list.as_slice())?),
        None => None,
    };
    let unless =
        CompiledSelector::compile(rule.unless.as_ref().map_or(&[], StringOrList::as_slice))?;
    let owned_by_id: HashMap<NodeId, bool> = report
        .assignments
        .iter()
        .map(|a| (a.node_id, !a.owners.is_empty()))
        .collect();

    let mut matched_scope = 0usize;
    for &id in &ctx.attrs.sorted_ids {
        let meta = &ctx.attrs.nodes[&id];
        if let Some(sel) = &scope
            && !sel.matches(meta)
        {
            continue;
        }
        matched_scope += 1;
        if unless.matches(meta) {
            continue;
        }
        let is_owned = owned_by_id.get(&id).copied().unwrap_or(false);
        if !is_owned {
            out.push(build_unowned_finding(ctx, rule, &meta.path));
        }
    }
    if scope.is_some() && matched_scope == 0 {
        out.push(fitness_empty_scope_finding(&rule.id, "scope selector"));
    }
    Ok(())
}

fn build_unowned_finding(ctx: &OwnershipEvalContext<'_>, rule: &CustomRule, path: &str) -> Finding {
    let rel = ctx
        .source_paths
        .get(path)
        .cloned()
        .unwrap_or_else(|| path.to_string());
    let detail = if rule.message.trim().is_empty() {
        format!("Rule {:?}: file {path} has no CODEOWNERS owner.", rule.id)
    } else {
        format!("{} ({path})", rule.message.trim())
    };
    Finding {
        kind: FindingKind::FitnessRule,
        id: fitness_finding_id(&rule.id, FitnessRuleKind::RequireOwner, &[path]),
        severity: rule.severity.to_severity(),
        message: Some(detail),
        evidence: vec![Ref {
            file: rel,
            line: 1,
            raw: "no CODEOWNERS match".into(),
        }],
        nodes: vec![path.to_string()],
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}
