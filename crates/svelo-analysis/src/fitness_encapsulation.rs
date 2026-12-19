//! O(V + E) encapsulation (`only_depend_on_public_api`) and naming
//! (`naming_convention`) fitness evaluators (ADR 0032).

use std::collections::{BTreeMap, HashMap};

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use svelo_core::{
    CustomRule, DEFAULT_PUBLIC_API_GLOBS, Finding, FindingKind, FitnessRuleKind, Graph, NodeId,
    Ref, StringOrList, SveloError,
};

use crate::fitness_deps::{
    CompiledSelector, EdgeException, NodeAttributes, dedup_refs, fitness_empty_scope_finding,
    fitness_finding_id, fitness_unmeasured_finding, sort_findings,
};

/// Evaluate all `only_depend_on_public_api` and `naming_convention` rules in O(V + E).
#[tracing::instrument(skip_all)]
pub fn check_fitness_encapsulation_rules(
    graph: &Graph,
    attrs: &NodeAttributes,
    rules: &[CustomRule],
) -> Result<Vec<Finding>, SveloError> {
    let mut findings = Vec::new();
    for rule in rules {
        match rule.kind {
            Some(FitnessRuleKind::OnlyDependOnPublicApi) => {
                evaluate_public_api_rule(graph, attrs, rule, &mut findings)?;
            }
            Some(FitnessRuleKind::NamingConvention) => {
                evaluate_naming_rule(attrs, rule, &mut findings)?;
            }
            _ => {}
        }
    }
    sort_findings(&mut findings);
    Ok(findings)
}

fn evaluate_public_api_rule(
    graph: &Graph,
    attrs: &NodeAttributes,
    rule: &CustomRule,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    let module_patterns = rule
        .modules
        .as_ref()
        .map_or(&[][..], StringOrList::as_slice);
    let modules_set = compile_literal_globs(module_patterns)?;
    let public_set = match &rule.public_api {
        Some(custom) => compile_literal_globs(custom.as_slice())?,
        None => compile_literal_globs_str(DEFAULT_PUBLIC_API_GLOBS)?,
    };
    let unless = EdgeException::compile_list(rule.unless.as_ref())?;

    let mut module_of: HashMap<NodeId, (&str, bool)> = HashMap::new();
    for (&id, meta) in &attrs.nodes {
        if let Some((root, rel)) = find_deepest_module(&meta.path, &modules_set) {
            module_of.insert(id, (root, public_set.is_match(rel)));
        }
    }
    if module_of.is_empty() {
        out.push(fitness_empty_scope_finding(&rule.id, "modules selector"));
        return Ok(());
    }

    let violations = collect_public_api_violations(graph, attrs, &module_of, &unless);
    for ((src, dst, dst_root), raw_refs) in violations {
        out.push(build_public_api_finding(rule, src, dst, dst_root, raw_refs));
    }
    Ok(())
}

fn collect_public_api_violations<'a>(
    graph: &'a Graph,
    attrs: &'a NodeAttributes,
    module_of: &HashMap<NodeId, (&'a str, bool)>,
    unless: &[EdgeException],
) -> BTreeMap<(&'a str, &'a str, &'a str), Vec<&'a Ref>> {
    let mut violations: BTreeMap<(&str, &str, &str), Vec<&Ref>> = BTreeMap::new();
    for edge in &graph.edges {
        if edge.from == edge.to {
            continue;
        }
        let Some(&(dst_root, dst_public)) = module_of.get(&edge.to) else {
            continue;
        };
        if dst_public || module_of.get(&edge.from).map(|(r, _)| *r) == Some(dst_root) {
            continue;
        }
        let (Some(src), Some(dst)) = (attrs.nodes.get(&edge.from), attrs.nodes.get(&edge.to))
        else {
            continue;
        };
        if !unless.iter().any(|ex| ex.matches(src, dst)) {
            violations
                .entry((src.path.as_str(), dst.path.as_str(), dst_root))
                .or_default()
                .extend(edge.refs.iter());
        }
    }
    violations
}

/// Find the deepest ancestor directory of `path` matching `modules_set`, returning
/// `(module_root, relative_file_path)`.
fn find_deepest_module<'a>(path: &'a str, modules_set: &GlobSet) -> Option<(&'a str, &'a str)> {
    for (slash_idx, _) in path.rmatch_indices('/') {
        let dir = &path[..slash_idx];
        if modules_set.is_match(dir) {
            return Some((dir, &path[slash_idx + 1..]));
        }
    }
    None
}

