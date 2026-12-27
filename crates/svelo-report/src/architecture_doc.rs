//! Deterministic architecture documentation from the supplied analysis scope.
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use svelo_core::{
    ArchitectureGoal, Config, FindingKind, GoalAssessment, GoalStatus, GoalThresholdBreach, Graph,
    LayerOrigin, Report, ReviewReport, Severity, Status,
};

const BREACH_LIMIT: usize = 30;
const MAX_BREACH_CHARS: usize = 512;

/// Reproducible from the supplied inputs. The DSM is limited to 30 named
/// nodes, finding sections to 50 items, and optional review rows to ten.
/// Source/config text is escaped as data rather than executable Markdown/HTML.
#[tracing::instrument(skip_all)]
pub fn render_architecture_doc(
    view: &Graph,
    report: &Report,
    config: &Config,
    review: Option<&ReviewReport>,
    goals: &[GoalAssessment],
) -> String {
    let mut out = String::from("# Architecture\n\n");
    let _ = writeln!(
        out,
        "Generated from static dependency analysis. Scope and configuration determine these observations; runtime behavior and organization priorities require separate evidence.\n"
    );
    goal_section(&mut out, config, goals);
    out.push_str("\n### Constraints\n\n");
    if config.architecture.constraints.is_empty() {
        out.push_str("No declared constraints.\n");
    }
    for constraint in &config.architecture.constraints {
        let _ = writeln!(
            out,
            "- **{}** — {}",
            md(&constraint.name),
            specified(&constraint.rationale)
        );
    }
    out.push_str("\n### Decisions\n\n");
    if config.architecture.decisions.is_empty() {
        out.push_str("No recorded decisions.\n");
    }
    for decision in &config.architecture.decisions {
        let _ = writeln!(
            out,
            "- **{}: {}** — status: {}\n  - Chosen option: {}\n  - Alternatives: {}\n  - Accepted trade-offs: {}",
            md(&decision.id),
            md(&decision.title),
            specified(&decision.status),
            specified(&decision.chosen_option),
            list(&decision.alternatives),
            list(&decision.trade_offs)
        );
        if !decision.links.is_empty() {
            let _ = writeln!(out, "  - Unverified references: {}", list(&decision.links));
        }
    }
    if let Some(model) = &config.architecture.model {
        let _ = writeln!(
            out,
            "\n### Logical target model: {}\n\nGate severity: {}. Unlisted cross-component directions are forbidden; dependencies within a component are allowed. Assignment is {}.\n",
            md(&model.name),
            severity(model.severity),
            if model.require_assignment {
                "required"
            } else {
                "optional; unmatched sources still limit coverage"
            }
        );
        for component in &model.components {
            let _ = writeln!(
                out,
                "- Component **{}** maps source names matching {}.",
                md(&component.name),
                list(&component.include)
            );
            if let Some(public) = &component.public {
                let _ = writeln!(
                    out,
                    "  Public interface: {}. Internal component access remains allowed.",
                    if public.is_empty() {
                        "closed to other components".into()
                    } else {
                        list(public)
                    }
                );
            }
            if let Some(limit) = component.max_incoming_components {
                let _ = writeln!(out, "  Incoming component limit: {limit}.");
            }
            if let Some(limit) = component.max_outgoing_components {
                let _ = writeln!(out, "  Outgoing component limit: {limit}.");
            }
        }
        if model.allowed_dependencies.is_empty() {
            out.push_str("\nNo cross-component directions are allowed.\n");
        }
        for direction in &model.allowed_dependencies {
            let _ = writeln!(
                out,
                "- Allowed: {} → {}.",
                md(&direction.from),
                md(&direction.to)
            );
        }
        out.push_str("\nThese are declared boundaries. The architecture command reports source mapping coverage and observed logical dependencies independently of display depth.\n");
    }
    let summary = &report.summary;
    let _ = writeln!(
        out,
        "\n## Dependency scope\n\nGate status: **{}**. A pass applies to the configured dependency checks, not to every business constraint.\n\n| Metric | Value |\n| --- | ---: |\n| Scope nodes | {} |\n| Dependencies | {} |\n| Cyclic groups | {} |\n| Largest cyclic group | {} |\n| CCD | {} |\n| ACD | {:.3} |\n| NCCD | {:.3} |\n",
        match summary.status {
            Status::Pass => "PASS",
            Status::Fail => "FAIL",
        },
        summary.nodes,
        summary.edges,
        summary.sccs,
        summary.largest_scc,
        summary.ccd,
        summary.acd,
        summary.nccd
    );
    if let Some(coverage) = &report.semantic {
        let _ = writeln!(
            out,
            "Semantic dependency coverage: **{}**. Original source graph: {} resolved call sites, {} inheritance references, {} unmapped project calls.\n",
            md(&coverage.status),
            coverage.projected_calls,
            coverage.projected_supertypes,
            coverage.skipped_project_calls
        );
        out.push_str("Includes imports, compiler-resolved calls, inheritance and available declaration types; runtime wiring is not covered. No detected cycles is not proof of an acyclic codebase.\n\n");
    } else {
        out.push_str("Semantic coverage was not recorded for this graph. No detected cycles is not proof of an acyclic codebase.\n\n");
    }
    out.push_str("CCD sums distinct transitively reachable nodes including each source itself. ACD is CCD divided by scope nodes. NCCD compares CCD with a balanced-tree reference; none of these values measures runtime latency.\n\n## Layers and prohibitions\n\n");
    if config.layers.is_empty() {
        out.push_str("No configured layers.\n");
    }
    for layer in &config.layers {
        let _ = writeln!(
            out,
            "- Layer **{}** ({}): contains {}; may depend on {}.",
            md(&layer.name),
            if layer.origin == LayerOrigin::Declared {
                "declared"
            } else {
                "derived hypothesis"
            },
            list(&layer.contains),
            if layer.may_depend_on.is_empty() {
                "no other layer".into()
            } else {
                list(&layer.may_depend_on)
            }
        );
    }
    for rule in &config.dependency_rules {
        let _ = writeln!(
            out,
            "- Forbidden dependencies **{}** ({}): {} → {}. {}",
            md(&rule.name),
            severity(rule.severity),
            list(&rule.from),
            list(&rule.to),
            specified(&rule.message)
        );
    }
    for rule in &config.ownership_rules {
        let _ = writeln!(
            out,
            "- Forbidden owner direction ({}): {} → {}. {}",
            severity(rule.severity),
            md(&rule.from),
            md(&rule.to),
            specified(&rule.message)
        );
    }

    out.push_str("\n## Dependency structure matrix\n\nRows depend on columns. Counts are dependency references; `≥` marks a sample lower bound, `·` means no edge.\n\n");
    let mut nodes: Vec<_> = view.nodes.iter().collect();
    nodes.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    let total = nodes.len();
    nodes.truncate(30);
    let mut weights = BTreeMap::new();
    for edge in &view.edges {
        let entry = weights.entry((edge.from, edge.to)).or_insert((0u64, true));
        entry.0 = entry.0.saturating_add(edge.weight());
        entry.1 &= edge.count.is_some();
    }
    if nodes.is_empty() {
        out.push_str("No nodes in this scope.\n");
    } else {
        out.push_str("| Module |");
        for index in 1..=nodes.len() {
            let _ = write!(out, " {index} |");
        }
        out.push_str("\n| --- |");
        for _ in &nodes {
            out.push_str(" ---: |");
        }
        out.push('\n');
        for (index, node) in nodes.iter().enumerate() {
            let _ = write!(out, "| {}. {} |", index + 1, md(&node.name));
            for target in &nodes {
                if let Some((count, exact)) = weights.get(&(node.id, target.id)) {
                    let _ = write!(out, " {}{count} |", if *exact { "" } else { "≥" });
                } else {
                    out.push_str(" · |");
                }
            }
            out.push('\n');
        }
    }
    if total > nodes.len() {
        let _ = writeln!(
            out,
            "\nMatrix truncated: {} of {total} nodes shown in name order. Metrics and findings still describe the full analysis scope.",
            nodes.len()
        );
    }
    out.push_str("\n## Reported cycles\n\n");
    let mut cycles: Vec<_> = report
        .findings
        .iter()
        .filter(|finding| finding.kind == FindingKind::Cycle)
        .collect();
    cycles.sort_by(|left, right| left.id.cmp(&right.id));
    if cycles.is_empty() {
        out.push_str("No cycle findings in the supplied report.\n");
    }
    for finding in cycles.iter().take(50) {
        let _ = writeln!(
            out,
            "- **{}** ({}): {}; {} directed edges.",
            md(&finding.id),
            severity(finding.severity),
            bounded_names(&finding.nodes),
            finding.edge_count
        );
    }
    if cycles.len() > 50 {
        let _ = writeln!(
            out,
            "\nCycle list truncated: 50 of {} findings shown.",
            cycles.len()
        );
    }
    out.push_str("\n## Other findings\n\n");
    let mut findings: Vec<_> = report
        .findings
        .iter()
        .filter(|finding| finding.kind != FindingKind::Cycle)
        .collect();
    findings.sort_by(|left, right| left.id.cmp(&right.id));
    if findings.is_empty() {
        out.push_str("No other findings in the supplied report.\n");
    }
    for finding in findings.iter().take(50) {
        let _ = writeln!(
            out,
            "- **{}** ({}): {}. {}",
            md(&finding.id),
            severity(finding.severity),
            bounded_names(&finding.nodes),
            finding.message.as_deref().map(md).unwrap_or_default()
        );
        for evidence in finding.evidence.iter().take(3) {
            let _ = writeln!(
                out,
                "  - Evidence: {}:{} — {}",
                md(&evidence.file),
                evidence.line,
                md(&evidence.raw)
            );
        }
    }
    if findings.len() > 50 {
        let _ = writeln!(
            out,
            "\nFinding list truncated: 50 of {} findings shown.",
            findings.len()
        );
    }
    if let Some(review) = review {
        out.push_str("\n## Review priorities\n\nThese scores order manual review; they are not defect probabilities or measured performance. Git-based values describe the supplied history window.\n\n| Rank | Module | Score | Reasons |\n| ---: | --- | ---: | --- |\n");
        for node in review.nodes.iter().take(10) {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} |",
                node.rank,
                md(&node.name),
                node.score,
                list(&node.reasons)
            );
        }
    }
    out.push_str("\nRegenerate this document from the same source and configuration to compare it in CI. No generation timestamp is embedded.\n");
    out
}

