//! Scope-based metric fitness rules (`max_file_lines`, `max_fan_in`, `max_fan_out`,
//! `max_lcom4`, `max_cbo`, `max_wmc`) with lazy semantic execution and honest
//! `on_unmeasured` reporting (ADR 0032).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use svelo_analysis::{
    CompiledSelector, NodeAttributes, compute_metrics, fitness_empty_scope_finding,
    fitness_finding_id, fitness_unmeasured_finding,
};
use svelo_core::{
    Config, CustomRule, Finding, FindingKind, FitnessRuleKind, Graph, MetricLevel, ModuleMetrics,
    NodeId, Ref, Severity, StringOrList, SveloError,
};
use svelo_semantic::code_metrics::{ClassMetrics, CodeMetricsReport, code_metrics};

const MAX_UNMEASURED_SAMPLES: usize = 5;

/// Shared read-only inputs for evaluating `kind = "metric"` fitness rules.
pub struct MetricEvalContext<'a> {
    pub root: &'a Path,
    pub graph: &'a Graph,
    pub attrs: &'a NodeAttributes,
    pub module_metrics: &'a BTreeMap<String, ModuleMetrics>,
    pub source_paths: &'a BTreeMap<String, String>,
    pub modules_depth: u32,
}

#[derive(Default)]
struct UnmeasuredGroup {
    files: BTreeSet<String>,
    reasons: BTreeSet<String>,
}

struct MetricSample<'a> {
    metric: &'a str,
    limit: Option<u32>,
    value: Option<u64>,
    gap_reason: String,
}

struct SemanticAcc<'a> {
    unmeasured: BTreeMap<String, UnmeasuredGroup>,
    out: &'a mut Vec<Finding>,
}

/// Evaluate all `metric` fitness rules in `rules`, invoking `svelo_semantic::analyze_calls`
/// lazily at most once and only when at least one scoped rule needs `max_lcom4`/`max_cbo`/`max_wmc`.
#[tracing::instrument(skip_all)]
pub fn evaluate_metric_rules(
    ctx: &MetricEvalContext<'_>,
    config: &Config,
    rules: &[CustomRule],
) -> Result<Vec<Finding>, SveloError> {
    evaluate_metric_rules_with(ctx, rules, || {
        let calls = svelo_semantic::analyze_calls(ctx.root, config);
        Ok(code_metrics(&calls))
    })
}

