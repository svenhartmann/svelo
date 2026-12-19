use svelo_core::{
    CustomRule, Edge, FindingKind, FitnessRuleKind, FitnessSeverity, Graph, Node, NodeId, NodeKind,
    Ref, Severity, StringOrList,
};

use crate::fitness_deps::{NodeAttributes, fitness_finding_id};
use crate::fitness_encapsulation::check_fitness_encapsulation_rules;

fn fixture_graph() -> Graph {
    let raw = include_str!("../../../fixtures/fitness-functions/02/graph.json");
    serde_json::from_str(raw).expect("parse fixture graph")
}

#[test]
fn public_api_rule_allows_same_module_and_barrel_and_flags_private_imports() {
    let graph = fixture_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let rule = CustomRule {
        id: "module-barrels".into(),
        kind: Some(FitnessRuleKind::OnlyDependOnPublicApi),
        modules: Some(StringOrList::from(&["modules/*"][..])),
        // Omit public_api to exercise default polyglot globs (includes index.*).
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    };

    let findings = check_fitness_encapsulation_rules(&graph, &attrs, &[rule]).unwrap();
    // modules/orders/service.ts -> modules/billing/index.ts is allowed (public API).
    // modules/billing/index.ts -> modules/billing/internal/ledger.ts is allowed (same module).
    // modules/orders/service.ts -> modules/billing/internal/ledger.ts MUST violate.
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::FitnessRule);
    assert_eq!(
        findings[0].id,
        fitness_finding_id(
            "module-barrels",
            FitnessRuleKind::OnlyDependOnPublicApi,
            &[
                "modules/orders/service.ts",
                "modules/billing/internal/ledger.ts"
            ]
        )
    );
    assert_eq!(findings[0].evidence.len(), 1);
    assert_eq!(findings[0].evidence[0].line, 2);
}

#[test]
fn public_api_picks_deepest_matching_module_root_and_honors_unless() {
    let graph = Graph {
        schema_version: 1,
        root: "/nested".into(),
        nodes: vec![
            Node {
                id: NodeId(0),
                name: "modules/a/sub/x/index.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(1),
                name: "modules/a/sub/x/secret.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(2),
                name: "modules/a/caller.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
        ],
        edges: vec![
            // Same deepest module `modules/a/sub/x`: allowed.
            Edge {
                from: NodeId(0),
                to: NodeId(1),
                refs: vec![Ref {
                    file: "src/modules/a/sub/x/index.ts".into(),
                    line: 1,
                    raw: "import secret".into(),
                }],
                count: Some(1),
            },
            // Outer module `modules/a` reaching into nested module `modules/a/sub/x/secret.ts`: forbidden.
            Edge {
                from: NodeId(2),
                to: NodeId(1),
                refs: vec![Ref {
                    file: "src/modules/a/caller.ts".into(),
                    line: 5,
                    raw: "import secret".into(),
                }],
                count: Some(1),
            },
        ],
        semantic: None,
        review_kpis: None,
    };
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let rule = CustomRule {
        id: "deepest-root".into(),
        kind: Some(FitnessRuleKind::OnlyDependOnPublicApi),
        modules: Some(StringOrList::from(&["modules/*", "modules/*/sub/*"][..])),
        ..CustomRule::default()
    };

    let findings =
        check_fitness_encapsulation_rules(&graph, &attrs, std::slice::from_ref(&rule)).unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].nodes,
        ["modules/a/caller.ts", "modules/a/sub/x/secret.ts"]
    );

    let mut exempted = rule;
    exempted.unless = Some(StringOrList::from(
        &["modules/a/caller.ts -> modules/a/sub/x/secret.ts"][..],
    ));
    let none = check_fitness_encapsulation_rules(&graph, &attrs, &[exempted]).unwrap();
    assert!(none.is_empty(), "{none:?}");
}

#[test]
fn naming_convention_enforces_must_and_must_not_and_ignores_lookalike_dir() {
    let graph = fixture_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    // Lookalike check: `modules_extra/a.ts` must NOT match `modules/*`.
    let rules = vec![
        CustomRule {
            id: "modules-service-suffix".into(),
            kind: Some(FitnessRuleKind::NamingConvention),
            scope: Some(StringOrList::from(&["modules/*"][..])),
            must_match: Some(StringOrList::from(&["**/*index.ts", "**/*service.ts"][..])),
            must_not_match: Some(StringOrList::from(&["**/internal/**"][..])),
            severity: FitnessSeverity::Warn,
            ..CustomRule::default()
        },
        CustomRule {
            id: "empty-naming-scope".into(),
            kind: Some(FitnessRuleKind::NamingConvention),
            scope: Some(StringOrList::from(&["nonexistent/**"][..])),
            must_match: Some(StringOrList::from(&["**/*.ts"][..])),
            ..CustomRule::default()
        },
    ];

    let findings = check_fitness_encapsulation_rules(&graph, &attrs, &rules).unwrap();
    assert_eq!(findings.len(), 2, "{findings:?}");
    // Only `modules/billing/internal/ledger.ts` fails; `modules_extra/a.ts` is untouched!
    assert_eq!(findings[0].severity, Severity::Warning);
    assert_eq!(findings[0].nodes, ["modules/billing/internal/ledger.ts"]);
    assert_eq!(findings[1].id, "fitness-empty-scope:empty-naming-scope");
    assert_eq!(findings[1].severity, Severity::Info);
}

#[test]
fn encapsulation_rules_are_deterministic_across_reordered_inputs() {
    let graph = fixture_graph();
    let mut reversed = graph.clone();
    reversed.nodes.reverse();
    reversed.edges.reverse();

    let rules = vec![
        CustomRule {
            id: "barrels".into(),
            kind: Some(FitnessRuleKind::OnlyDependOnPublicApi),
            modules: Some(StringOrList::from(&["modules/*"][..])),
            ..CustomRule::default()
        },
        CustomRule {
            id: "naming".into(),
            kind: Some(FitnessRuleKind::NamingConvention),
            scope: Some(StringOrList::from(&["modules/*"][..])),
            must_not_match: Some(StringOrList::from(&["**/ledger.ts"][..])),
            ..CustomRule::default()
        },
    ];
    let mut rev_rules = rules.clone();
    rev_rules.reverse();

    let attrs1 = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let attrs2 = NodeAttributes::build(&reversed, &[], None, None).unwrap();
    let f1 = check_fitness_encapsulation_rules(&graph, &attrs1, &rules).unwrap();
    let f2 = check_fitness_encapsulation_rules(&reversed, &attrs2, &rev_rules).unwrap();

    assert_eq!(
        serde_json::to_string(&f1).unwrap(),
        serde_json::to_string(&f2).unwrap()
    );
    assert_eq!(f1.len(), 2);
}
