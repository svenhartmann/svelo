use std::collections::BTreeMap;

use svelo_core::{
    CustomRule, Edge, FindingKind, FitnessRuleKind, FitnessSeverity, Graph, LayerConfig, Node,
    NodeId, NodeKind, OnUnmeasured, Ref, Severity, StringOrList,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::fitness_deps::{NodeAttributes, check_fitness_dependency_rules, fitness_finding_id};

fn fixture_graph() -> Graph {
    let raw = include_str!("../../../fixtures/fitness-functions/02/graph.json");
    serde_json::from_str(raw).expect("parse fixture graph")
}

fn synthetic_graph(files: usize, edges_per_file: usize) -> Graph {
    let mut nodes = Vec::with_capacity(files);
    let mut edges = Vec::with_capacity(files * edges_per_file);
    for i in 0..files {
        let prefix = if i % 2 == 0 { "domain" } else { "infra" };
        nodes.push(Node {
            id: NodeId(i as u32),
            name: format!("{prefix}/f{i}.ts"),
            kind: NodeKind::File,
            parent: None,
            lang: Some("ts".into()),
        });
    }
    for i in 0..files {
        for step in 1..=edges_per_file {
            let to = (i + step) % files;
            edges.push(Edge {
                from: NodeId(i as u32),
                to: NodeId(to as u32),
                refs: vec![Ref {
                    file: format!("src/f{i}.ts"),
                    line: step as u32,
                    raw: format!("import f{to}"),
                }],
                count: Some(1),
            });
        }
    }
    Graph {
        schema_version: 1,
        root: "/perf".into(),
        nodes,
        edges,
        semantic: None,
        review_kpis: None,
    }
}

#[test]
fn forbid_dependency_supports_path_layer_owner_service_unless_and_caps_refs_at_ten() {
    let mut graph = fixture_graph();
    // Add 15 duplicate/distinct refs on edge domain/order.ts -> infra/db.ts
    graph.edges[1].refs = (1..=15)
        .map(|line| Ref {
            file: "src/domain/order.ts".into(),
            line: (line % 12) + 1,
            raw: format!("import {line}"),
        })
        .collect();
    let layers = vec![
        LayerConfig {
            name: "domain".into(),
            contains: vec!["domain/**".into()],
            ..LayerConfig::default()
        },
        LayerConfig {
            name: "infra".into(),
            contains: vec!["infra/**".into()],
            ..LayerConfig::default()
        },
    ];
    let mut owners = BTreeMap::new();
    owners.insert("domain/order.ts".into(), vec!["@team/core".into()]);
    owners.insert("infra/db.ts".into(), vec!["@team/platform".into()]);
    let mut services = BTreeMap::new();
    services.insert("infra/db.ts".into(), "payments-db".into());

    let attrs = NodeAttributes::build(&graph, &layers, Some(&owners), Some(&services)).unwrap();

    let rules = vec![
        CustomRule {
            id: "no-domain-to-infra".into(),
            kind: Some(FitnessRuleKind::ForbidDependency),
            from: Some(StringOrList::from(&["layer:domain"][..])),
            to: Some(StringOrList::from(&["service:payments-*"][..])),
            unless: Some(StringOrList::from(&["domain/legacy/** -> **"][..])),
            severity: FitnessSeverity::Error,
            message: "Domain must not reach payments infra".into(),
            ..CustomRule::default()
        },
        CustomRule {
            id: "owner-boundary".into(),
            kind: Some(FitnessRuleKind::ForbidDependency),
            from: Some(StringOrList::from(&["owner:@team/core"][..])),
            to: Some(StringOrList::from(&["owner:@team/platform"][..])),
            severity: FitnessSeverity::Warn,
            ..CustomRule::default()
        },
    ];

    let findings = check_fitness_dependency_rules(&graph, &attrs, &rules).unwrap();
    assert_eq!(findings.len(), 2, "{findings:?}");
    // First is Error, second is Warning.
    assert_eq!(findings[0].severity, Severity::Error);
    assert_eq!(findings[0].kind, FindingKind::FitnessRule);
    assert_eq!(
        findings[0].id,
        fitness_finding_id(
            "no-domain-to-infra",
            FitnessRuleKind::ForbidDependency,
            &["domain/order.ts", "infra/db.ts"]
        )
    );
    assert_eq!(
        findings[0].evidence.len(),
        10,
        "capped at 10 deduplicated refs"
    );
    assert_eq!(findings[1].severity, Severity::Warning);
    assert_eq!(findings[1].nodes, ["domain/order.ts", "infra/db.ts"]);
}

#[test]
fn allow_only_dependencies_permits_internal_and_rejects_outgoing_when_to_is_empty() {
    let graph = fixture_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let rule = CustomRule {
        id: "pure-domain".into(),
        kind: Some(FitnessRuleKind::AllowOnlyDependencies),
        from: Some(StringOrList::from(&["domain/**"][..])),
        to: Some(StringOrList(vec![])),
        unless: Some(StringOrList::from(&["domain/legacy/** -> infra/**"][..])),
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    };

    let findings = check_fitness_dependency_rules(&graph, &attrs, &[rule]).unwrap();
    // domain/order.ts -> domain/money.ts is internal (allowed);
    // domain/legacy/bridge.ts -> infra/db.ts is exempted by unless;
    // domain/order.ts -> infra/db.ts MUST violate.
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].nodes, ["domain/order.ts", "infra/db.ts"]);
}

