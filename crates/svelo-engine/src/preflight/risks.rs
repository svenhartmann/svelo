//! Risk accumulator and rule/security/test evidence collectors for `svelo preflight`.

use std::collections::BTreeSet;
use std::path::Path;

use globset::{Glob, GlobSet, GlobSetBuilder};
use svelo_core::{
    Finding, FindingKind, HotspotSeverity, LayerConfig, PreflightEvidenceStatus,
    PreflightRiskLevel, PreflightSection, Severity, SveloError,
};

use crate::effective::AnalysisRun;
use crate::fitness::evaluate_fitness_rules;
use crate::preflight_layers::violations;
use crate::security::{SecurityReport, read_security};
use crate::test_evidence::{TestEvidenceReport, read_test_evidence, test_impact};

use super::scope::{MAX_PREFLIGHT_TARGETS, TargetSet};

const MAX_LAYER_ITEMS: usize = 100;

pub(super) struct RiskAccumulator {
    pub(super) level: PreflightRiskLevel,
}

impl RiskAccumulator {
    pub(super) fn new() -> Self {
        Self {
            level: PreflightRiskLevel::Low,
        }
    }

    pub(super) fn raise(&mut self, candidate: PreflightRiskLevel) {
        if candidate > self.level {
            self.level = candidate;
        }
    }

    pub(super) fn record_severity(&mut self, severity: Severity) {
        match severity {
            Severity::Error => self.raise(PreflightRiskLevel::High),
            Severity::Warning => self.raise(PreflightRiskLevel::Medium),
            Severity::Info => {}
        }
    }

    pub(super) fn record_security_severity(&mut self, severity: &str) {
        match severity.to_ascii_lowercase().as_str() {
            "critical" => self.raise(PreflightRiskLevel::Critical),
            "high" => self.raise(PreflightRiskLevel::High),
            "medium" | "moderate" => self.raise(PreflightRiskLevel::Medium),
            _ => {}
        }
    }

    pub(super) fn record_hotspot(&mut self, severity: HotspotSeverity) {
        match severity {
            HotspotSeverity::Critical | HotspotSeverity::High => {
                self.raise(PreflightRiskLevel::High);
            }
            HotspotSeverity::Medium => self.raise(PreflightRiskLevel::Medium),
            HotspotSeverity::Low => {}
        }
    }
}

pub(super) fn build_layers_and_rules(
    root: &Path,
    run: &AnalysisRun,
    targets: &TargetSet,
    risk: &mut RiskAccumulator,
    warnings: &mut Vec<String>,
) -> Result<PreflightSection, SveloError> {
    let matched = matched_layers(run, targets)?;
    let (mut items, violation_count) = collect_rule_findings(root, run, targets, risk, warnings)?;
    append_layer_and_dep_policies(run, targets, &matched, &mut items)?;
    let layer_list = if matched.is_empty() {
        "unconstrained".to_string()
    } else {
        matched.into_iter().collect::<Vec<_>>().join(", ")
    };
    Ok(PreflightSection {
        status: targets.status_for_scope(),
        summary: format!("{violation_count} rule finding(s); layers: {layer_list}"),
        count: Some(violation_count),
        items,
    })
}

fn matched_layers(run: &AnalysisRun, targets: &TargetSet) -> Result<BTreeSet<String>, SveloError> {
    let sets: Vec<GlobSet> = run
        .config
        .layers
        .iter()
        .map(|l| compile_globs(&format!("layers[{}].contains", l.name), &l.contains))
        .collect::<Result<_, _>>()?;
    let mut matched = BTreeSet::new();
    for name in targets.node_names.iter().chain(&targets.view_nodes) {
        if let Some(layer) = layer_for_name(&run.config.layers, &sets, name) {
            matched.insert(layer.name.clone());
        }
    }
    Ok(matched)
}

