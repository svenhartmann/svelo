//! Fail-first unit tests for deterministic ADR-to-code drift evaluation (F3, Ticket 06).

use std::collections::BTreeMap;

use svelo_core::{
    AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrDriftSummary, AdrGuardAssessment,
    AdrGuardKind, AdrGuardStatus, ArchitectureDecision, Config, CustomRule, CypherRule,
    DependencyRule, Finding, FindingKind, FitnessRuleKind, FitnessSeverity, Graph, GraphBuilder,
    LayerConfig, Ref, Severity, StringOrList,
};

use crate::adr_drift::evaluate_adr_drift;
use crate::fitness_deps::{
    fitness_empty_scope_finding, fitness_finding_id, fitness_unmeasured_finding,
};
use crate::layers::{check_layer_pairs, check_layers};
use crate::rules::check_dependency_rules;

fn graph_with_edges(edges: &[(&str, &str)]) -> Graph {
    let mut builder = GraphBuilder::new();
    let mut ids = BTreeMap::new();
    for path in [
        "domain/order.ts",
        "domain_ext/helper.ts",
        "infra/db.ts",
        "app/service.ts",
        "ui/view.ts",
    ] {
        ids.insert(path, builder.ensure_path(path, Some("ts")));
    }
    for &(from, to) in edges {
        let from_id = *ids
            .entry(from)
            .or_insert_with(|| builder.ensure_path(from, Some("ts")));
        let to_id = *ids
            .entry(to)
            .or_insert_with(|| builder.ensure_path(to, Some("ts")));
        builder
            .edge(
                from_id,
                to_id,
                Ref {
                    file: from.to_string(),
                    line: 1,
                    raw: format!("import '{to}';"),
                },
            )
            .unwrap();
    }
    builder.build("/project".into())
}

fn layer(name: &str, contains: &str, may_depend_on: &[&str]) -> LayerConfig {
    LayerConfig {
        name: name.into(),
        contains: vec![contains.into()],
        may_depend_on: may_depend_on.iter().map(|s| (*s).into()).collect(),
        ..Default::default()
    }
}

fn forbid_custom(id: &str, from: &str, to: &str) -> CustomRule {
    CustomRule {
        id: id.into(),
        kind: Some(FitnessRuleKind::ForbidDependency),
        severity: FitnessSeverity::Error,
        from: Some(StringOrList::from(from)),
        to: Some(StringOrList::from(to)),
        ..Default::default()
    }
}

fn base_config() -> Config {
    let mut cfg = Config {
        layers: vec![
            layer("domain", "domain/**", &[]),
            layer("domain_ext", "domain_ext/**", &[]),
            layer("infra", "infra/**", &["domain"]),
            layer("app", "app/**", &["domain", "infra"]),
            layer("ui", "ui/**", &["app"]),
        ],
        dependency_rules: vec![
            DependencyRule {
                name: "no-ui-to-db".into(),
                from: vec!["ui/**".into()],
                to: vec!["infra/**".into()],
                severity: Severity::Error,
                message: "UI must not access infra".into(),
            },
            DependencyRule {
                name: "no-ui-to-db-legacy".into(),
                from: vec!["app/**".into()],
                to: vec!["infra/**".into()],
                severity: Severity::Warning,
                message: "Legacy app-to-infra prohibition".into(),
            },
        ],
        ..Default::default()
    };
    cfg.rules.custom = vec![
        forbid_custom("domain-no-infra", "domain/**", "infra/**"),
        forbid_custom("domain-no-infra-strict", "domain_ext/**", "infra/**"),
    ];
    cfg.rules.cypher = vec![
        CypherRule {
            id: "no-god-module".into(),
            severity: FitnessSeverity::Error,
            query: "MATCH (m:Module) RETURN m.name".into(),
            ..Default::default()
        },
        CypherRule {
            id: "no-god-module-v2".into(),
            severity: FitnessSeverity::Error,
            query: "MATCH (m:Module) RETURN m.name".into(),
            ..Default::default()
        },
    ];
    cfg
}

fn decision(id: &str, title: &str, status: &str, guards: &[&str]) -> ArchitectureDecision {
    ArchitectureDecision {
        id: id.into(),
        title: title.into(),
        status: status.into(),
        guards: guards.iter().map(|g| (*g).into()).collect(),
        ..Default::default()
    }
}

