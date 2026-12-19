//! Unit tests for pre-implementation plan validation (`validate_plan`).

use archguard_core::{
    ArchguardError, Cut, DenyCycles, DependencyRule, Edge, Graph, LayerConfig, LayerOrigin, Node,
    NodeId, NodeKind, Ref, ReviewConfig, Severity,
};

use crate::plan_validation::{
    PlanFindingKind, PlanRules, PlanStatus, PlanValidation, validate_plan,
};
use crate::simulate::SimOp;

fn build(nodes: &[(&str, NodeKind, Option<&str>)], edges: &[(&str, &str)]) -> Graph {
    let id_of = |name: &str| -> NodeId {
        NodeId(
            nodes
                .iter()
                .position(|(n, _, _)| *n == name)
                .expect("test: edge endpoint must be listed") as u32,
        )
    };
    Graph {
        review_kpis: None,
        semantic: None,
        schema_version: 1,
        root: "/abs".to_string(),
        nodes: nodes
            .iter()
            .enumerate()
            .map(|(i, (name, kind, parent))| Node {
                id: NodeId(i as u32),
                name: (*name).to_string(),
                kind: *kind,
                parent: parent.map(id_of),
                lang: None,
            })
            .collect(),
        edges: edges
            .iter()
            .map(|(from, to)| Edge {
                from: id_of(from),
                to: id_of(to),
                refs: vec![Ref {
                    file: (*from).to_string(),
                    line: 1,
                    raw: format!("import {to}"),
                }],
                count: Some(1),
            })
            .collect(),
    }
}

fn layered_project() -> (Graph, Vec<LayerConfig>) {
    let g = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/billing", NodeKind::Module, Some("app")),
            ("app/billing/a.ts", NodeKind::File, Some("app/billing")),
            ("app/billing/b.ts", NodeKind::File, Some("app/billing")),
            ("domain", NodeKind::Module, None),
            ("domain/money", NodeKind::Module, Some("domain")),
            ("domain/money/m.ts", NodeKind::File, Some("domain/money")),
            ("core", NodeKind::Module, None),
            ("core/base", NodeKind::Module, Some("core")),
            ("core/base/c.ts", NodeKind::File, Some("core/base")),
        ],
        &[
            ("app/billing/a.ts", "domain/money/m.ts"),
            ("domain/money/m.ts", "core/base/c.ts"),
        ],
    );
    let layers = vec![
        LayerConfig {
            name: "app".into(),
            contains: vec!["app/**".into()],
            may_depend_on: vec!["domain".into()],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "domain".into(),
            contains: vec!["domain/**".into()],
            may_depend_on: vec!["core".into()],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "core".into(),
            contains: vec!["core/**".into()],
            may_depend_on: vec![],
            origin: LayerOrigin::Declared,
        },
    ];
    (g, layers)
}

#[test]
fn allowed_add_node_and_add_edge_passes() {
    let (g, layers) = layered_project();
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![
        SimOp::AddNode {
            node: "app/checkout/cart.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "app/checkout/cart.ts".into(),
            to: "domain/money/m.ts".into(),
        },
    ];
    let result = validate_plan(
        &g,
        &cut,
        &ops,
        &layers,
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .expect("valid plan");

    assert_eq!(result.status, PlanStatus::Pass);
    assert!(result.introduced_findings.is_empty());
    assert!(result.resolved_findings.is_empty());
    assert_eq!(result.scc_count_before, 0);
    assert_eq!(result.scc_count_after, 0);
    assert!(result.acd_before > 0.0);
    assert!(result.acd_after > 0.0);
    assert!(result.review_gates.breached_gates.is_empty());

    let json = serde_json::to_string(&result).expect("serialize");
    let back: PlanValidation = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back, result);
}