fn build_public_api_finding(
    rule: &CustomRule,
    src: &str,
    dst: &str,
    dst_root: &str,
    raw_refs: Vec<&Ref>,
) -> Finding {
    let detail = if rule.message.trim().is_empty() {
        format!(
            "Rule {:?}: {src} imports private file {dst} outside public API of module {dst_root:?}.",
            rule.id
        )
    } else {
        format!("{} ({src} -> {dst})", rule.message.trim())
    };
    Finding {
        kind: FindingKind::FitnessRule,
        id: fitness_finding_id(
            &rule.id,
            FitnessRuleKind::OnlyDependOnPublicApi,
            &[src, dst],
        ),
        severity: rule.severity.to_severity(),
        message: Some(detail),
        evidence: dedup_refs(raw_refs),
        nodes: vec![src.to_string(), dst.to_string()],
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

fn evaluate_naming_rule(
    attrs: &NodeAttributes,
    rule: &CustomRule,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    let scope = CompiledSelector::compile(rule.scope.as_ref().map_or(&[], StringOrList::as_slice))?;
    let unless =
        CompiledSelector::compile(rule.unless.as_ref().map_or(&[], StringOrList::as_slice))?;
    if (scope.uses_owner() || unless.uses_owner()) && !attrs.ownership_available {
        let severity = rule.on_unmeasured.unwrap_or_default().severity();
        out.push(fitness_unmeasured_finding(
            &rule.id,
            "codeowners",
            severity,
            format!(
                "Rule {:?} uses owner: selectors, but CODEOWNERS data is unavailable.",
                rule.id
            ),
            Vec::new(),
        ));
        return Ok(());
    }
    let must_match = compile_optional_plain_globs(rule.must_match.as_ref())?;
    let must_not_match = compile_optional_plain_globs(rule.must_not_match.as_ref())?;

    let mut matched_scope = 0usize;
    for &id in &attrs.sorted_ids {
        let meta = &attrs.nodes[&id];
        if !scope.matches(meta) {
            continue;
        }
        matched_scope += 1;
        if unless.matches(meta) {
            continue;
        }
        if let Some(reason) =
            naming_violation_reason(&meta.path, must_match.as_ref(), must_not_match.as_ref())
        {
            out.push(build_naming_finding(rule, &meta.path, reason));
        }
    }
    if matched_scope == 0 {
        out.push(fitness_empty_scope_finding(&rule.id, "scope selector"));
    }
    Ok(())
}

fn build_naming_finding(rule: &CustomRule, path: &str, reason: &str) -> Finding {
    let detail = if rule.message.trim().is_empty() {
        format!("Rule {:?}: {path} ({reason}).", rule.id)
    } else {
        format!("{} ({path}: {reason})", rule.message.trim())
    };
    Finding {
        kind: FindingKind::FitnessRule,
        id: fitness_finding_id(&rule.id, FitnessRuleKind::NamingConvention, &[path]),
        severity: rule.severity.to_severity(),
        message: Some(detail),
        evidence: vec![Ref {
            file: path.to_string(),
            line: 1,
            raw: path.to_string(),
        }],
        nodes: vec![path.to_string()],
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

fn compile_optional_plain_globs(
    list: Option<&StringOrList>,
) -> Result<Option<GlobSet>, SveloError> {
    list.map(|l| compile_plain_globs(l.as_slice())).transpose()
}

fn naming_violation_reason(
    path: &str,
    must_match: Option<&GlobSet>,
    must_not_match: Option<&GlobSet>,
) -> Option<&'static str> {
    let failed_must = must_match.is_some_and(|set| !set.is_match(path));
    let failed_must_not = must_not_match.is_some_and(|set| set.is_match(path));
    match (failed_must, failed_must_not) {
        (true, true) => Some("failed must_match and matched must_not_match"),
        (true, false) => Some("did not match must_match"),
        (false, true) => Some("matched forbidden must_not_match"),
        (false, false) => None,
    }
}

fn compile_literal_globs(patterns: &[String]) -> Result<GlobSet, SveloError> {
    let mut builder = GlobSetBuilder::new();
    for raw in patterns {
        let clean = raw
            .strip_prefix("path:")
            .unwrap_or(raw)
            .trim_end_matches('/');
        let glob = GlobBuilder::new(clean)
            .literal_separator(true)
            .build()
            .map_err(|err| SveloError::Config(format!("invalid glob {raw:?}: {err}")))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|err| SveloError::Config(err.to_string()))
}

fn compile_literal_globs_str(patterns: &[&str]) -> Result<GlobSet, SveloError> {
    let owned: Vec<String> = patterns.iter().map(|s| (*s).to_string()).collect();
    compile_literal_globs(&owned)
}

fn compile_plain_globs(patterns: &[String]) -> Result<GlobSet, SveloError> {
    let mut builder = GlobSetBuilder::new();
    for raw in patterns {
        let clean = raw.strip_prefix("path:").unwrap_or(raw);
        let glob = Glob::new(clean)
            .map_err(|err| SveloError::Config(format!("invalid glob {raw:?}: {err}")))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|err| SveloError::Config(err.to_string()))
}