fn finding(id: &str, kind: FindingKind, severity: Severity, nodes: &[&str]) -> Finding {
    Finding {
        kind,
        id: id.into(),
        severity,
        message: None,
        evidence: vec![],
        nodes: nodes.iter().map(|n| (*n).into()).collect(),
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: vec![],
    }
}

#[test]
fn enforced_when_all_four_guard_kinds_exist_and_have_no_violations() {
    let config = base_config();
    let graph = graph_with_edges(&[("app/service.ts", "domain/order.ts")]);
    let decisions = vec![decision(
        "ADR-0001",
        "Strict boundaries",
        "accepted",
        &[
            "layer:domain",
            "dep:no-ui-to-db",
            "rule:domain-no-infra",
            "cypher:no-god-module",
        ],
    )];

    let report: AdrDriftReport = evaluate_adr_drift(&decisions, &config, &graph, &[]);

    assert_eq!(report.schema_version, 1);
    assert_eq!(
        report.summary,
        AdrDriftSummary {
            total: 1,
            enforced: 1,
            drifted: 0,
            paper_adr: 0,
            unmeasured: 0,
            superseded: 0,
        }
    );
    let item: &AdrAssessment = &report.decisions[0];
    assert_eq!(item.id, "ADR-0001");
    assert_eq!(item.title, "Strict boundaries");
    assert_eq!(item.decision_status, "accepted");
    assert_eq!(item.status, AdrDriftStatus::Enforced);
    assert_eq!(item.guards.len(), 4);
    let expected = [
        ("layer:domain", AdrGuardKind::Layer, "domain"),
        (
            "dep:no-ui-to-db",
            AdrGuardKind::DependencyRule,
            "no-ui-to-db",
        ),
        (
            "rule:domain-no-infra",
            AdrGuardKind::FitnessRule,
            "domain-no-infra",
        ),
        (
            "cypher:no-god-module",
            AdrGuardKind::CypherRule,
            "no-god-module",
        ),
    ];
    for (guard, (raw, kind, target)) in item.guards.iter().zip(expected) {
        let guard: &AdrGuardAssessment = guard;
        assert_eq!(guard.guard, raw);
        assert_eq!(guard.kind, kind);
        assert_eq!(guard.target, target);
        assert_eq!(guard.status, AdrGuardStatus::Enforced);
        assert!(guard.finding_ids.is_empty());
    }
}

#[test]
fn layer_guard_detects_check_layers_violation_and_isolates_lookalike_layers() {
    let config = base_config();
    let graph = graph_with_edges(&[("domain_ext/helper.ts", "infra/db.ts")]);
    let findings = check_layers(&graph, &config.layers).unwrap();
    assert_eq!(findings.len(), 1);

    let decisions = vec![
        decision("ADR-0001", "Domain purity", "accepted", &["layer:domain"]),
        decision(
            "ADR-0002",
            "Domain ext purity",
            "accepted",
            &["layer:domain_ext"],
        ),
        decision("ADR-0003", "UI isolation", "accepted", &["layer:ui"]),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Enforced
    );
    assert!(report.decisions[0].guards[0].finding_ids.is_empty());

    assert_eq!(report.decisions[1].status, AdrDriftStatus::Drifted);
    assert_eq!(
        report.decisions[1].guards[0].status,
        AdrGuardStatus::Violated
    );
    assert_eq!(
        report.decisions[1].guards[0].finding_ids,
        vec![findings[0].id.clone()]
    );

    assert_eq!(report.decisions[2].status, AdrDriftStatus::Enforced);
    assert_eq!(report.summary.enforced, 2);
    assert_eq!(report.summary.drifted, 1);
}

#[test]
fn layer_guard_detects_check_layer_pairs_violation_too() {
    let config = base_config();
    let graph = graph_with_edges(&[("domain/order.ts", "infra/db.ts")]);
    let findings = check_layer_pairs(&graph, &config.layers).unwrap();
    assert_eq!(findings.len(), 1);

    let decisions = vec![
        decision("ADR-0001", "Domain purity", "accepted", &["layer:domain"]),
        decision("ADR-0002", "UI isolation", "accepted", &["layer:ui"]),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Drifted);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Violated
    );
    assert_eq!(
        report.decisions[0].guards[0].finding_ids,
        vec![findings[0].id.clone()]
    );
    assert_eq!(report.decisions[1].status, AdrDriftStatus::Enforced);
}