#[test]
fn forbidden_layer_edge_fails_and_derived_layer_stays_info() {
    let (g, layers) = layered_project();
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![
        SimOp::AddNode {
            node: "core/base/bad.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "core/base/bad.ts".into(),
            to: "app/billing/a.ts".into(),
        },
    ];
    let result = validate_plan(
        &g,
        &cut,
        &ops,
        &layers,
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .expect("valid plan");

    assert_eq!(result.status, PlanStatus::Fail);
    assert!(result.introduced_findings.iter().any(|f| {
        f.kind == PlanFindingKind::LayerViolation
            && f.severity == Severity::Error
            && f.message.contains("core")
            && f.message.contains("app")
    }));

    // Derived layer violation is Info and does not fail the plan.
    let mut derived_layers = layers;
    derived_layers[2].origin = LayerOrigin::Derived;
    let derived_res = validate_plan(
        &g,
        &cut,
        &ops,
        &derived_layers,
        &PlanRules {
            deny_cycles: DenyCycles::Off,
            dependency_rules: &[],
        },
        &ReviewConfig::default(),
    )
    .expect("derived plan");
    assert_eq!(derived_res.status, PlanStatus::Pass);
    assert!(
        derived_res
            .introduced_findings
            .iter()
            .any(|f| { f.kind == PlanFindingKind::LayerViolation && f.severity == Severity::Info })
    );
}

#[test]
fn layer_violation_diff_survives_renumbering() {
    let (mut two_viol, layers) = layered_project();
    two_viol.edges.push(Edge {
        from: NodeId(6), // domain/money/m.ts
        to: NodeId(2),   // app/billing/a.ts
        refs: vec![],
        count: Some(1),
    });
    two_viol.edges.push(Edge {
        from: NodeId(9), // core/base/c.ts
        to: NodeId(2),   // app/billing/a.ts
        refs: vec![],
        count: Some(1),
    });
    let fix = validate_plan(
        &two_viol,
        &Cut::at_depth(&two_viol, 1),
        &[SimOp::CutEdge {
            from: "domain/money".into(),
            to: "app/billing".into(),
        }],
        &layers,
        &PlanRules {
            deny_cycles: DenyCycles::Off,
            dependency_rules: &[],
        },
        &ReviewConfig::default(),
    )
    .expect("fix plan");
    assert_eq!(fix.status, PlanStatus::Pass);
    assert!(
        fix.introduced_findings
            .iter()
            .all(|f| f.kind != PlanFindingKind::LayerViolation)
    );
    assert_eq!(
        fix.resolved_findings
            .iter()
            .filter(|f| f.kind == PlanFindingKind::LayerViolation)
            .count(),
        1
    );
}

#[test]
fn new_module_cycle_respects_deny_cycles_scope() {
    let (g, _) = layered_project();
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![SimOp::AddEdge {
        from: "domain/money/m.ts".into(),
        to: "app/billing/a.ts".into(),
    }];

    for scope in [DenyCycles::Module, DenyCycles::File] {
        let res = validate_plan(
            &g,
            &cut,
            &ops,
            &[],
            &PlanRules {
                deny_cycles: scope,
                dependency_rules: &[],
            },
            &ReviewConfig::default(),
        )
        .expect("plan");
        assert_eq!(res.status, PlanStatus::Fail, "scope={scope:?}");
        assert_eq!(res.scc_count_before, 0);
        assert_eq!(res.scc_count_after, 1);
        assert!(res.introduced_findings.iter().any(|f| {
            f.kind == PlanFindingKind::ModuleCycle
                && f.severity == Severity::Error
                && f.nodes == vec!["app/billing", "domain/money"]
        }));
    }

    let off = validate_plan(
        &g,
        &cut,
        &ops,
        &[],
        &PlanRules {
            deny_cycles: DenyCycles::Off,
            dependency_rules: &[],
        },
        &ReviewConfig::default(),
    )
    .expect("off plan");
    assert_eq!(off.status, PlanStatus::Pass);
    assert!(
        off.introduced_findings
            .iter()
            .any(|f| { f.kind == PlanFindingKind::ModuleCycle && f.severity == Severity::Warning })
    );
}

#[test]
fn file_cycle_inside_same_module_fails_only_under_file_scope() {
    let (mut g, layers) = layered_project();
    g.edges.push(Edge {
        from: NodeId(2), // app/billing/a.ts
        to: NodeId(3),   // app/billing/b.ts
        refs: vec![],
        count: Some(1),
    });
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![SimOp::AddEdge {
        from: "app/billing/b.ts".into(),
        to: "app/billing/a.ts".into(),
    }];

    let file_res = validate_plan(
        &g,
        &cut,
        &ops,
        &layers,
        &PlanRules {
            deny_cycles: DenyCycles::File,
            dependency_rules: &[],
        },
        &ReviewConfig::default(),
    )
    .expect("file scope");
    assert_eq!(file_res.status, PlanStatus::Fail);
    assert_eq!(file_res.introduced_findings.len(), 1);
    assert_eq!(
        file_res.introduced_findings[0].kind,
        PlanFindingKind::FileCycle
    );
    assert_eq!(file_res.introduced_findings[0].severity, Severity::Error);
    assert_eq!(
        file_res.introduced_findings[0].nodes,
        vec!["app/billing/a.ts", "app/billing/b.ts"]
    );

    for scope in [DenyCycles::Module, DenyCycles::Off] {
        let mod_res = validate_plan(
            &g,
            &cut,
            &ops,
            &layers,
            &PlanRules {
                deny_cycles: scope,
                dependency_rules: &[],
            },
            &ReviewConfig::default(),
        )
        .expect("non-file scope");
        assert_eq!(mod_res.status, PlanStatus::Pass, "scope={scope:?}");
        assert!(mod_res.introduced_findings.is_empty());
    }
}

#[test]
fn dependency_rule_violation_fails_and_respects_severity() {
    let (g, _) = layered_project();
    let cut = Cut::at_depth(&g, 1);
    let error_rule = DependencyRule {
        name: "billing-no-core".into(),
        from: vec!["app/billing/**".into()],
        to: vec!["core/**".into()],
        severity: Severity::Error,
        message: "Use domain facade.".into(),
    };
    let ops = vec![SimOp::AddEdge {
        from: "app/billing/b.ts".into(),
        to: "core/base/c.ts".into(),
    }];
    let res = validate_plan(
        &g,
        &cut,
        &ops,
        &[],
        &PlanRules {
            deny_cycles: DenyCycles::Module,
            dependency_rules: std::slice::from_ref(&error_rule),
        },
        &ReviewConfig::default(),
    )
    .expect("dep rule plan");
    assert_eq!(res.status, PlanStatus::Fail);
    assert_eq!(res.introduced_findings.len(), 1);
    assert_eq!(
        res.introduced_findings[0].kind,
        PlanFindingKind::DependencyRule
    );
    assert_eq!(res.introduced_findings[0].severity, Severity::Error);
    assert!(
        res.introduced_findings[0]
            .message
            .contains("Use domain facade.")
    );

    let mut warn_rule = error_rule;
    warn_rule.severity = Severity::Warning;
    let warn_res = validate_plan(
        &g,
        &cut,
        &ops,
        &[],
        &PlanRules {
            deny_cycles: DenyCycles::Module,
            dependency_rules: &[warn_rule],
        },
        &ReviewConfig::default(),
    )
    .expect("warn dep rule plan");
    assert_eq!(warn_res.status, PlanStatus::Pass);
    assert_eq!(warn_res.introduced_findings.len(), 1);
    assert_eq!(warn_res.introduced_findings[0].severity, Severity::Warning);
}

#[test]
fn max_sdp_violations_gate_breach_boundary_and_unconfigured() {
    // core: fan_in 3, fan_out 0 (I=0.0); util: fan_in 0, fan_out 3 (I=1.0).
    // Adding core -> util makes I(core)=0.25 < I(util)=0.75 => 1 SDP violation.
    let g = build(
        &[
            ("core", NodeKind::File, None),
            ("util", NodeKind::File, None),
            ("c1", NodeKind::File, None),
            ("c2", NodeKind::File, None),
            ("c3", NodeKind::File, None),
            ("u1", NodeKind::File, None),
            ("u2", NodeKind::File, None),
            ("u3", NodeKind::File, None),
        ],
        &[
            ("c1", "core"),
            ("c2", "core"),
            ("c3", "core"),
            ("util", "u1"),
            ("util", "u2"),
            ("util", "u3"),
        ],
    );
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::AddEdge {
        from: "core".into(),
        to: "util".into(),
    }];

    let strict = ReviewConfig {
        max_sdp_violations: Some(0),
        ..Default::default()
    };
    let fail = validate_plan(&g, &cut, &ops, &[], &PlanRules::default(), &strict).unwrap();
    assert_eq!(fail.status, PlanStatus::Fail);
    assert_eq!(fail.review_gates.sdp_violations_before, 0);
    assert_eq!(fail.review_gates.sdp_violations_after, 1);
    assert_eq!(fail.review_gates.max_sdp_violations, Some(0));
    assert_eq!(fail.review_gates.breached_gates, vec!["max_sdp_violations"]);

    let exact = ReviewConfig {
        max_sdp_violations: Some(1),
        ..Default::default()
    };
    let pass_exact = validate_plan(&g, &cut, &ops, &[], &PlanRules::default(), &exact).unwrap();
    assert_eq!(pass_exact.status, PlanStatus::Pass);
    assert!(pass_exact.review_gates.breached_gates.is_empty());

    let off = validate_plan(
        &g,
        &cut,
        &ops,
        &[],
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .unwrap();
    assert_eq!(off.status, PlanStatus::Pass);
    assert_eq!(off.review_gates.sdp_violations_after, 1);
    assert!(off.review_gates.breached_gates.is_empty());
}

#[test]
fn max_tangledness_gate_breach_boundary_and_unconfigured() {
    let g = build(
        &[
            ("a", NodeKind::File, None),
            ("b", NodeKind::File, None),
            ("c", NodeKind::File, None),
            ("d", NodeKind::File, None),
        ],
        &[("a", "b")],
    );
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::AddEdge {
        from: "b".into(),
        to: "a".into(),
    }];
    let rules = PlanRules {
        deny_cycles: DenyCycles::Off,
        dependency_rules: &[],
    };

    let breach = ReviewConfig {
        max_tangledness: Some(0.4),
        ..Default::default()
    };
    let fail = validate_plan(&g, &cut, &ops, &[], &rules, &breach).unwrap();
    assert_eq!(fail.status, PlanStatus::Fail);
    assert!((fail.review_gates.tangledness_before - 0.0).abs() < 1e-12);
    assert!((fail.review_gates.tangledness_after - 0.5).abs() < 1e-12);
    assert_eq!(fail.review_gates.max_tangledness, Some(0.4));
    assert_eq!(fail.review_gates.breached_gates, vec!["max_tangledness"]);

    let exact = ReviewConfig {
        max_tangledness: Some(0.5),
        ..Default::default()
    };
    let pass_exact = validate_plan(&g, &cut, &ops, &[], &rules, &exact).unwrap();
    assert_eq!(pass_exact.status, PlanStatus::Pass);
    assert!(pass_exact.review_gates.breached_gates.is_empty());

    let off = validate_plan(&g, &cut, &ops, &[], &rules, &ReviewConfig::default()).unwrap();
    assert_eq!(off.status, PlanStatus::Pass);
    assert!(off.review_gates.breached_gates.is_empty());
}