/// Declared goals with characteristic, scope and assessment status (ADR 0003).
fn goal_section(out: &mut String, config: &Config, goals: &[GoalAssessment]) {
    let _ = writeln!(out, "## Declared intent\n\n### Quality goals\n");
    if config.architecture.goals.is_empty() {
        out.push_str("No declared quality goals.\n");
    }
    let mut by_name = HashMap::with_capacity(goals.len());
    for a in goals {
        by_name.entry(a.goal.as_str()).or_insert(a);
    }
    for goal in &config.architecture.goals {
        let scope = if goal.scope.is_empty() {
            "whole system".into()
        } else {
            list(&goal.scope)
        };
        let assessment = by_name.get(goal.name.as_str()).copied();
        let status = match assessment {
            None => "unknown".into(),
            Some(a) if a.findings.is_empty() => goal_status(a.status).to_string(),
            Some(a) => format!("{} ({})", goal_status(a.status), bounded_names(&a.findings)),
        };
        let _ = writeln!(
            out,
            "- **{}** — priority: {}; rationale: {}; characteristic: {}; scope: {scope}; status: {status}",
            md(&goal.name),
            specified(&goal.priority),
            specified(&goal.rationale),
            goal_characteristic(goal),
        );
        if !goal.scenario.trim().is_empty() {
            let _ = writeln!(out, "  - Scenario: {}", md(&goal.scenario));
        }
        if let Some(a) = assessment {
            goal_breaches(out, &a.threshold_breaches);
        }
    }
    if !goals.is_empty() {
        out.push_str("\nA status describes the available evidence (static analysis, review KPIs and saved reports under `.svelo/`), not whether a goal is reached; see ADR 0003 for the fixed mapping.\n");
    }
}
fn goal_characteristic(goal: &ArchitectureGoal) -> String {
    let effective = goal
        .attribute
        .or_else(|| goal.sub_attribute.map(|s| s.parent()));
    match (effective, goal.sub_attribute) {
        (Some(attr), Some(sub)) => format!("{} / {}", attr.as_str(), sub.as_str()),
        (Some(attr), None) => attr.as_str().into(),
        (None, _) => "unspecified".into(),
    }
}
fn goal_breaches(out: &mut String, breaches: &[GoalThresholdBreach]) {
    if breaches.is_empty() {
        return;
    }
    let _ = writeln!(out, "  - Threshold breaches ({}):", breaches.len());
    for b in breaches.iter().take(BREACH_LIMIT) {
        let _ = writeln!(
            out,
            "    - {} ({} vs. limit {}): {}",
            md_bounded(&b.metric, MAX_BREACH_CHARS),
            b.actual,
            b.limit,
            md_bounded(&b.message, MAX_BREACH_CHARS),
        );
    }
    let more = breaches.len().saturating_sub(BREACH_LIMIT);
    if more > 0 {
        let _ = writeln!(out, "    - … {more} more");
    }
}
fn goal_status(status: GoalStatus) -> &'static str {
    match status {
        GoalStatus::Unclassified => "unclassified",
        GoalStatus::NotAssessable => "not assessable by Svelo",
        GoalStatus::NoEvidence => "no evidence (needed source absent)",
        GoalStatus::Findings => "findings",
        GoalStatus::NoFindings => "no findings from the available sources",
    }
}
fn severity(value: Severity) -> &'static str {
    match value {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}