fn collect_rule_findings(
    root: &Path,
    run: &AnalysisRun,
    targets: &TargetSet,
    risk: &mut RiskAccumulator,
    warnings: &mut Vec<String>,
) -> Result<(Vec<String>, usize), SveloError> {
    let mut findings = run.report.findings.clone();
    match evaluate_fitness_rules(root, &run.config, &run.graph, &run.report) {
        Ok(extra) => findings.extend(extra),
        Err(err) => warnings.push(format!("fitness rules skipped: {err}")),
    }
    let mut items = BTreeSet::new();
    let mut count = 0usize;
    // The report's layer findings are capped samples; `violations` replaces them.
    for finding in findings.iter().filter(|f| {
        !matches!(
            f.kind,
            FindingKind::LayerUnranked | FindingKind::LayerViolation
        ) && targets.matches_finding(f)
    }) {
        count += 1;
        risk.record_severity(finding.severity);
        items.insert(format_finding(finding));
    }
    let layer = violations(run, &targets.node_ids, &targets.declared_packages)?;
    for (index, finding) in layer.iter().enumerate() {
        count += 1;
        risk.record_severity(finding.severity);
        if index < MAX_LAYER_ITEMS {
            items.insert(format_finding(finding));
        }
    }
    if let Some(rest @ 1..) = layer.len().checked_sub(MAX_LAYER_ITEMS) {
        items.insert(format!("{rest} more layer violation(s) not listed"));
    }
    Ok((items.into_iter().collect(), count))
}

fn append_layer_and_dep_policies(
    run: &AnalysisRun,
    targets: &TargetSet,
    matched: &BTreeSet<String>,
    items: &mut Vec<String>,
) -> Result<(), SveloError> {
    for layer_name in matched {
        if let Some(layer) = run.config.layers.iter().find(|l| &l.name == layer_name) {
            let allowed = if layer.may_depend_on.is_empty() {
                "none".to_string()
            } else {
                layer.may_depend_on.join(", ")
            };
            items.push(format!("layer {layer_name} (may_depend_on: {allowed})"));
        }
    }
    let candidates: Vec<&str> = targets
        .node_names
        .iter()
        .chain(&targets.view_nodes)
        .map(String::as_str)
        .collect();
    for rule in &run.config.dependency_rules {
        let from = compile_globs("dependency_rules.from", &rule.from)?;
        let to = compile_globs("dependency_rules.to", &rule.to)?;
        if candidates
            .iter()
            .any(|c| from.is_match(c) || to.is_match(c))
        {
            items.push(format!("dependency_rule {}", rule.name));
        }
    }
    Ok(())
}

pub(super) fn build_tests(
    root: &Path,
    run: &AnalysisRun,
    targets: &TargetSet,
    warnings: &mut Vec<String>,
) -> PreflightSection {
    let evidence = read_test_evidence(root, &run.config, &run.graph);
    match evidence.status.as_str() {
        "not_imported" => PreflightSection {
            status: PreflightEvidenceStatus::NotImported,
            summary: "Test evidence not imported (.svelo/tests.json missing).".into(),
            count: None,
            items: Vec::new(),
        },
        "ready" | "partial" | "stale" => {
            build_test_impact_section(run, targets, &evidence, warnings)
        }
        _ => PreflightSection {
            status: PreflightEvidenceStatus::Unavailable,
            summary: "Test evidence unavailable or unreadable.".into(),
            count: None,
            items: Vec::new(),
        },
    }
}

fn build_test_impact_section(
    run: &AnalysisRun,
    targets: &TargetSet,
    evidence: &TestEvidenceReport,
    warnings: &mut Vec<String>,
) -> PreflightSection {
    let test_targets: Vec<String> = targets
        .test_targets
        .iter()
        .take(MAX_PREFLIGHT_TARGETS + 1)
        .cloned()
        .collect();
    let impact = test_impact(&run.graph, evidence, &test_targets);
    if impact.status == "unavailable" {
        let reason = impact
            .diagnostics
            .last()
            .cloned()
            .unwrap_or_else(|| "test impact analysis unavailable".into());
        warnings.push(format!("tests: {reason}"));
        return PreflightSection {
            status: PreflightEvidenceStatus::Unavailable,
            summary: format!("Test impact unavailable: {reason}"),
            count: None,
            items: Vec::new(),
        };
    }
    let items: Vec<String> = impact
        .selected
        .iter()
        .map(|m| format!("{} ({}, {})", m.name, m.reason, m.outcome))
        .collect();
    if evidence.status == "stale" {
        return PreflightSection {
            status: PreflightEvidenceStatus::Stale,
            summary: format!(
                "Test evidence is stale ({} mapped source(s) changed since import).",
                impact.stale_tests
            ),
            count: (!items.is_empty()).then_some(items.len()),
            items,
        };
    }
    let status = if impact.status == "ready"
        || (impact.status == "not_requested"
            && evidence.status == "ready"
            && targets.scope.unresolved_targets.is_empty())
    {
        PreflightEvidenceStatus::Ready
    } else {
        PreflightEvidenceStatus::Partial
    };
    PreflightSection {
        status,
        summary: format!("{} recommended test(s) from imported mappings", items.len()),
        count: Some(items.len()),
        items,
    }
}