#[test]
fn max_propagation_cost_gate_breach_boundary_and_unconfigured() {
    // a -> b -> c -> d; adding b -> a forms {a,b} reaching all 4 nodes (pc = 1.0).
    let g = build(
        &[
            ("a", NodeKind::File, None),
            ("b", NodeKind::File, None),
            ("c", NodeKind::File, None),
            ("d", NodeKind::File, None),
        ],
        &[("a", "b"), ("b", "c"), ("c", "d")],
    );
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::AddEdge {
        from: "b".into(),
        to: "a".into(),
    }];
    let rules = PlanRules {
        deny_cycles: DenyCycles::Off,
        dependency_rules: &[],
    };

    let breach = ReviewConfig {
        max_propagation_cost: Some(0.5),
        ..Default::default()
    };
    let fail = validate_plan(&g, &cut, &ops, &[], &rules, &breach).unwrap();
    assert_eq!(fail.status, PlanStatus::Fail);
    assert!((fail.review_gates.max_propagation_cost_before - 0.0).abs() < 1e-12);
    assert!((fail.review_gates.max_propagation_cost_after - 1.0).abs() < 1e-12);
    assert_eq!(fail.review_gates.max_propagation_cost_limit, Some(0.5));
    assert_eq!(
        fail.review_gates.breached_gates,
        vec!["max_propagation_cost"]
    );

    let exact = ReviewConfig {
        max_propagation_cost: Some(1.0),
        ..Default::default()
    };
    let pass_exact = validate_plan(&g, &cut, &ops, &[], &rules, &exact).unwrap();
    assert_eq!(pass_exact.status, PlanStatus::Pass);
    assert!(pass_exact.review_gates.breached_gates.is_empty());
}