fn specified(value: &str) -> String {
    if value.trim().is_empty() {
        "unspecified".into()
    } else {
        md(value)
    }
}
fn list(values: &[String]) -> String {
    if values.is_empty() {
        "unspecified".into()
    } else {
        values
            .iter()
            .map(|value| md(value))
            .collect::<Vec<_>>()
            .join("; ")
    }
}
fn bounded_names(names: &[String]) -> String {
    let mut value = list(&names.iter().take(20).cloned().collect::<Vec<_>>());
    if names.len() > 20 {
        let _ = write!(value, "; … {} more", names.len() - 20);
    }
    value
}
fn push_md_char(out: &mut String, character: char) {
    match character {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '\r' | '\n' | '\t' | '\u{0085}' | '\u{2028}' | '\u{2029}' => out.push(' '),
        c if c.is_control() => {}
        c if c.is_ascii_punctuation() => {
            out.push('\\');
            out.push(c);
        }
        c => out.push(c),
    }
}
fn md_bounded(value: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(value.len().min(max_chars));
    let mut chars = value.chars();
    for character in chars.by_ref().take(max_chars) {
        push_md_char(&mut out, character);
    }
    if chars.next().is_some() {
        out.push_str(" […]");
    }
    out
}
pub(crate) fn md(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        push_md_char(&mut out, character);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::{Edge, Node, NodeId, NodeKind, Status, Summary};
    fn report() -> Report {
        Report {
            semantic: None,
            review_kpis: None,
            schema_version: 1,
            summary: Summary {
                nodes: 2,
                edges: 1,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: Status::Pass,
                ccd: 3,
                acd: 1.5,
                nccd: 1.0,
            },
            config: Default::default(),
            findings: vec![],
            metrics: Default::default(),
        }
    }
    fn graph() -> Graph {
        Graph {
            review_kpis: None,
            semantic: None,
            schema_version: 1,
            root: "/repo".into(),
            nodes: [(0, "a"), (1, "b")]
                .into_iter()
                .map(|(id, name)| Node {
                    id: NodeId(id),
                    name: name.into(),
                    kind: NodeKind::Module,
                    parent: None,
                    lang: None,
                })
                .collect(),
            edges: vec![Edge {
                from: NodeId(0),
                to: NodeId(1),
                refs: vec![],
                count: Some(3),
            }],
        }
    }

    #[test]
    fn goals_show_characteristic_scope_status_and_linked_findings() {
        use svelo_core::{ArchitectureGoal, GoalAssessment, GoalStatus, QualityAttribute};
        let mut config = Config::default();
        let goal = |name: &str, attribute, scope: &[&str]| ArchitectureGoal {
            name: name.into(),
            attribute,
            scope: scope.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        config.architecture.goals = vec![
            goal(
                "Changeable",
                Some(QualityAttribute::Maintainability),
                &["app/**"],
            ),
            goal("Quiet", Some(QualityAttribute::Maintainability), &[]),
            goal("Fast delivery", None, &[]),
        ];
        let assessed = |goal: &ArchitectureGoal, status, findings: &[&str]| GoalAssessment {
            goal: goal.name.clone(),
            priority: String::new(),
            attribute: goal.attribute,
            sub_attribute: goal.sub_attribute,
            scope: goal.scope.clone(),
            status,
            findings: findings.iter().map(|s| s.to_string()).collect(),
            finding_count_by_severity: Default::default(),
            kpis: vec![],
            evidence_sources: vec![],
            threshold_breaches: vec![],
            gaps: vec![],
        };
        let goals = &config.architecture.goals;
        let assessments = vec![
            assessed(&goals[0], GoalStatus::Findings, &["scc-1"]),
            assessed(&goals[1], GoalStatus::NoFindings, &[]),
            assessed(&goals[2], GoalStatus::Unclassified, &[]),
        ];
        let doc = render_architecture_doc(&graph(), &report(), &config, None, &assessments);
        assert!(
            doc.contains(
                "characteristic: maintainability; scope: app\\/\\*\\*; status: findings (scc\\-1)"
            ),
            "{doc}"
        );
        assert!(
            doc.contains("scope: whole system; status: no findings from the available sources")
        );
        assert!(
            doc.contains("characteristic: unspecified; scope: whole system; status: unclassified")
        );
        assert!(!doc.to_lowercase().contains("goal met"));
    }

    #[test]
    fn zero_cycle_document_explains_semantic_scope_and_partial_coverage() {
        let mut report = report();
        report.semantic = Some(svelo_core::SemanticDependencyCoverage {
            status: "partial".into(),
            projected_calls: 7,
            projected_supertypes: 3,
            skipped_project_calls: 2,
            ..Default::default()
        });
        let doc = render_architecture_doc(&graph(), &report, &Config::default(), None, &[]);
        assert!(doc.contains("## Dependency scope"));
        assert!(doc.contains("Semantic dependency coverage: **partial**"));
        assert!(doc.contains("7 resolved call sites"));
        assert!(doc.contains("3 inheritance references"));
        assert!(doc.contains("2 unmapped project calls"));
        assert!(doc.contains("No detected cycles is not proof of an acyclic codebase"));
        assert!(doc.contains("Counts are dependency references"));
        assert!(!doc.contains("static import analysis"));
    }
    #[test]
    fn documentation_includes_declared_logical_boundaries_and_escapes_names() {
        let mut config = Config::default();
        config.architecture.model = Some(svelo_core::TargetArchitectureConfig {
            name: "Logical <system>".into(),
            components: vec![
                svelo_core::ArchitectureComponent {
                    name: "UI".into(),
                    include: vec!["screen/**".into()],
                    public: None,
                    max_incoming_components: None,
                    max_outgoing_components: None,
                },
                svelo_core::ArchitectureComponent {
                    name: "Domain".into(),
                    include: vec!["core/**".into()],
                    public: Some(vec!["core/api/**".into()]),
                    max_incoming_components: Some(2),
                    max_outgoing_components: Some(0),
                },
            ],
            allowed_dependencies: vec![svelo_core::ArchitectureDirection {
                from: "UI".into(),
                to: "Domain".into(),
            }],
            ..Default::default()
        });
        let doc = render_architecture_doc(&graph(), &report(), &config, None, &[]);
        assert!(doc.contains("Logical &lt;system&gt;"));
        assert!(doc.contains("UI → Domain"));
        assert!(doc.contains("screen\\/\\*\\*"));
        assert!(doc.contains("Unlisted cross-component directions are forbidden"));
        assert!(doc.contains("Public interface"));
        assert!(doc.contains("core\\/api\\/\\*\\*"));
        assert!(doc.contains("Incoming component limit: 2"));
        assert!(doc.contains("Outgoing component limit: 0"));
    }

    #[test]
    fn documentation_contains_scope_metrics_and_directed_dsm() {
        let doc = render_architecture_doc(&graph(), &report(), &Config::default(), None, &[]);
        assert!(doc.starts_with("# Architecture\n"));
        assert!(doc.contains("| ACD | 1.500 |"));
        assert!(doc.contains("| 1. a | · | 3 |"));
        assert!(doc.contains("| 2. b | · | · |"));
        assert!(doc.contains("No declared quality goals."));
    }

    #[test]
    fn documentation_is_deterministic_and_escapes_untrusted_source_and_intent() {
        let mut graph = graph();
        let mut config = Config::default();
        graph.nodes[0].name = "<script>alert(1)</script>|[run](javascript:bad)".into();
        config
            .architecture
            .goals
            .push(svelo_core::ArchitectureGoal {
                name: "[run](javascript:bad)".into(),
                priority: "\n# forged".into(),
                rationale: "<img src=x onerror=bad>".into(),
                ..Default::default()
            });
        let first = render_architecture_doc(&graph, &report(), &config, None, &[]);
        graph.nodes.reverse();
        graph.edges.reverse();
        assert_eq!(
            render_architecture_doc(&graph, &report(), &config, None, &[]),
            first
        );
        assert!(!first.contains("<script>"));
        assert!(!first.contains("<img"));
        assert!(!first.contains("[run](javascript:bad)"));
        assert!(first.contains("&lt;script&gt;"));
        assert!(!first.contains("\n# forged"));
        assert!(first.contains("\\|"));
    }

    #[test]
    fn large_matrix_is_explicitly_bounded_without_hiding_full_scope_metrics() {
        let mut graph = graph();
        graph.nodes = (0..100)
            .map(|id| Node {
                id: NodeId(id),
                name: format!("module-{id:03}"),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            })
            .collect();
        graph.edges.clear();
        let mut report = report();
        report.summary.nodes = 100;
        let doc = render_architecture_doc(&graph, &report, &Config::default(), None, &[]);
        assert!(doc.contains("| Scope nodes | 100 |"));
        assert!(doc.contains("Matrix truncated: 30 of 100 nodes shown"));
        assert!(!doc.contains("module\\-030"));
        assert!(doc.lines().count() < 100);
    }

    #[test]
    fn legacy_import_counts_remain_lower_bounds_in_the_matrix() {
        let mut graph = graph();
        graph.edges[0].count = None;
        graph.edges[0].refs = vec![svelo_core::Ref {
            file: "a.ts".into(),
            line: 1,
            raw: "import b".into(),
        }];
        let doc = render_architecture_doc(&graph, &report(), &Config::default(), None, &[]);
        assert!(doc.contains("| 1. a | · | ≥1 |"));
    }

    fn has_metric(out: &str, metric: &str) -> bool {
        out.contains(metric) || out.contains(&metric.replace('_', "\\_"))
    }

    fn has_unescaped(text: &str, needle: char) -> bool {
        let mut escaped = false;
        for ch in text.chars() {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == needle {
                return true;
            }
        }
        false
    }

    fn assessed_goal(
        goal: &svelo_core::ArchitectureGoal,
        status: GoalStatus,
        threshold_breaches: Vec<svelo_core::GoalThresholdBreach>,
    ) -> GoalAssessment {
        GoalAssessment {
            goal: goal.name.clone(),
            priority: goal.priority.clone(),
            attribute: goal.attribute,
            sub_attribute: goal.sub_attribute,
            scope: goal.scope.clone(),
            status,
            findings: vec![],
            finding_count_by_severity: Default::default(),
            kpis: vec![],
            evidence_sources: vec![],
            threshold_breaches,
            gaps: vec![],
        }
    }

    fn goal_item(
        name: &str,
        attribute: Option<svelo_core::QualityAttribute>,
        sub_attribute: Option<svelo_core::QualitySubAttribute>,
    ) -> svelo_core::ArchitectureGoal {
        svelo_core::ArchitectureGoal {
            name: name.into(),
            attribute,
            sub_attribute,
            ..Default::default()
        }
    }

    fn breach(
        metric: &str,
        actual: f64,
        limit: f64,
        message: &str,
    ) -> svelo_core::GoalThresholdBreach {
        svelo_core::GoalThresholdBreach {
            metric: metric.into(),
            actual,
            limit,
            message: message.into(),
        }
    }

    fn scaling_case(
        goals_n: usize,
        breaches_m: usize,
        msg_len: usize,
    ) -> (Config, Vec<GoalAssessment>) {
        use svelo_core::{QualityAttribute, QualitySubAttribute};
        let mut cfg = Config::default();
        let msg: String = "a|b`c\u{2028}".chars().cycle().take(msg_len).collect();
        let mut assessments = Vec::with_capacity(goals_n);
        for g in 0..goals_n {
            let item = goal_item(
                &format!("goal{g}"),
                Some(QualityAttribute::Reliability),
                Some(QualitySubAttribute::Availability),
            );
            let breaches = (0..breaches_m)
                .map(|b| breach(&format!("bm{b:03}"), 3.5, 1.5, &msg))
                .collect();
            assessments.push(assessed_goal(&item, GoalStatus::Findings, breaches));
            cfg.architecture.goals.push(item);
        }
        (cfg, assessments)
    }

    #[test]
    fn goals_render_sub_attribute_including_sub_attribute_only_and_preserve_legacy() {
        use svelo_core::{QualityAttribute, QualitySubAttribute};
        let mut config = Config::default();
        config.architecture.goals = vec![
            goal_item(
                "Testable",
                Some(QualityAttribute::Maintainability),
                Some(QualitySubAttribute::Testability),
            ),
            goal_item("FailSafeOnly", None, Some(QualitySubAttribute::FailSafe)),
            goal_item("LegacyPlain", Some(QualityAttribute::Reliability), None),
            goal_item("UnclassifiedGoal", None, None),
        ];
        let assessments: Vec<_> = config
            .architecture
            .goals
            .iter()
            .map(|g| assessed_goal(g, GoalStatus::NoFindings, vec![]))
            .collect();
        let doc = render_architecture_doc(&graph(), &report(), &config, None, &assessments);
        assert!(
            doc.contains("characteristic: maintainability / testability;"),
            "{doc}"
        );
        assert!(doc.contains("characteristic: safety / fail_safe;"), "{doc}");
        assert!(
            doc.contains("- **LegacyPlain** — priority: unspecified; rationale: unspecified; characteristic: reliability; scope: whole system; status: no findings from the available sources\n"),
            "{doc}"
        );
        assert!(doc.contains("characteristic: unspecified;"), "{doc}");
        assert!(!doc.to_lowercase().contains("threshold breach"), "{doc}");
    }

    #[test]
    fn goals_render_threshold_breaches_deterministically_and_omit_when_empty() {
        use svelo_core::{QualityAttribute, QualitySubAttribute};
        let mut config = Config::default();
        config.architecture.goals = vec![
            goal_item(
                "Latency",
                Some(QualityAttribute::PerformanceEfficiency),
                Some(QualitySubAttribute::TimeBehaviour),
            ),
            goal_item("Quiet", Some(QualityAttribute::Reliability), None),
        ];
        let breaches = vec![
            breach("max_p95_latency_ms", 420.5, 250.5, "p95 latency exceeded"),
            breach("max_flaky_test_percent", 4.5, 1.5, "flaky ratio exceeded"),
        ];
        let assessments = vec![
            assessed_goal(
                &config.architecture.goals[0],
                GoalStatus::Findings,
                breaches,
            ),
            assessed_goal(
                &config.architecture.goals[1],
                GoalStatus::NoFindings,
                vec![],
            ),
        ];
        let mut g = graph();
        let first = render_architecture_doc(&g, &report(), &config, None, &assessments);
        g.nodes.reverse();
        g.edges.reverse();
        assert_eq!(
            first,
            render_architecture_doc(&g, &report(), &config, None, &assessments)
        );
        assert!(
            has_metric(&first, "max_p95_latency_ms")
                && has_metric(&first, "max_flaky_test_percent")
        );
        assert!(
            first.contains("420.5") || first.contains("420\\.5"),
            "{first}"
        );
        assert!(
            first.contains("250.5") || first.contains("250\\.5"),
            "{first}"
        );
        assert!(first.find("p95 latency exceeded") < first.find("flaky ratio exceeded"));
        let quiet_tail = first.split("- **Quiet**").nth(1).unwrap();
        let quiet_block = quiet_tail.split("\n\n").next().unwrap();
        assert!(
            !quiet_block.to_lowercase().contains("breach"),
            "{quiet_block}"
        );
    }

    fn assert_safe_breach_doc(doc: &str) {
        let forbidden = [
            '\r', '\0', '\u{0007}', '\u{001b}', '\u{007f}', '\u{0085}', '\u{2028}', '\u{2029}',
        ];
        for bad in forbidden {
            assert!(!doc.contains(bad), "unstripped {bad:?} in:\n{doc}");
        }
        assert!(!doc.contains("<script>") && !doc.contains("[a](b)"));
        assert!(!doc.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("## Forged") || t.starts_with("- evil") || t.starts_with("#h")
        }));
        let lines: Vec<_> = doc.lines().filter(|l| l.contains("Forged")).collect();
        assert_eq!(lines.len(), 1, "hostile breach must stay on one line");
        assert!(
            !has_unescaped(lines[0], '|'),
            "unescaped pipe: {}",
            lines[0]
        );
        assert!(!lines[0].contains("`code`") && !lines[0].contains("bad`tick"));
        let shown = (0..100)
            .filter(|i| doc.contains(&format!("bm{i:03}")))
            .count();
        assert!(
            (1..=50).contains(&shown),
            "expected bounded breaches, got {shown}"
        );
        let hidden = 100 - shown;
        assert!(
            doc.contains(&format!("{hidden} more")) || doc.contains(&format!("{shown} of 100")),
            "expected overflow count ({hidden} more or {shown} of 100)"
        );
    }

    #[test]
    fn goals_escape_untrusted_breaches_and_bound_oversized_list() {
        use svelo_core::QualityAttribute;
        let mut config = Config::default();
        config.architecture.goals = vec![
            goal_item("Adversarial", Some(QualityAttribute::Security), None),
            goal_item("Flood", Some(QualityAttribute::Reliability), None),
        ];
        let hostile = breach(
            "m|bad`tick\n#h\u{2028}x\u{2029}y\u{0085}z\u{001b}w\0",
            4.5,
            1.5,
            "msg|pipe `code` <script>x</script> [a](b)\n## Forged\r\n- evil\u{2028}L\u{2029}P\u{0085}N\u{0007}\u{007f}",
        );
        let flood: Vec<_> = (0..100)
            .map(|i| breach(&format!("bm{i:03}"), 2.5, 1.5, &format!("exceeded {i}")))
            .collect();
        let assessments = vec![
            assessed_goal(
                &config.architecture.goals[0],
                GoalStatus::Findings,
                vec![hostile],
            ),
            assessed_goal(&config.architecture.goals[1], GoalStatus::Findings, flood),
        ];
        let doc = render_architecture_doc(&graph(), &report(), &config, None, &assessments);
        assert_safe_breach_doc(&doc);
    }

    #[test]
    fn goals_breach_rendering_scales_linearly_in_count_and_length() {
        use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};
        let (g, r) = (graph(), report());
        let (cfg_s, as_s) = scaling_case(8, 8, 32);
        let (cfg_l, as_l) = scaling_case(16, 16, 32);
        assert!(render_architecture_doc(&g, &r, &cfg_s, None, &as_s).contains("bm000"));
        let run = |c: &Config, a: &[GoalAssessment]| {
            drop(std::hint::black_box(render_architecture_doc(
                &g, &r, c, None, a,
            )))
        };
        let (small, large) = fastest_pair(3, || run(&cfg_s, &as_s), || run(&cfg_l, &as_l));
        assert!(small >= MIN_SMALL_SECS, "small {small}s");
        assert!(large / small < 8.0, "G*B ratio {:.2}x", large / small);

        let (cfg_ls, as_ls) = scaling_case(4, 4, 1_500);
        let (cfg_ll, as_ll) = scaling_case(4, 4, 3_000);
        let (s_len, l_len) = fastest_pair(3, || run(&cfg_ls, &as_ls), || run(&cfg_ll, &as_ll));
        assert!(s_len >= MIN_SMALL_SECS, "s_len {s_len}s");
        assert!(l_len / s_len < 3.5, "length ratio {:.2}x", l_len / s_len);
    }
}