/// Evaluate all `metric` fitness rules using a caller-supplied lazy semantic provider.
pub fn evaluate_metric_rules_with<F>(
    ctx: &MetricEvalContext<'_>,
    rules: &[CustomRule],
    mut load_semantic: F,
) -> Result<Vec<Finding>, SveloError>
where
    F: FnMut() -> Result<CodeMetricsReport, SveloError>,
{
    let mut findings = Vec::new();
    let mut semantic_cache: Option<CodeMetricsReport> = None;
    let mut file_metrics_cache: Option<BTreeMap<String, ModuleMetrics>> = None;

    for rule in rules {
        if rule.kind != Some(FitnessRuleKind::Metric) {
            continue;
        }
        evaluate_one_metric_rule(
            ctx,
            rule,
            &mut semantic_cache,
            &mut file_metrics_cache,
            &mut load_semantic,
            &mut findings,
        )?;
    }

    findings.sort_by(|left, right| {
        left.severity
            .cmp(&right.severity)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(findings)
}

fn rule_needs_semantic(rule: &CustomRule) -> bool {
    rule.max_lcom4.is_some() || rule.max_cbo.is_some() || rule.max_wmc.is_some()
}

fn evaluate_one_metric_rule<F>(
    ctx: &MetricEvalContext<'_>,
    rule: &CustomRule,
    semantic_cache: &mut Option<CodeMetricsReport>,
    file_metrics_cache: &mut Option<BTreeMap<String, ModuleMetrics>>,
    load_semantic: &mut F,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError>
where
    F: FnMut() -> Result<CodeMetricsReport, SveloError>,
{
    let Some(targets) = select_metric_targets(ctx, rule, out)? else {
        return Ok(());
    };
    if let Some(limit) = rule.max_file_lines {
        check_file_lines_metric(ctx, rule, &targets, limit, out);
    }
    if rule.max_fan_in.is_some() || rule.max_fan_out.is_some() {
        check_fan_metrics(ctx, rule, &targets, file_metrics_cache, out);
    }
    if rule_needs_semantic(rule) && !targets.is_empty() {
        if semantic_cache.is_none() {
            *semantic_cache = Some(load_semantic()?);
        }
        if let Some(report) = semantic_cache.as_ref() {
            check_semantic_metrics(ctx, rule, &targets, report, out);
        }
    }
    Ok(())
}

fn select_metric_targets(
    ctx: &MetricEvalContext<'_>,
    rule: &CustomRule,
    out: &mut Vec<Finding>,
) -> Result<Option<Vec<NodeId>>, SveloError> {
    let scope = CompiledSelector::compile(rule.scope.as_ref().map_or(&[], StringOrList::as_slice))?;
    let unless =
        CompiledSelector::compile(rule.unless.as_ref().map_or(&[], StringOrList::as_slice))?;
    if (scope.uses_owner() || unless.uses_owner()) && !ctx.attrs.ownership_available {
        out.push(fitness_unmeasured_finding(
            &rule.id,
            "codeowners",
            rule.on_unmeasured.unwrap_or_default().severity(),
            format!(
                "Rule {:?} uses owner: selectors, but CODEOWNERS data is unavailable.",
                rule.id
            ),
            Vec::new(),
        ));
        return Ok(None);
    }
    let mut matched_scope = 0usize;
    let mut targets = Vec::new();
    for &id in &ctx.attrs.sorted_ids {
        let meta = &ctx.attrs.nodes[&id];
        if !scope.matches(meta) {
            continue;
        }
        matched_scope += 1;
        if !unless.matches(meta) {
            targets.push(id);
        }
    }
    if matched_scope == 0 {
        out.push(fitness_empty_scope_finding(&rule.id, "scope selector"));
        return Ok(None);
    }
    Ok(Some(targets))
}

fn check_file_lines_metric(
    ctx: &MetricEvalContext<'_>,
    rule: &CustomRule,
    targets: &[NodeId],
    limit: u32,
    out: &mut Vec<Finding>,
) {
    let mut unreadable = UnmeasuredGroup::default();
    for &id in targets {
        let path = &ctx.attrs.nodes[&id].path;
        let rel = ctx
            .source_paths
            .get(path)
            .map(String::as_str)
            .unwrap_or(path.as_str());
        let full = ctx.root.join(rel);
        let Ok(content) = fs::read_to_string(&full) else {
            unreadable.files.insert(path.clone());
            unreadable.reasons.insert("file unreadable on disk".into());
            continue;
        };
        let actual = content.lines().count() as u32;
        if actual > limit {
            out.push(build_metric_finding(
                rule,
                "max_file_lines",
                path,
                actual as u64,
                limit as u64,
                Some(Ref {
                    file: rel.to_string(),
                    line: 1,
                    raw: format!("lines={actual} > max_file_lines={limit}"),
                }),
            ));
        }
    }
    if !unreadable.files.is_empty() {
        let mut grouped = BTreeMap::new();
        grouped.insert("file_lines".to_string(), unreadable);
        emit_unmeasured_groups(rule, grouped, out);
    }
}

fn check_fan_metrics(
    ctx: &MetricEvalContext<'_>,
    rule: &CustomRule,
    targets: &[NodeId],
    file_metrics_cache: &mut Option<BTreeMap<String, ModuleMetrics>>,
    out: &mut Vec<Finding>,
) {
    let level = rule.level.unwrap_or_default();
    let (metrics_map, subjects): (&BTreeMap<String, ModuleMetrics>, BTreeSet<String>) = match level
    {
        MetricLevel::Module => {
            let mods = targets
                .iter()
                .filter_map(|&id| resolve_module_name(ctx, id))
                .collect();
            (ctx.module_metrics, mods)
        }
        MetricLevel::File => {
            let map = file_metrics_cache.get_or_insert_with(|| compute_metrics(ctx.graph, &[]));
            let files = targets
                .iter()
                .map(|&id| ctx.attrs.nodes[&id].path.clone())
                .collect();
            (map, files)
        }
    };
    for subject in subjects {
        let Some(m) = metrics_map.get(&subject) else {
            continue;
        };
        let evidence = (level == MetricLevel::File).then(|| {
            let rel = ctx
                .source_paths
                .get(&subject)
                .cloned()
                .unwrap_or_else(|| subject.clone());
            Ref {
                file: rel,
                line: 1,
                raw: format!("fan_in={}, fan_out={}", m.fan_in, m.fan_out),
            }
        });
        if let Some(limit) = rule.max_fan_in
            && m.fan_in > limit
        {
            out.push(build_metric_finding(
                rule,
                "max_fan_in",
                &subject,
                m.fan_in as u64,
                limit as u64,
                evidence.clone(),
            ));
        }
        if let Some(limit) = rule.max_fan_out
            && m.fan_out > limit
        {
            out.push(build_metric_finding(
                rule,
                "max_fan_out",
                &subject,
                m.fan_out as u64,
                limit as u64,
                evidence,
            ));
        }
    }
}

fn resolve_module_name(ctx: &MetricEvalContext<'_>, id: NodeId) -> Option<String> {
    let path = &ctx.attrs.nodes[&id].path;
    if ctx.module_metrics.contains_key(path) {
        return Some(path.clone());
    }
    for anc in ctx.graph.ancestors_of(id) {
        if let Some(name) = ctx.graph.node_name(anc)
            && ctx.module_metrics.contains_key(name)
        {
            return Some(name.to_string());
        }
    }
    let depth = ctx.modules_depth.max(1) as usize;
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() > 1 {
        let prefix = segments[..segments.len().min(depth)].join("/");
        if ctx.module_metrics.contains_key(&prefix) {
            return Some(prefix);
        }
    }
    None
}

fn check_semantic_metrics(
    ctx: &MetricEvalContext<'_>,
    rule: &CustomRule,
    targets: &[NodeId],
    report: &CodeMetricsReport,
    out: &mut Vec<Finding>,
) {
    let mut by_node: BTreeMap<&str, Vec<&ClassMetrics>> = BTreeMap::new();
    let mut by_file: BTreeMap<&str, Vec<&ClassMetrics>> = BTreeMap::new();
    for class in &report.classes {
        by_node.entry(class.node.as_str()).or_default().push(class);
        by_file.entry(class.file.as_str()).or_default().push(class);
    }

    let mut acc = SemanticAcc {
        unmeasured: BTreeMap::new(),
        out,
    };
    for &id in targets {
        let path = &ctx.attrs.nodes[&id].path;
        let rel = ctx
            .source_paths
            .get(path)
            .map(String::as_str)
            .unwrap_or(path.as_str());
        let lang = node_language(ctx.graph, id, path);
        let classes = by_node
            .get(path.as_str())
            .or_else(|| by_file.get(rel))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        if !language_analyzer_ready(report, &lang) {
            let reason = analyzer_gap_reason(report, &lang);
            let group = acc.unmeasured.entry(lang).or_default();
            group.files.insert(path.clone());
            group.reasons.insert(reason);
            continue;
        }
        evaluate_file_classes(rule, path, &lang, classes, &mut acc);
    }
    emit_unmeasured_groups(rule, acc.unmeasured, acc.out);
}

fn evaluate_file_classes(
    rule: &CustomRule,
    file_path: &str,
    lang: &str,
    classes: &[&ClassMetrics],
    acc: &mut SemanticAcc<'_>,
) {
    for class in classes {
        let samples = [
            MetricSample {
                metric: "max_lcom4",
                limit: rule.max_lcom4,
                value: class.lcom4.map(|v| v as u64),
                gap_reason: "lcom4 unavailable".into(),
            },
            MetricSample {
                metric: "max_cbo",
                limit: rule.max_cbo,
                value: class.cbo.value,
                gap_reason: format!("cbo {}", class.cbo.status),
            },
            MetricSample {
                metric: "max_wmc",
                limit: rule.max_wmc,
                value: class.wmc.value,
                gap_reason: format!("wmc {}", class.wmc.status),
            },
        ];
        for sample in &samples {
            check_class_sample(rule, file_path, lang, class, sample, acc);
        }
    }
}

fn check_class_sample(
    rule: &CustomRule,
    file_path: &str,
    lang: &str,
    class: &ClassMetrics,
    sample: &MetricSample<'_>,
    acc: &mut SemanticAcc<'_>,
) {
    let Some(limit) = sample.limit else { return };
    let Some(actual) = sample.value else {
        let group = acc.unmeasured.entry(lang.to_string()).or_default();
        group.files.insert(file_path.to_string());
        group.reasons.insert(sample.gap_reason.clone());
        return;
    };
    if actual > limit as u64 {
        let mut finding = build_metric_finding(
            rule,
            sample.metric,
            &class.class_id,
            actual,
            limit as u64,
            Some(Ref {
                file: class.file.clone(),
                line: 1,
                raw: format!(
                    "{}: {} actual={actual} > limit={limit}",
                    sample.metric, class.class_id
                ),
            }),
        );
        finding.nodes = vec![file_path.to_string()];
        acc.out.push(finding);
    }
}

fn language_analyzer_ready(report: &CodeMetricsReport, lang: &str) -> bool {
    report
        .analyzers
        .iter()
        .any(|a| normalize_lang(&a.language) == lang && a.status == "ready")
}

fn analyzer_gap_reason(report: &CodeMetricsReport, lang: &str) -> String {
    if let Some(a) = report
        .analyzers
        .iter()
        .find(|a| normalize_lang(&a.language) == lang)
    {
        if let Some(diag) = a.diagnostics.first() {
            return format!("analyzer status={}: {diag}", a.status);
        }
        return format!("analyzer status={}", a.status);
    }
    format!("no semantic analyzer available for language {lang:?}")
}

fn emit_unmeasured_groups(
    rule: &CustomRule,
    groups: BTreeMap<String, UnmeasuredGroup>,
    out: &mut Vec<Finding>,
) {
    let severity: Severity = rule.on_unmeasured.unwrap_or_default().severity();
    for (lang, group) in groups {
        let total = group.files.len();
        let samples: Vec<String> = group
            .files
            .into_iter()
            .take(MAX_UNMEASURED_SAMPLES)
            .collect();
        let reason = group.reasons.into_iter().collect::<Vec<_>>().join("; ");
        let message = format!(
            "Rule {:?}: {total} {lang} file(s) could not be measured ({reason}); samples: {}.",
            rule.id,
            samples.join(", ")
        );
        out.push(fitness_unmeasured_finding(
            &rule.id, &lang, severity, message, samples,
        ));
    }
}

fn build_metric_finding(
    rule: &CustomRule,
    metric: &str,
    subject: &str,
    actual: u64,
    limit: u64,
    evidence: Option<Ref>,
) -> Finding {
    let detail = if rule.message.trim().is_empty() {
        format!(
            "Rule {:?}: {subject} exceeded {metric} ({actual} > {limit}).",
            rule.id
        )
    } else {
        format!(
            "{} ({subject}: {metric} {actual} > {limit})",
            rule.message.trim()
        )
    };
    Finding {
        kind: FindingKind::FitnessRule,
        id: fitness_finding_id(&rule.id, FitnessRuleKind::Metric, &[metric, subject]),
        severity: rule.severity.to_severity(),
        message: Some(detail),
        evidence: evidence.into_iter().collect(),
        nodes: vec![subject.to_string()],
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

fn node_language(graph: &Graph, id: NodeId, path: &str) -> String {
    if let Some(lang) = graph.node(id).and_then(|n| n.lang.as_deref()) {
        return normalize_lang(lang);
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("unknown");
    normalize_lang(ext)
}

fn normalize_lang(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "ts" | "tsx" | "mts" | "cts" | "typescript" => "typescript".into(),
        "js" | "jsx" | "mjs" | "cjs" | "javascript" => "javascript".into(),
        "rs" | "rust" => "rust".into(),
        "py" | "python" => "python".into(),
        "cs" | "csharp" => "csharp".into(),
        "kt" | "kts" | "kotlin" => "kotlin".into(),
        "rb" | "ruby" => "ruby".into(),
        "java" => "java".into(),
        "go" => "go".into(),
        "php" => "php".into(),
        other => other.to_string(),
    }
}