#[test]
fn preexisting_findings_do_not_fail_unrelated_clean_plan() {
    let (mut g, layers) = layered_project();
    // Pre-existing cycle + layer violation + dependency rule violation.
    g.edges.push(Edge {
        from: NodeId(6), // domain/money/m.ts
        to: NodeId(2),   // app/billing/a.ts
        refs: vec![],
        count: Some(1),
    });
    let dep_rule = DependencyRule {
        name: "domain-no-app".into(),
        from: vec!["domain/**".into()],
        to: vec!["app/**".into()],
        severity: Severity::Error,
        message: "No reverse imports.".into(),
    };
    let ops = vec![
        SimOp::AddNode {
            node: "app/reports/summary.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "app/reports/summary.ts".into(),
            to: "domain/money/m.ts".into(),
        },
    ];
    let res = validate_plan(
        &g,
        &Cut::at_depth(&g, 1),
        &ops,
        &layers,
        &PlanRules {
            deny_cycles: DenyCycles::File,
            dependency_rules: &[dep_rule],
        },
        &ReviewConfig::default(),
    )
    .expect("clean addition");
    assert_eq!(res.status, PlanStatus::Pass);
    assert!(res.introduced_findings.is_empty());
    assert!(res.resolved_findings.is_empty());
}

#[test]
fn empty_ops_and_invalid_ops_return_analysis_error() {
    let (g, layers) = layered_project();
    let cut = Cut::at_depth(&g, 1);

    let empty_err = validate_plan(
        &g,
        &cut,
        &[],
        &layers,
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .unwrap_err();
    assert!(
        matches!(empty_err, ArchguardError::Analysis(_)),
        "{empty_err}"
    );

    let unknown_err = validate_plan(
        &g,
        &cut,
        &[SimOp::AddEdge {
            from: "missing.ts".into(),
            to: "domain/money/m.ts".into(),
        }],
        &layers,
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .unwrap_err();
    assert!(
        matches!(unknown_err, ArchguardError::Analysis(_)),
        "{unknown_err}"
    );
}

#[test]
fn resolving_existing_violations_reports_resolved_and_passes() {
    let (mut g, layers) = layered_project();
    g.edges.push(Edge {
        from: NodeId(6), // domain/money/m.ts
        to: NodeId(2),   // app/billing/a.ts
        refs: vec![],
        count: Some(1),
    });
    let res = validate_plan(
        &g,
        &Cut::at_depth(&g, 1),
        &[SimOp::CutEdge {
            from: "domain/money".into(),
            to: "app/billing".into(),
        }],
        &layers,
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .expect("resolution plan");
    assert_eq!(res.status, PlanStatus::Pass);
    assert!(res.introduced_findings.is_empty());
    assert_eq!(res.scc_count_before, 1);
    assert_eq!(res.scc_count_after, 0);
    assert!(
        res.resolved_findings
            .iter()
            .any(|f| f.kind == PlanFindingKind::LayerViolation)
    );
    assert!(
        res.resolved_findings
            .iter()
            .any(|f| f.kind == PlanFindingKind::ModuleCycle)
    );
}

#[test]
fn output_is_deterministic_and_leaves_input_graph_unchanged() {
    let (g, layers) = layered_project();
    let before_clone = g.clone();
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![
        SimOp::AddNode {
            node: "core/base/bad.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "core/base/bad.ts".into(),
            to: "app/billing/a.ts".into(),
        },
    ];
    let review = ReviewConfig {
        max_tangledness: Some(0.0),
        max_propagation_cost: Some(0.0),
        ..Default::default()
    };
    let first = validate_plan(&g, &cut, &ops, &layers, &PlanRules::default(), &review).unwrap();
    let second = validate_plan(&g, &cut, &ops, &layers, &PlanRules::default(), &review).unwrap();
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    assert_eq!(g, before_clone);
    assert_eq!(
        first.review_gates.breached_gates,
        vec!["max_propagation_cost", "max_tangledness"]
    );
}

#[test]
fn shrinking_module_scc_passes_and_resolves_original() {
    let g = build(
        &[
            ("a", NodeKind::Module, None),
            ("a/a.ts", NodeKind::File, Some("a")),
            ("b", NodeKind::Module, None),
            ("b/b.ts", NodeKind::File, Some("b")),
            ("c", NodeKind::Module, None),
            ("c/c.ts", NodeKind::File, Some("c")),
        ],
        &[
            ("a/a.ts", "b/b.ts"),
            ("b/b.ts", "a/a.ts"),
            ("b/b.ts", "c/c.ts"),
            ("c/c.ts", "a/a.ts"),
        ],
    );
    let res = validate_plan(
        &g,
        &Cut::at_depth(&g, 0),
        &[SimOp::CutEdge {
            from: "c".into(),
            to: "a".into(),
        }],
        &[],
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .expect("shrink plan");

    assert_eq!(res.status, PlanStatus::Pass);
    assert!(
        res.introduced_findings.is_empty(),
        "{:?}",
        res.introduced_findings
    );
    assert_eq!(res.scc_count_before, 1);
    assert_eq!(res.scc_count_after, 1);
    assert!(
        res.resolved_findings
            .iter()
            .any(|f| { f.kind == PlanFindingKind::ModuleCycle && f.nodes == vec!["a", "b", "c"] })
    );
}

#[test]
fn splitting_module_scc_into_sub_sccs_passes() {
    let g = build(
        &[
            ("a", NodeKind::Module, None),
            ("a/a.ts", NodeKind::File, Some("a")),
            ("b", NodeKind::Module, None),
            ("b/b.ts", NodeKind::File, Some("b")),
            ("c", NodeKind::Module, None),
            ("c/c.ts", NodeKind::File, Some("c")),
            ("d", NodeKind::Module, None),
            ("d/d.ts", NodeKind::File, Some("d")),
        ],
        &[
            ("a/a.ts", "b/b.ts"),
            ("b/b.ts", "a/a.ts"),
            ("b/b.ts", "c/c.ts"),
            ("c/c.ts", "d/d.ts"),
            ("d/d.ts", "c/c.ts"),
            ("d/d.ts", "a/a.ts"),
        ],
    );
    let res = validate_plan(
        &g,
        &Cut::at_depth(&g, 0),
        &[SimOp::CutEdge {
            from: "d".into(),
            to: "a".into(),
        }],
        &[],
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .expect("split plan");

    assert_eq!(res.status, PlanStatus::Pass);
    assert!(
        res.introduced_findings.is_empty(),
        "{:?}",
        res.introduced_findings
    );
    assert_eq!(res.scc_count_before, 1);
    assert_eq!(res.scc_count_after, 2);
    assert!(res.resolved_findings.iter().any(|f| {
        f.kind == PlanFindingKind::ModuleCycle && f.nodes == vec!["a", "b", "c", "d"]
    }));
}

#[test]
fn shrinking_scc_that_pulls_in_new_node_fails() {
    let g = build(
        &[
            ("a", NodeKind::Module, None),
            ("a/a.ts", NodeKind::File, Some("a")),
            ("b", NodeKind::Module, None),
            ("b/b.ts", NodeKind::File, Some("b")),
            ("c", NodeKind::Module, None),
            ("c/c.ts", NodeKind::File, Some("c")),
            ("d", NodeKind::Module, None),
            ("d/d.ts", NodeKind::File, Some("d")),
        ],
        &[
            ("a/a.ts", "b/b.ts"),
            ("b/b.ts", "a/a.ts"),
            ("b/b.ts", "c/c.ts"),
            ("c/c.ts", "a/a.ts"),
        ],
    );
    let ops = vec![
        SimOp::CutEdge {
            from: "c".into(),
            to: "a".into(),
        },
        SimOp::AddEdge {
            from: "b/b.ts".into(),
            to: "d/d.ts".into(),
        },
        SimOp::AddEdge {
            from: "d/d.ts".into(),
            to: "a/a.ts".into(),
        },
    ];
    let res = validate_plan(
        &g,
        &Cut::at_depth(&g, 0),
        &ops,
        &[],
        &PlanRules::default(),
        &ReviewConfig::default(),
    )
    .expect("shrink with new member");

    assert_eq!(res.status, PlanStatus::Fail);
    assert!(res.introduced_findings.iter().any(|f| {
        f.kind == PlanFindingKind::ModuleCycle
            && f.severity == Severity::Error
            && f.nodes == vec!["a", "b", "d"]
    }));
}

#[test]
fn shrinking_file_scc_passes_under_file_scope() {
    let g = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/a.ts", NodeKind::File, Some("app")),
            ("app/b.ts", NodeKind::File, Some("app")),
            ("app/c.ts", NodeKind::File, Some("app")),
        ],
        &[
            ("app/a.ts", "app/b.ts"),
            ("app/b.ts", "app/a.ts"),
            ("app/b.ts", "app/c.ts"),
            ("app/c.ts", "app/a.ts"),
        ],
    );
    let res = validate_plan(
        &g,
        &Cut::at_depth(&g, 0),
        &[SimOp::CutEdge {
            from: "app/c.ts".into(),
            to: "app/a.ts".into(),
        }],
        &[],
        &PlanRules {
            deny_cycles: DenyCycles::File,
            dependency_rules: &[],
        },
        &ReviewConfig::default(),
    )
    .expect("file shrink plan");

    assert_eq!(res.status, PlanStatus::Pass);
    assert!(
        res.introduced_findings.is_empty(),
        "{:?}",
        res.introduced_findings
    );
    assert!(res.resolved_findings.iter().any(|f| {
        f.kind == PlanFindingKind::FileCycle && f.nodes == vec!["app/a.ts", "app/b.ts", "app/c.ts"]
    }));
}