#[test]
fn empty_scope_and_missing_codeowners_emit_honest_diagnostics() {
    let graph = fixture_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let rules = vec![
        CustomRule {
            id: "empty-from".into(),
            kind: Some(FitnessRuleKind::ForbidDependency),
            from: Some(StringOrList::from(&["does_not_exist/**"][..])),
            to: Some(StringOrList::from(&["infra/**"][..])),
            ..CustomRule::default()
        },
        CustomRule {
            id: "needs-owners".into(),
            kind: Some(FitnessRuleKind::ForbidDependency),
            from: Some(StringOrList::from(&["owner:@team/core"][..])),
            to: Some(StringOrList::from(&["infra/**"][..])),
            on_unmeasured: Some(OnUnmeasured::Fail),
            ..CustomRule::default()
        },
    ];

    let findings = check_fitness_dependency_rules(&graph, &attrs, &rules).unwrap();
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[0].id, "fitness-unmeasured:needs-owners:codeowners");
    assert_eq!(findings[0].severity, Severity::Error);
    assert_eq!(findings[1].id, "fitness-empty-scope:empty-from");
    assert_eq!(findings[1].severity, Severity::Info);
}

#[test]
fn output_is_byte_identical_under_reversed_nodes_edges_and_rules() {
    let graph = fixture_graph();
    let mut reversed = graph.clone();
    reversed.nodes.reverse();
    reversed.edges.reverse();
    for edge in &mut reversed.edges {
        edge.refs.reverse();
    }

    let rules = vec![
        CustomRule {
            id: "rule-a".into(),
            kind: Some(FitnessRuleKind::ForbidDependency),
            from: Some(StringOrList::from(&["domain/**"][..])),
            to: Some(StringOrList::from(&["infra/**"][..])),
            ..CustomRule::default()
        },
        CustomRule {
            id: "rule-b".into(),
            kind: Some(FitnessRuleKind::AllowOnlyDependencies),
            from: Some(StringOrList::from(&["modules/orders/**"][..])),
            to: Some(StringOrList::from(&["modules/billing/index.ts"][..])),
            ..CustomRule::default()
        },
    ];
    let mut rev_rules = rules.clone();
    rev_rules.reverse();

    let attrs1 = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let attrs2 = NodeAttributes::build(&reversed, &[], None, None).unwrap();
    let f1 = check_fitness_dependency_rules(&graph, &attrs1, &rules).unwrap();
    let f2 = check_fitness_dependency_rules(&reversed, &attrs2, &rev_rules).unwrap();

    assert_eq!(
        serde_json::to_string(&f1).unwrap(),
        serde_json::to_string(&f2).unwrap()
    );
    assert!(f1.len() >= 2);
}

#[test]
fn dependency_evaluation_scales_linearly_in_cpu_time() {
    let small_graph = synthetic_graph(600, 4);
    let large_graph = synthetic_graph(2400, 4);
    let rule = vec![CustomRule {
        id: "domain-no-infra".into(),
        kind: Some(FitnessRuleKind::ForbidDependency),
        from: Some(StringOrList::from(&["domain/**"][..])),
        to: Some(StringOrList::from(&["infra/**"][..])),
        ..CustomRule::default()
    }];

    let (small_s, large_s) = fastest_pair(
        3,
        || {
            let attrs = NodeAttributes::build(&small_graph, &[], None, None).unwrap();
            let res = check_fitness_dependency_rules(&small_graph, &attrs, &rule).unwrap();
            std::hint::black_box(res.len());
        },
        || {
            let attrs = NodeAttributes::build(&large_graph, &[], None, None).unwrap();
            let res = check_fitness_dependency_rules(&large_graph, &attrs, &rule).unwrap();
            std::hint::black_box(res.len());
        },
    );
    assert!(small_s >= MIN_SMALL_SECS, "small CPU {small_s}s");
    // 4x nodes & edges: O(V+E) should stay well below quadratic (16x); allow generous 9x margin.
    let ratio = large_s / small_s;
    assert!(
        ratio < 9.0,
        "expected linear scaling for 4x graph, got ratio {ratio:.2} (small={small_s:.4}s, large={large_s:.4}s)"
    );
}