#[test]
fn dep_guard_detects_violation_and_rejects_prefix_lookalike() {
    let config = base_config();
    let graph = graph_with_edges(&[("app/service.ts", "infra/db.ts")]);
    let findings = check_dependency_rules(&graph, &config.dependency_rules).unwrap();
    assert_eq!(findings.len(), 1);
    assert!(
        findings[0]
            .id
            .starts_with("dependency-rule:no-ui-to-db-legacy:")
    );

    let decisions = vec![
        decision("ADR-0010", "UI DB ban", "accepted", &["dep:no-ui-to-db"]),
        decision(
            "ADR-0011",
            "Legacy app DB ban",
            "accepted",
            &["dep:no-ui-to-db-legacy"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    assert_eq!(
        report.decisions[0].status,
        AdrDriftStatus::Enforced,
        "finding for no-ui-to-db-legacy must not drift dep:no-ui-to-db"
    );
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Enforced
    );

    assert_eq!(report.decisions[1].status, AdrDriftStatus::Drifted);
    assert_eq!(
        report.decisions[1].guards[0].status,
        AdrGuardStatus::Violated
    );
    assert_eq!(
        report.decisions[1].guards[0].finding_ids,
        vec![findings[0].id.clone()]
    );
}

#[test]
fn rule_guard_detects_fitness_violation_and_rejects_prefix_lookalike() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let strict_id = fitness_finding_id(
        "domain-no-infra-strict",
        FitnessRuleKind::ForbidDependency,
        &["domain_ext/helper.ts", "infra/db.ts"],
    );
    let findings = vec![
        finding(
            &strict_id,
            FindingKind::FitnessRule,
            Severity::Error,
            &["domain_ext/helper.ts", "infra/db.ts"],
        ),
        finding(
            "scc-1",
            FindingKind::Cycle,
            Severity::Error,
            &["domain/order.ts"],
        ),
    ];
    let decisions = vec![
        decision(
            "ADR-0020",
            "Domain rule",
            "accepted",
            &["rule:domain-no-infra"],
        ),
        decision(
            "ADR-0021",
            "Strict rule",
            "accepted",
            &["rule:domain-no-infra-strict"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Enforced
    );
    assert!(report.decisions[0].guards[0].finding_ids.is_empty());

    assert_eq!(report.decisions[1].status, AdrDriftStatus::Drifted);
    assert_eq!(
        report.decisions[1].guards[0].kind,
        AdrGuardKind::FitnessRule
    );
    assert_eq!(
        report.decisions[1].guards[0].status,
        AdrGuardStatus::Violated
    );
    assert_eq!(report.decisions[1].guards[0].finding_ids, vec![strict_id]);
}

#[test]
fn cypher_guard_detects_violation_and_rejects_prefix_lookalike() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let v2_finding = "fitness:no-god-module-v2:0123456789abcdef";
    let findings = vec![finding(
        v2_finding,
        FindingKind::FitnessRule,
        Severity::Error,
        &["app"],
    )];
    let decisions = vec![
        decision(
            "ADR-0030",
            "No god modules",
            "accepted",
            &["cypher:no-god-module"],
        ),
        decision(
            "ADR-0031",
            "No god modules v2",
            "accepted",
            &["cypher:no-god-module-v2"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Enforced
    );

    assert_eq!(report.decisions[1].status, AdrDriftStatus::Drifted);
    assert_eq!(report.decisions[1].guards[0].kind, AdrGuardKind::CypherRule);
    assert_eq!(
        report.decisions[1].guards[0].status,
        AdrGuardStatus::Violated
    );
    assert_eq!(
        report.decisions[1].guards[0].finding_ids,
        vec![v2_finding.to_string()]
    );
}

#[test]
fn unmeasured_cypher_and_custom_rules_yield_unmeasured_without_cross_matching() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let findings = vec![
        finding(
            "fitness-unmeasured:no-god-module-v2",
            FindingKind::FitnessRule,
            Severity::Info,
            &[],
        ),
        fitness_unmeasured_finding(
            "domain-no-infra",
            "compiler",
            Severity::Info,
            "compiler data missing".into(),
            vec![],
        ),
    ];
    let decisions = vec![
        decision(
            "ADR-0040",
            "Unmeasured Cypher v2",
            "accepted",
            &["layer:domain", "cypher:no-god-module-v2"],
        ),
        decision(
            "ADR-0041",
            "Measured Cypher v1",
            "accepted",
            &["cypher:no-god-module"],
        ),
        decision(
            "ADR-0042",
            "Unmeasured custom rule",
            "accepted",
            &["rule:domain-no-infra"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Enforced
    );
    assert_eq!(
        report.decisions[0].guards[1].status,
        AdrGuardStatus::Unmeasured
    );

    assert_eq!(
        report.decisions[1].status,
        AdrDriftStatus::Enforced,
        "fitness-unmeasured:no-god-module-v2 must not mark cypher:no-god-module unmeasured"
    );
    assert_eq!(report.decisions[2].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[2].guards[0].status,
        AdrGuardStatus::Unmeasured
    );
    assert_eq!(report.summary.unmeasured, 2);
    assert_eq!(report.summary.enforced, 1);
}

#[test]
fn paper_adr_when_active_decision_has_no_guards() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let decisions = vec![
        decision("ADR-0050", "Eventual consistency", "accepted", &[]),
        decision("ADR-0051", "Draft strategy", "proposed", &[]),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &[]);
    assert_eq!(report.summary.total, 2);
    assert_eq!(report.summary.paper_adr, 2);
    assert_eq!(report.decisions[0].status, AdrDriftStatus::PaperAdr);
    assert_eq!(report.decisions[1].status, AdrDriftStatus::PaperAdr);
    assert!(report.decisions[0].guards.is_empty());
}

#[test]
fn superseded_deprecated_and_rejected_adrs_never_trigger_paper_or_drift_alarms() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let decisions = vec![
        decision("ADR-0060", "Old choice", "superseded", &[]),
        decision("ADR-0061", "Legacy choice", "Deprecated", &[]),
        decision("ADR-0062", "Declined idea", "REJECTED", &[]),
        decision(
            "ADR-0063",
            "Replaced with broken guard",
            "Superseded by ADR-0099",
            &["layer:deleted-layer"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &[]);
    assert_eq!(
        report.summary,
        AdrDriftSummary {
            total: 4,
            enforced: 0,
            drifted: 0,
            paper_adr: 0,
            unmeasured: 0,
            superseded: 4,
        }
    );
    for item in &report.decisions {
        assert_eq!(item.status, AdrDriftStatus::Superseded, "{}", item.id);
    }
}

#[test]
fn missing_rule_for_unknown_targets_and_cross_kind_prefix_mismatch() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let decisions = vec![decision(
        "ADR-0070",
        "Unknown and cross-kind guards",
        "accepted",
        &[
            "layer:does-not-exist",
            "dep:does-not-exist",
            "rule:does-not-exist",
            "cypher:does-not-exist",
            "cypher:domain-no-infra",
            "rule:no-god-module",
            "dep:domain",
        ],
    )];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &[]);
    let item = &report.decisions[0];
    assert_eq!(item.status, AdrDriftStatus::Drifted);
    let expected_kinds = [
        AdrGuardKind::Layer,
        AdrGuardKind::DependencyRule,
        AdrGuardKind::FitnessRule,
        AdrGuardKind::CypherRule,
        AdrGuardKind::CypherRule,
        AdrGuardKind::FitnessRule,
        AdrGuardKind::DependencyRule,
    ];
    for (guard, expected_kind) in item.guards.iter().zip(expected_kinds) {
        assert_eq!(guard.kind, expected_kind, "{}", guard.guard);
        assert_eq!(guard.status, AdrGuardStatus::MissingRule, "{}", guard.guard);
    }
}

#[test]
fn invalid_guard_prefixes_and_empty_targets_mark_invalid_and_drifted() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let invalid_guards = [
        "",
        "   ",
        "domain",
        "unknown:domain",
        "layer:",
        "dep:   ",
        "rule:",
        "cypher:",
        "LAYER:domain",
    ];
    let decisions = vec![decision(
        "ADR-0080",
        "Malformed guards",
        "accepted",
        &invalid_guards,
    )];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &[]);
    let item = &report.decisions[0];
    assert_eq!(item.status, AdrDriftStatus::Drifted);
    assert_eq!(item.guards.len(), invalid_guards.len());
    for guard in &item.guards {
        assert_eq!(guard.kind, AdrGuardKind::Invalid, "{}", guard.guard);
        assert_eq!(guard.status, AdrGuardStatus::MissingRule, "{}", guard.guard);
    }
}

#[test]
fn precedence_drifted_beats_unmeasured_and_summary_counts_all_five_statuses() {
    let config = base_config();
    let graph = graph_with_edges(&[("domain_ext/helper.ts", "infra/db.ts")]);
    let mut findings = check_layers(&graph, &config.layers).unwrap();
    findings.push(finding(
        "fitness-unmeasured:no-god-module",
        FindingKind::FitnessRule,
        Severity::Info,
        &[],
    ));

    let decisions = vec![
        decision("ADR-1", "Enforced ADR", "accepted", &["layer:domain"]),
        decision(
            "ADR-2",
            "Violated beats unmeasured",
            "accepted",
            &["layer:domain", "cypher:no-god-module", "layer:domain_ext"],
        ),
        decision(
            "ADR-3",
            "MissingRule beats unmeasured",
            "accepted",
            &["cypher:no-god-module", "rule:missing-id"],
        ),
        decision("ADR-4", "Paper ADR", "accepted", &[]),
        decision(
            "ADR-5",
            "Unmeasured ADR",
            "accepted",
            &["layer:domain", "cypher:no-god-module"],
        ),
        decision("ADR-6", "Superseded ADR", "superseded", &[]),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    let report_again = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    assert_eq!(report, report_again, "evaluation must be deterministic");
    assert_eq!(
        report.summary,
        AdrDriftSummary {
            total: 6,
            enforced: 1,
            drifted: 2,
            paper_adr: 1,
            unmeasured: 1,
            superseded: 1,
        }
    );
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);
    assert_eq!(report.decisions[1].status, AdrDriftStatus::Drifted);
    assert_eq!(report.decisions[2].status, AdrDriftStatus::Drifted);
    assert_eq!(report.decisions[3].status, AdrDriftStatus::PaperAdr);
    assert_eq!(report.decisions[4].status, AdrDriftStatus::Unmeasured);
    assert_eq!(report.decisions[5].status, AdrDriftStatus::Superseded);
}

#[test]
fn finding_ids_per_guard_are_capped_with_exact_count_in_reason() {
    const CAP: usize = 50;
    const TOTAL: usize = 120;
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let mut findings: Vec<Finding> = (0..TOTAL)
        .flat_map(|i| {
            [
                finding(
                    &format!("dependency-rule:no-ui-to-db:{i:064x}"),
                    FindingKind::DependencyRule,
                    Severity::Error,
                    &["ui/view.ts", "infra/db.ts"],
                ),
                finding(
                    &format!("fitness-unmeasured:domain-no-infra:detail-{i:04}"),
                    FindingKind::FitnessRule,
                    Severity::Info,
                    &[],
                ),
            ]
        })
        .collect();
    findings.extend((0..CAP).map(|i| {
        finding(
            &format!("fitness:no-god-module:{i:064x}"),
            FindingKind::FitnessRule,
            Severity::Error,
            &["app/service.ts"],
        )
    }));
    let guards = [
        "dep:no-ui-to-db",
        "dep:no-ui-to-db",
        "rule:domain-no-infra",
        "cypher:no-god-module",
    ];
    let decisions: Vec<_> = (0..10)
        .map(|i| decision(&format!("ADR-{i:04}"), "High volume", "accepted", &guards))
        .collect();

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);
    let expected_dep: Vec<_> = (0..CAP)
        .map(|i| format!("dependency-rule:no-ui-to-db:{i:064x}"))
        .collect();
    let expected_unmeasured: Vec<_> = (0..CAP)
        .map(|i| format!("fitness-unmeasured:domain-no-infra:detail-{i:04}"))
        .collect();

    for item in &report.decisions {
        assert_eq!(item.status, AdrDriftStatus::Drifted);
        for g in [&item.guards[0], &item.guards[1]] {
            assert_eq!(g.status, AdrGuardStatus::Violated);
            assert_eq!(g.finding_ids.len(), CAP);
            assert_eq!(g.finding_ids, expected_dep);
            assert!(g.reason.as_deref().unwrap_or("").contains("120"));
        }
        assert_eq!(item.guards[2].status, AdrGuardStatus::Unmeasured);
        assert_eq!(item.guards[2].finding_ids.len(), CAP);
        assert_eq!(item.guards[2].finding_ids, expected_unmeasured);
        assert!(
            item.guards[2]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("120")
        );
        assert_eq!(item.guards[3].finding_ids.len(), CAP);
        assert_eq!(
            item.guards[3].reason.as_deref(),
            Some("50 violation finding(s) matched")
        );
    }
}

