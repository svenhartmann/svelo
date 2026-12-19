use std::collections::BTreeMap;
use std::path::Path;

use svelo_analysis::{NodeAttributes, fitness_finding_id};
use svelo_core::{
    CustomRule, FindingKind, FitnessRuleKind, FitnessSeverity, Graph, Node, NodeId, NodeKind,
    OnUnmeasured, Severity, StringOrList,
};

use crate::fitness_ownership::{OwnershipEvalContext, evaluate_ownership_rules_with};
use crate::ownership::{OwnerAssignment, OwnershipReport, OwnershipStatus};

fn sample_graph() -> Graph {
    Graph {
        schema_version: 1,
        root: "/own".into(),
        nodes: vec![
            Node {
                id: NodeId(0),
                name: "services/billing/pay.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(1),
                name: "services/billing/orphan.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(2),
                name: "services/legacy/old.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
        ],
        edges: vec![],
        semantic: None,
        review_kpis: None,
    }
}

fn unavailable_report() -> OwnershipReport {
    OwnershipReport {
        status: OwnershipStatus::Unavailable,
        codeowners_path: None,
        complete: false,
        total_files: 3,
        mapped_files: 3,
        owned_files: 0,
        unowned_files: 3,
        cross_owner_dependencies: 0,
        assignments: vec![],
        dependencies: vec![],
        findings: vec![],
        warnings: vec![],
    }
}

#[test]
fn require_owner_reports_unavailable_codeowners_honestly_per_on_unmeasured() {
    let graph = sample_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let paths = BTreeMap::new();
    let ctx = OwnershipEvalContext {
        root: Path::new("."),
        graph: &graph,
        attrs: &attrs,
        source_paths: &paths,
    };

    let rules = vec![
        CustomRule {
            id: "own-report".into(),
            kind: Some(FitnessRuleKind::RequireOwner),
            on_unmeasured: Some(OnUnmeasured::Report),
            ..CustomRule::default()
        },
        CustomRule {
            id: "own-fail".into(),
            kind: Some(FitnessRuleKind::RequireOwner),
            on_unmeasured: Some(OnUnmeasured::Fail),
            ..CustomRule::default()
        },
    ];

    let mut loads = 0usize;
    let findings = evaluate_ownership_rules_with(&ctx, &rules, || {
        loads += 1;
        Ok(unavailable_report())
    })
    .unwrap();

    assert_eq!(loads, 1, "ownership analysis must run lazily at most once");
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[0].id, "fitness-unmeasured:own-fail:codeowners");
    assert_eq!(findings[0].severity, Severity::Error);
    assert_eq!(findings[1].id, "fitness-unmeasured:own-report:codeowners");
    assert_eq!(findings[1].severity, Severity::Info);
}

#[test]
fn require_owner_flags_unowned_files_in_scope_honors_unless_and_detects_empty_scope() {
    let graph = sample_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let paths = BTreeMap::from([(
        "services/billing/orphan.ts".into(),
        "src/services/billing/orphan.ts".into(),
    )]);
    let ctx = OwnershipEvalContext {
        root: Path::new("."),
        graph: &graph,
        attrs: &attrs,
        source_paths: &paths,
    };

    let report = OwnershipReport {
        status: OwnershipStatus::Available,
        codeowners_path: Some(".github/CODEOWNERS".into()),
        complete: true,
        total_files: 3,
        mapped_files: 3,
        owned_files: 1,
        unowned_files: 2,
        cross_owner_dependencies: 0,
        assignments: vec![
            OwnerAssignment {
                node_id: NodeId(0),
                name: "services/billing/pay.ts".into(),
                path: Some("src/services/billing/pay.ts".into()),
                owners: vec!["@org/billing".into()],
                rule_line: Some(1),
            },
            OwnerAssignment {
                node_id: NodeId(1),
                name: "services/billing/orphan.ts".into(),
                path: Some("src/services/billing/orphan.ts".into()),
                owners: vec![],
                rule_line: None,
            },
            OwnerAssignment {
                node_id: NodeId(2),
                name: "services/legacy/old.ts".into(),
                path: Some("src/services/legacy/old.ts".into()),
                owners: vec![],
                rule_line: None,
            },
        ],
        dependencies: vec![],
        findings: vec![],
        warnings: vec![],
    };

    let rules = vec![
        CustomRule {
            id: "services-owner".into(),
            kind: Some(FitnessRuleKind::RequireOwner),
            scope: Some(StringOrList::from(&["services/**"][..])),
            unless: Some(StringOrList::from(&["services/legacy/**"][..])),
            severity: FitnessSeverity::Warn,
            ..CustomRule::default()
        },
        CustomRule {
            id: "empty-owner-scope".into(),
            kind: Some(FitnessRuleKind::RequireOwner),
            scope: Some(StringOrList::from(&["nonexistent/**"][..])),
            ..CustomRule::default()
        },
    ];

    let findings = evaluate_ownership_rules_with(&ctx, &rules, || Ok(report.clone())).unwrap();
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::FitnessRule);
    assert_eq!(findings[0].severity, Severity::Warning);
    assert_eq!(
        findings[0].id,
        fitness_finding_id(
            "services-owner",
            FitnessRuleKind::RequireOwner,
            &["services/billing/orphan.ts"]
        )
    );
    assert_eq!(
        findings[0].evidence[0].file,
        "src/services/billing/orphan.ts"
    );
    assert_eq!(findings[1].id, "fitness-empty-scope:empty-owner-scope");
    assert_eq!(findings[1].severity, Severity::Info);
}

#[test]
fn ownership_loader_is_never_called_when_no_require_owner_rule_is_active() {
    let graph = sample_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let paths = BTreeMap::new();
    let ctx = OwnershipEvalContext {
        root: Path::new("."),
        graph: &graph,
        attrs: &attrs,
        source_paths: &paths,
    };
    let non_owner = CustomRule {
        id: "dep-only".into(),
        kind: Some(FitnessRuleKind::ForbidDependency),
        ..CustomRule::default()
    };
    let mut called = false;
    let res = evaluate_ownership_rules_with(&ctx, &[non_owner], || {
        called = true;
        Ok(unavailable_report())
    })
    .unwrap();
    assert!(res.is_empty());
    assert!(!called);
}