pub(super) fn build_security(
    root: &Path,
    run: &AnalysisRun,
    targets: &TargetSet,
    risk: &mut RiskAccumulator,
) -> PreflightSection {
    let report = read_security(root, &run.config);
    let mut items = BTreeSet::new();
    collect_security_items(&report, targets, risk, &mut items);
    security_section_from_status(&report.status, items.into_iter().collect())
}

fn collect_security_items(
    report: &SecurityReport,
    targets: &TargetSet,
    risk: &mut RiskAccumulator,
    items: &mut BTreeSet<String>,
) {
    for finding in &report.findings {
        let matched: Vec<&str> = finding
            .targets
            .iter()
            .filter(|t| targets.files.contains(t.as_str()))
            .map(String::as_str)
            .collect();
        if !matched.is_empty() {
            risk.record_security_severity(&finding.severity);
            items.insert(format!(
                "[{}] {} ({}@{} in {})",
                finding.severity,
                finding.id,
                finding.package,
                finding.installed_version,
                matched.join(", ")
            ));
        }
    }
    for cfg in &report.configuration {
        if targets.files.contains(&cfg.file) {
            risk.record_security_severity(&cfg.severity);
            items.insert(format!(
                "[{}] {} at {}:{}",
                cfg.severity, cfg.rule, cfg.file, cfg.line
            ));
        }
    }
    for bf in &report.boundary_findings {
        let hit = bf
            .evidence
            .iter()
            .any(|ev| targets.files.contains(&ev.file) || targets.node_names.contains(&ev.file));
        if hit {
            risk.record_security_severity(&bf.severity);
            items.insert(format!(
                "[{}] {} ({}): {}",
                bf.severity, bf.rule, bf.subject, bf.message
            ));
        }
    }
}

fn compile_globs(label: &str, patterns: &[String]) -> Result<GlobSet, SveloError> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob =
            Glob::new(pattern).map_err(|err| SveloError::Config(format!("{label}: {err}")))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|err| SveloError::Config(err.to_string()))
}

fn format_finding(finding: &Finding) -> String {
    let detail = finding
        .message
        .as_deref()
        .filter(|m| !m.is_empty())
        .map(|m| format!(" — {m}"))
        .unwrap_or_default();
    format!(
        "[{}] {}: {}{detail}",
        severity_label(finding.severity),
        finding.id,
        finding.nodes.join(" -> ")
    )
}

fn security_section_from_status(raw_status: &str, items: Vec<String>) -> PreflightSection {
    match raw_status {
        "stale" => PreflightSection {
            status: PreflightEvidenceStatus::Stale,
            summary: "Dependency security snapshot is stale; re-run svelo security.".into(),
            count: (!items.is_empty()).then_some(items.len()),
            items,
        },
        "not_scanned" if items.is_empty() => PreflightSection {
            status: PreflightEvidenceStatus::NotImported,
            summary: "Dependency security scan not imported (.svelo/security.json missing).".into(),
            count: None,
            items,
        },
        "not_scanned" => PreflightSection {
            status: PreflightEvidenceStatus::Partial,
            summary: format!(
                "{} static security finding(s); dependency scan not imported",
                items.len()
            ),
            count: Some(items.len()),
            items,
        },
        "ready" => PreflightSection {
            status: PreflightEvidenceStatus::Ready,
            summary: format!("{} target security finding(s)", items.len()),
            count: Some(items.len()),
            items,
        },
        "partial" => PreflightSection {
            status: PreflightEvidenceStatus::Partial,
            summary: format!("{} target security finding(s) (partial scan)", items.len()),
            count: Some(items.len()),
            items,
        },
        _ if items.is_empty() => PreflightSection {
            status: PreflightEvidenceStatus::Unavailable,
            summary: "Security evidence unavailable or unreadable.".into(),
            count: None,
            items,
        },
        _ => PreflightSection {
            status: PreflightEvidenceStatus::Partial,
            summary: format!(
                "{} static security finding(s); snapshot unavailable",
                items.len()
            ),
            count: Some(items.len()),
            items,
        },
    }
}

fn layer_for_name<'a>(
    layers: &'a [LayerConfig],
    sets: &[GlobSet],
    name: &str,
) -> Option<&'a LayerConfig> {
    sets.iter()
        .position(|set| set.is_match(name))
        .map(|idx| &layers[idx])
}

fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}