#[test]
fn empty_scope_fitness_finding_marks_guard_unmeasured_with_reason_and_ignores_lookalike() {
    let config = base_config();
    let graph = graph_with_edges(&[]);
    let findings = vec![
        fitness_empty_scope_finding("domain-no-infra-strict", "from matched 0 nodes"),
        fitness_empty_scope_finding("no-god-module-v2", "query matched 0 nodes"),
    ];
    let decisions = vec![
        decision(
            "ADR-0100",
            "Strict rule with empty scope",
            "accepted",
            &["rule:domain-no-infra-strict"],
        ),
        decision(
            "ADR-0101",
            "Prefix lookalike custom rule",
            "accepted",
            &["rule:domain-no-infra"],
        ),
        decision(
            "ADR-0102",
            "Cypher rule with empty scope",
            "accepted",
            &["cypher:no-god-module-v2"],
        ),
        decision(
            "ADR-0103",
            "Prefix lookalike cypher rule",
            "accepted",
            &["cypher:no-god-module"],
        ),
        decision(
            "ADR-0104",
            "Mixed enforced and empty-scope guards",
            "accepted",
            &["layer:domain", "rule:domain-no-infra-strict"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &findings);

    assert_eq!(report.decisions[0].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Unmeasured
    );
    assert_eq!(
        report.decisions[0].guards[0].finding_ids,
        vec!["fitness-empty-scope:domain-no-infra-strict".to_string()]
    );
    assert!(
        report.decisions[0].guards[0]
            .reason
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty()),
        "empty-scope guard must include a non-empty reason"
    );

    assert_eq!(
        report.decisions[1].status,
        AdrDriftStatus::Enforced,
        "fitness-empty-scope:domain-no-infra-strict must not mark rule:domain-no-infra unmeasured"
    );
    assert_eq!(
        report.decisions[1].guards[0].status,
        AdrGuardStatus::Enforced
    );
    assert!(report.decisions[1].guards[0].finding_ids.is_empty());

    assert_eq!(report.decisions[2].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[2].guards[0].status,
        AdrGuardStatus::Unmeasured
    );
    assert_eq!(
        report.decisions[2].guards[0].finding_ids,
        vec!["fitness-empty-scope:no-god-module-v2".to_string()]
    );
    assert!(
        report.decisions[2].guards[0]
            .reason
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
    );

    assert_eq!(
        report.decisions[3].status,
        AdrDriftStatus::Enforced,
        "fitness-empty-scope:no-god-module-v2 must not mark cypher:no-god-module unmeasured"
    );
    assert_eq!(report.decisions[4].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[4].guards[0].status,
        AdrGuardStatus::Enforced
    );
    assert_eq!(
        report.decisions[4].guards[1].status,
        AdrGuardStatus::Unmeasured
    );
    assert_eq!(report.summary.unmeasured, 3);
    assert_eq!(report.summary.enforced, 2);
}

#[test]
fn layer_guard_with_empty_contains_scope_is_unmeasured_with_reason() {
    let mut config = base_config();
    config.layers.push(layer("ghost", "ghost/**", &[]));
    config.layers.push(LayerConfig {
        name: "empty_globs".into(),
        contains: vec![],
        may_depend_on: vec![],
        ..Default::default()
    });
    config.layers.push(LayerConfig {
        name: "multi_glob".into(),
        contains: vec!["ghost/**".into(), "extra/**".into()],
        may_depend_on: vec![],
        ..Default::default()
    });
    let graph = graph_with_edges(&[
        ("ghost_other/mod.ts", "domain/order.ts"),
        ("extra/mod.ts", "domain/order.ts"),
    ]);
    let decisions = vec![
        decision("ADR-0110", "Ghost layer", "accepted", &["layer:ghost"]),
        decision(
            "ADR-0111",
            "Layer without globs",
            "accepted",
            &["layer:empty_globs"],
        ),
        decision("ADR-0112", "Populated layer", "accepted", &["layer:domain"]),
        decision(
            "ADR-0113",
            "Second glob matches",
            "accepted",
            &["layer:multi_glob"],
        ),
        decision(
            "ADR-0114",
            "Mixed enforced and empty layer",
            "accepted",
            &["layer:domain", "layer:ghost"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &[]);

    assert_eq!(report.decisions[0].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Unmeasured
    );
    assert!(
        report.decisions[0].guards[0]
            .reason
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty()),
        "empty layer guard must include a non-empty reason"
    );

    assert_eq!(report.decisions[1].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[1].guards[0].status,
        AdrGuardStatus::Unmeasured
    );
    assert!(
        report.decisions[1].guards[0]
            .reason
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
    );

    assert_eq!(report.decisions[2].status, AdrDriftStatus::Enforced);
    assert_eq!(report.decisions[3].status, AdrDriftStatus::Enforced);
    assert_eq!(report.decisions[4].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[4].guards[0].status,
        AdrGuardStatus::Enforced
    );
    assert_eq!(
        report.decisions[4].guards[1].status,
        AdrGuardStatus::Unmeasured
    );
}

#[test]
fn dep_guard_with_empty_from_is_unmeasured_while_empty_to_remains_enforced() {
    let mut config = base_config();
    config.dependency_rules.extend([
        DependencyRule {
            name: "no-ghost-to-infra".into(),
            from: vec!["ghost/**".into()],
            to: vec!["infra/**".into()],
            severity: Severity::Error,
            message: "Ghost must not access infra".into(),
        },
        DependencyRule {
            name: "no-ui-to-ghost".into(),
            from: vec!["ui/**".into()],
            to: vec!["ghost_db/**".into()],
            severity: Severity::Error,
            message: "UI must not access forbidden future DB".into(),
        },
        DependencyRule {
            name: "no-ghost-to-ghost".into(),
            from: vec!["ghost/**".into()],
            to: vec!["ghost_db/**".into()],
            severity: Severity::Error,
            message: "Neither side exists".into(),
        },
    ]);
    let graph = graph_with_edges(&[("ghost_other/mod.ts", "domain/order.ts")]);
    let decisions = vec![
        decision(
            "ADR-0120",
            "Missing from scope",
            "accepted",
            &["dep:no-ghost-to-infra"],
        ),
        decision(
            "ADR-0121",
            "Forbidden target not yet present",
            "accepted",
            &["dep:no-ui-to-ghost"],
        ),
        decision(
            "ADR-0122",
            "Both sides missing",
            "accepted",
            &["dep:no-ghost-to-ghost"],
        ),
        decision(
            "ADR-0123",
            "Mixed valid and empty-from dep",
            "accepted",
            &["dep:no-ui-to-ghost", "dep:no-ghost-to-infra"],
        ),
    ];

    let report = evaluate_adr_drift(&decisions, &config, &graph, &[]);

    assert_eq!(report.decisions[0].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[0].guards[0].status,
        AdrGuardStatus::Unmeasured
    );
    assert!(
        report.decisions[0].guards[0]
            .reason
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty()),
        "dep guard with empty from must include a non-empty reason"
    );

    assert_eq!(
        report.decisions[1].status,
        AdrDriftStatus::Enforced,
        "dep guard whose `to` matches zero nodes must remain valid/enforced"
    );
    assert_eq!(
        report.decisions[1].guards[0].status,
        AdrGuardStatus::Enforced
    );

    assert_eq!(report.decisions[2].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[2].guards[0].status,
        AdrGuardStatus::Unmeasured
    );
    assert!(
        report.decisions[2].guards[0]
            .reason
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
    );

    assert_eq!(report.decisions[3].status, AdrDriftStatus::Unmeasured);
    assert_eq!(
        report.decisions[3].guards[0].status,
        AdrGuardStatus::Enforced
    );
    assert_eq!(
        report.decisions[3].guards[1].status,
        AdrGuardStatus::Unmeasured
    );
}
