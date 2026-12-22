//! Unit tests for executable refactoring briefs and renumbering-proof verification.

use svelo_core::{
    Cut, DependencyRule, Edge, Graph, LayerConfig, LayerOrigin, Node, NodeId, NodeKind, Ref,
};

use crate::refactoring_brief::{
    AddedEdgeInvariant, AddedNodeInvariant, BRIEF_SCHEMA_VERSION, BriefMeta, BriefSource,
    MAX_BRIEF_EVIDENCE, build_refactoring_brief,
};
use crate::refactoring_brief_verify::{BriefCheckStatus, verify_refactoring_brief};
use crate::repair_plans::{DEFAULT_MAX_EXAMINED, plan_cycle_repairs};
use crate::simulate::{SimNodeKind, SimOp, apply_ops};

pub(crate) fn build(nodes: &[(&str, NodeKind, Option<&str>)], edges: &[(&str, &str)]) -> Graph {
    let id_of = |name: &str| -> NodeId {
        NodeId(
            nodes
                .iter()
                .position(|(n, _, _)| *n == name)
                .expect("endpoint must exist") as u32,
        )
    };
    Graph {
        schema_version: 1,
        root: "/repo".into(),
        semantic: None,
        review_kpis: None,
        nodes: nodes
            .iter()
            .enumerate()
            .map(|(i, (name, kind, parent))| Node {
                id: NodeId(i as u32),
                name: (*name).into(),
                kind: *kind,
                parent: parent.map(id_of),
                lang: None,
            })
            .collect(),
        edges: edges
            .iter()
            .enumerate()
            .map(|(idx, (from, to))| Edge {
                from: id_of(from),
                to: id_of(to),
                refs: vec![Ref {
                    file: (*from).into(),
                    line: (idx + 1) as u32,
                    raw: format!("import {to}"),
                }],
                count: Some(1),
            })
            .collect(),
    }
}

fn cycle_graph() -> Graph {
    build(
        &[
            ("app", NodeKind::Module, None),
            ("app/one.ts", NodeKind::File, Some("app")),
            ("lib", NodeKind::Module, None),
            ("lib/two.ts", NodeKind::File, Some("lib")),
        ],
        &[("app/one.ts", "lib/two.ts"), ("lib/two.ts", "app/one.ts")],
    )
}

pub(crate) fn declared_layers() -> Vec<LayerConfig> {
    vec![
        LayerConfig {
            name: "app".into(),
            contains: vec!["app".into(), "app/**".into()],
            may_depend_on: vec!["lib".into()],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "lib".into(),
            contains: vec!["lib".into(), "lib/**".into()],
            may_depend_on: vec![],
            origin: LayerOrigin::Declared,
        },
    ]
}

#[test]
fn cut_edge_brief_fails_before_fix_and_passes_after_fix() {
    let g = cycle_graph();
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::CutEdge {
        from: "lib".into(),
        to: "app".into(),
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &declared_layers(),
        &[],
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(brief.schema_version, BRIEF_SCHEMA_VERSION);
    assert_eq!(brief.brief_id.len(), 16);
    assert_eq!(brief.operations.len(), 1);
    assert_eq!(brief.operations[0].reference_count, 1);
    assert_eq!(brief.operations[0].affected_files, vec!["lib/two.ts"]);
    assert_eq!(brief.target_invariants.resolved_cycles.len(), 1);
    assert_eq!(brief.target_invariants.removed_edges.len(), 1);

    // Before edit: fails with file:line evidence.
    let before = verify_refactoring_brief(&brief, &g, &cut, &declared_layers(), &[]).unwrap();
    assert_eq!(before.status, BriefCheckStatus::Fail);
    let edge_fail = before
        .checks
        .iter()
        .find(|c| c.check == "removed_edge" && c.status == BriefCheckStatus::Fail)
        .expect("removed_edge check fails");
    assert_eq!(edge_fail.evidence[0].file, "lib/two.ts");
    assert_eq!(edge_fail.evidence[0].line, 2);

    // After edit: passes.
    let fixed = apply_ops(&g, &ops).unwrap();
    let after = verify_refactoring_brief(
        &brief,
        &fixed,
        &Cut::at_depth(&fixed, 0),
        &declared_layers(),
        &[],
    )
    .unwrap();
    assert_eq!(after.status, BriefCheckStatus::Pass, "{after:?}");
}

#[test]
fn move_node_and_merge_briefs_verify_realization() {
    let g = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/a", NodeKind::Module, Some("app")),
            ("app/a/a.ts", NodeKind::File, Some("app/a")),
            ("app/b", NodeKind::Module, Some("app")),
            ("app/b/b.ts", NodeKind::File, Some("app/b")),
            ("domain", NodeKind::Module, None),
            ("domain/x", NodeKind::Module, Some("domain")),
            ("domain/x/x.ts", NodeKind::File, Some("domain/x")),
        ],
        &[("app/a/a.ts", "domain/x/x.ts")],
    );
    let cut = Cut::at_depth(&g, 1);
    let move_ops = vec![SimOp::MoveNode {
        node: "domain/x".into(),
        new_parent: "app".into(),
    }];
    let move_brief =
        build_refactoring_brief(&g, &cut, &move_ops, &[], &[], BriefMeta::default()).unwrap();
    assert_eq!(move_brief.target_invariants.relocated_nodes.len(), 1);
    assert_eq!(
        verify_refactoring_brief(&move_brief, &g, &cut, &[], &[])
            .unwrap()
            .status,
        BriefCheckStatus::Fail
    );
    let moved = apply_ops(&g, &move_ops).unwrap();
    assert_eq!(
        verify_refactoring_brief(&move_brief, &moved, &Cut::at_depth(&moved, 1), &[], &[])
            .unwrap()
            .status,
        BriefCheckStatus::Pass
    );

    let merge_ops = vec![SimOp::Merge {
        survivor: "app/a".into(),
        absorbed: "app/b".into(),
    }];
    let merge_brief =
        build_refactoring_brief(&g, &cut, &merge_ops, &[], &[], BriefMeta::default()).unwrap();
    assert_eq!(merge_brief.target_invariants.merged_nodes.len(), 1);
    assert_eq!(
        verify_refactoring_brief(&merge_brief, &g, &cut, &[], &[])
            .unwrap()
            .status,
        BriefCheckStatus::Fail
    );
    let merged = apply_ops(&g, &merge_ops).unwrap();
    assert_eq!(
        verify_refactoring_brief(&merge_brief, &merged, &Cut::at_depth(&merged, 1), &[], &[])
            .unwrap()
            .status,
        BriefCheckStatus::Pass
    );
}

#[test]
fn repair_plan_brief_is_deterministic_and_verifies_after_applying_plan() {
    let g = cycle_graph();
    let plans =
        plan_cycle_repairs(&g, &["app".into(), "lib".into()], DEFAULT_MAX_EXAMINED).unwrap();
    let plan = &plans.plans[0];
    let meta = BriefMeta {
        source: BriefSource::RepairPlan,
        cycle_id: Some("scc-1".into()),
        view_depth: 0,
        ..Default::default()
    };
    let cut = Cut::at_depth(&g, 0);
    let b1 = build_refactoring_brief(&g, &cut, &plan.ops, &[], &[], meta.clone()).unwrap();
    let b2 = build_refactoring_brief(&g, &cut, &plan.ops, &[], &[], meta).unwrap();
    assert_eq!(b1, b2);
    assert_eq!(b1.created_from.source, BriefSource::RepairPlan);
    assert!(b1.created_from.cycle_hash.is_some());
    let fixed = apply_ops(&g, &plan.ops).unwrap();
    let res = verify_refactoring_brief(&b1, &fixed, &Cut::at_depth(&fixed, 0), &[], &[]).unwrap();
    assert_eq!(res.status, BriefCheckStatus::Pass);
}

#[test]
fn verification_survives_cycle_renumbering_and_catches_grown_cycle() {
    // Two disjoint cycles: {a, b} (scc-1) and {c, d} (scc-2).
    let g = build(
        &[
            ("a", NodeKind::File, None),
            ("b", NodeKind::File, None),
            ("c", NodeKind::File, None),
            ("d", NodeKind::File, None),
            ("e", NodeKind::File, None),
        ],
        &[("a", "b"), ("b", "a"), ("c", "d"), ("d", "c")],
    );
    let cut = Cut::at_depth(&g, 0);
    // Plan breaks scc-1 ({a, b}); scc-2 ({c, d}) will renumber to scc-1.
    let ops = vec![SimOp::CutEdge {
        from: "a".into(),
        to: "b".into(),
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &[],
        &[],
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let fixed = apply_ops(&g, &ops).unwrap();
    let ok = verify_refactoring_brief(&brief, &fixed, &Cut::at_depth(&fixed, 0), &[], &[]).unwrap();
    assert_eq!(
        ok.status,
        BriefCheckStatus::Pass,
        "renumbered surviving scc-2 -> scc-1 must pass: {ok:?}"
    );

    // Grown cycle: instead of breaking {a, b}, edge a->b removed but a->e->b keeps {a, b, e} cyclic!
    let grown = build(
        &[
            ("a", NodeKind::File, None),
            ("b", NodeKind::File, None),
            ("c", NodeKind::File, None),
            ("d", NodeKind::File, None),
            ("e", NodeKind::File, None),
        ],
        &[("a", "e"), ("e", "b"), ("b", "a"), ("c", "d"), ("d", "c")],
    );
    let fail =
        verify_refactoring_brief(&brief, &grown, &Cut::at_depth(&grown, 0), &[], &[]).unwrap();
    assert_eq!(fail.status, BriefCheckStatus::Fail);
    assert!(
        fail.checks
            .iter()
            .any(|c| c.check == "resolved_cycle" && c.status == BriefCheckStatus::Fail),
        "grown cycle {{a,b,e}} must fail resolved_cycle: {fail:?}"
    );
}

#[test]
fn verification_rejects_new_layer_and_dependency_rule_violations() {
    let g = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/a.ts", NodeKind::File, Some("app")),
            ("lib", NodeKind::Module, None),
            ("lib/b.ts", NodeKind::File, Some("lib")),
            ("util", NodeKind::Module, None),
            ("util/u.ts", NodeKind::File, Some("util")),
        ],
        &[
            ("app/a.ts", "util/u.ts"),
            ("util/u.ts", "app/a.ts"),
            ("app/a.ts", "lib/b.ts"),
        ],
    );
    let layers = declared_layers();
    let rules = vec![DependencyRule {
        name: "no-util-to-lib".into(),
        from: vec!["util/**".into()],
        to: vec!["lib/**".into()],
        ..Default::default()
    }];
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::CutEdge {
        from: "util".into(),
        to: "app".into(),
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &layers,
        &rules,
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();

    // Cut util -> app, but introduce forbidden lib -> app (layer) and util -> lib (rule).
    let broken = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/a.ts", NodeKind::File, Some("app")),
            ("lib", NodeKind::Module, None),
            ("lib/b.ts", NodeKind::File, Some("lib")),
            ("util", NodeKind::Module, None),
            ("util/u.ts", NodeKind::File, Some("util")),
        ],
        &[
            ("app/a.ts", "util/u.ts"),
            ("lib/b.ts", "app/a.ts"),
            ("util/u.ts", "lib/b.ts"),
        ],
    );
    let res =
        verify_refactoring_brief(&brief, &broken, &Cut::at_depth(&broken, 0), &layers, &rules)
            .unwrap();
    assert_eq!(res.status, BriefCheckStatus::Fail);
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_layer_violations" && c.status == BriefCheckStatus::Fail)
    );
    assert!(
        res.checks.iter().any(
            |c| c.check == "no_new_dependency_violations" && c.status == BriefCheckStatus::Fail
        )
    );
}

#[test]
fn empty_ops_unknown_schema_and_evidence_cap_are_enforced() {
    let mut g = cycle_graph();
    let cut = Cut::at_depth(&g, 0);
    assert!(build_refactoring_brief(&g, &cut, &[], &[], &[], BriefMeta::default()).is_err());

    g.edges[1].refs = (1..=65)
        .map(|line| Ref {
            file: "lib/two.ts".into(),
            line,
            raw: format!("import {{ x{line} }} from '../app/one';"),
        })
        .collect();
    g.edges[1].count = Some(65);
    let ops = vec![SimOp::CutEdge {
        from: "lib".into(),
        to: "app".into(),
    }];
    let mut brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &[],
        &[],
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(brief.operations[0].evidence.len(), MAX_BRIEF_EVIDENCE);
    assert!(brief.operations[0].evidence_truncated);
    assert_eq!(brief.operations[0].reference_count, 65);

    brief.schema_version = 99;
    let err = verify_refactoring_brief(&brief, &g, &cut, &[], &[]).unwrap_err();
    assert!(err.to_string().contains("schema_version"));
}

fn acyclic_layered_graph() -> Graph {
    build(
        &[
            ("app", NodeKind::Module, None),
            ("app/one.ts", NodeKind::File, Some("app")),
            ("lib", NodeKind::Module, None),
            ("lib/two.ts", NodeKind::File, Some("lib")),
        ],
        &[("app/one.ts", "lib/two.ts")],
    )
}

fn extended_declared_layers() -> Vec<LayerConfig> {
    vec![
        LayerConfig {
            name: "app".into(),
            contains: vec!["app".into(), "app/**".into()],
            may_depend_on: vec!["lib".into(), "infra".into()],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "lib".into(),
            contains: vec!["lib".into(), "lib/**".into()],
            may_depend_on: vec![],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "infra".into(),
            contains: vec!["infra".into(), "infra/**".into()],
            may_depend_on: vec![],
            origin: LayerOrigin::Declared,
        },
    ]
}

fn additive_ops() -> Vec<SimOp> {
    vec![
        SimOp::AddNode {
            node: "app/new_svc.ts".into(),
            kind: None,
        },
        SimOp::AddNode {
            node: "infra/db".into(),
            kind: None,
        },
        SimOp::AddNode {
            node: "infra/db/repo.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "app/new_svc.ts".into(),
            to: "infra/db/repo.ts".into(),
        },
    ]
}

#[test]
fn add_node_and_add_edge_brief_records_operations_and_boundaries() {
    let g = acyclic_layered_graph();
    let layers = extended_declared_layers();
    let cut = Cut::at_depth(&g, 0);
    let ops = additive_ops();
    let meta = BriefMeta {
        view_depth: 0,
        ..Default::default()
    };
    let brief = build_refactoring_brief(&g, &cut, &ops, &layers, &[], meta.clone()).unwrap();
    let brief2 = build_refactoring_brief(&g, &cut, &ops, &layers, &[], meta).unwrap();
    assert_eq!(brief, brief2);
    assert_eq!(brief.brief_id.len(), 16);
    assert_eq!(brief.operations.len(), 4);
    assert_eq!(brief.operations[0].affected_files, vec!["app/new_svc.ts"]);
    assert_eq!(brief.operations[0].reference_count, 0);
    assert!(brief.operations[0].evidence.is_empty());
    assert!(brief.operations[1].affected_files.is_empty());
    assert_eq!(brief.operations[2].affected_files, vec!["infra/db/repo.ts"]);
    assert_eq!(brief.operations[3].affected_files, vec!["app/new_svc.ts"]);
    assert_eq!(brief.operations[3].reference_count, 0);
    assert!(brief.operations[3].evidence.is_empty());
    let added: Vec<(&str, SimNodeKind)> = brief
        .target_invariants
        .added_nodes
        .iter()
        .map(|n| (n.node.as_str(), n.kind))
        .collect();
    assert_eq!(
        added,
        vec![
            ("app/new_svc.ts", SimNodeKind::File),
            ("infra/db", SimNodeKind::Module),
            ("infra/db/repo.ts", SimNodeKind::File),
        ]
    );
    assert_eq!(
        brief.target_invariants.added_edges,
        vec![AddedEdgeInvariant {
            from: "app/new_svc.ts".into(),
            to: "infra/db/repo.ts".into(),
        }]
    );
    for m in ["app", "infra", "infra/db"] {
        assert!(brief.boundaries.affected_modules.contains(&m.into()), "{m}");
    }
    let allowed = &brief.boundaries.allowed_dependencies;
    assert!(allowed.contains(&"app -> infra".into()), "{allowed:?}");
    let forbidden = &brief.boundaries.forbidden_dependencies;
    assert!(
        forbidden.contains(&"layer infra -> app (declared layer)".into()),
        "{forbidden:?}"
    );
}

#[test]
fn add_node_and_add_edge_verification_catches_missing_node_and_wrong_kind() {
    let g = acyclic_layered_graph();
    let layers = extended_declared_layers();
    let cut = Cut::at_depth(&g, 0);
    let ops = additive_ops();
    let meta = BriefMeta {
        view_depth: 0,
        ..Default::default()
    };
    let brief = build_refactoring_brief(&g, &cut, &ops, &layers, &[], meta).unwrap();

    // Before edits: fails on both added_node and added_edge.
    let before = verify_refactoring_brief(&brief, &g, &cut, &layers, &[]).unwrap();
    assert_eq!(before.status, BriefCheckStatus::Fail);
    assert!(
        before
            .checks
            .iter()
            .any(|c| c.check == "added_node" && c.status == BriefCheckStatus::Fail)
    );
    assert!(
        before
            .checks
            .iter()
            .any(|c| c.check == "added_edge" && c.status == BriefCheckStatus::Fail)
    );

    // Wrong NodeKind for an added node: fails on added_node.
    let mut wrong_kind = apply_ops(&g, &ops).unwrap();
    wrong_kind
        .nodes
        .iter_mut()
        .find(|n| n.name == "app/new_svc.ts")
        .unwrap()
        .kind = NodeKind::Module;
    let kind_fail = verify_refactoring_brief(
        &brief,
        &wrong_kind,
        &Cut::at_depth(&wrong_kind, 0),
        &layers,
        &[],
    )
    .unwrap();
    assert_eq!(kind_fail.status, BriefCheckStatus::Fail);
    assert!(
        kind_fail
            .checks
            .iter()
            .any(|c| c.check == "added_node" && c.status == BriefCheckStatus::Fail)
    );
}

#[test]
fn add_node_and_add_edge_verification_catches_missing_edge_and_passes_when_done() {
    let g = acyclic_layered_graph();
    let layers = extended_declared_layers();
    let cut = Cut::at_depth(&g, 0);
    let ops = additive_ops();
    let meta = BriefMeta {
        view_depth: 0,
        ..Default::default()
    };
    let brief = build_refactoring_brief(&g, &cut, &ops, &layers, &[], meta).unwrap();

    // Only nodes created, edge still missing: fails on added_edge.
    let nodes_only = apply_ops(&g, &ops[..3]).unwrap();
    let no_edge = verify_refactoring_brief(
        &brief,
        &nodes_only,
        &Cut::at_depth(&nodes_only, 0),
        &layers,
        &[],
    )
    .unwrap();
    assert_eq!(no_edge.status, BriefCheckStatus::Fail);
    assert!(
        no_edge
            .checks
            .iter()
            .filter(|c| c.check == "added_node")
            .all(|c| c.status == BriefCheckStatus::Pass)
    );
    assert!(
        no_edge
            .checks
            .iter()
            .any(|c| c.check == "added_edge" && c.status == BriefCheckStatus::Fail)
    );

    // All planned nodes and edge implemented: passes.
    let done = apply_ops(&g, &ops).unwrap();
    let pass =
        verify_refactoring_brief(&brief, &done, &Cut::at_depth(&done, 0), &layers, &[]).unwrap();
    assert_eq!(pass.status, BriefCheckStatus::Pass, "{pass:?}");
}

#[test]
fn add_edge_verification_uses_subtree_semantics_for_module_endpoints() {
    let g = acyclic_layered_graph();
    let layers = extended_declared_layers();
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![
        SimOp::AddNode {
            node: "infra".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "app".into(),
            to: "infra".into(),
        },
    ];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &layers,
        &[],
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        brief.target_invariants.added_nodes,
        vec![AddedNodeInvariant {
            node: "infra".into(),
            kind: SimNodeKind::Module,
        }]
    );

    // Real implementation adds file under infra and file-to-file edge app/one.ts -> infra/repo.ts.
    let realized = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/one.ts", NodeKind::File, Some("app")),
            ("lib", NodeKind::Module, None),
            ("lib/two.ts", NodeKind::File, Some("lib")),
            ("infra", NodeKind::Module, None),
            ("infra/repo.ts", NodeKind::File, Some("infra")),
        ],
        &[
            ("app/one.ts", "lib/two.ts"),
            ("app/one.ts", "infra/repo.ts"),
        ],
    );
    let pass = verify_refactoring_brief(
        &brief,
        &realized,
        &Cut::at_depth(&realized, 0),
        &layers,
        &[],
    )
    .unwrap();
    assert_eq!(pass.status, BriefCheckStatus::Pass, "{pass:?}");
}

#[test]
fn add_node_and_add_edge_verification_rejects_new_cycle_and_layer_violation() {
    let g = acyclic_layered_graph();
    let layers = declared_layers();
    let rules = vec![DependencyRule {
        name: "no-lib-to-app".into(),
        from: vec!["lib/**".into()],
        to: vec!["app/**".into()],
        ..Default::default()
    }];
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![
        SimOp::AddNode {
            node: "app/new_svc.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "app/new_svc.ts".into(),
            to: "lib/two.ts".into(),
        },
    ];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &layers,
        &rules,
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();

    // Implementation adds planned node & edge, but also adds lib/two.ts -> app/new_svc.ts.
    let regressed = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/one.ts", NodeKind::File, Some("app")),
            ("app/new_svc.ts", NodeKind::File, Some("app")),
            ("lib", NodeKind::Module, None),
            ("lib/two.ts", NodeKind::File, Some("lib")),
        ],
        &[
            ("app/one.ts", "lib/two.ts"),
            ("app/new_svc.ts", "lib/two.ts"),
            ("lib/two.ts", "app/new_svc.ts"),
        ],
    );
    let res = verify_refactoring_brief(
        &brief,
        &regressed,
        &Cut::at_depth(&regressed, 0),
        &layers,
        &rules,
    )
    .unwrap();
    assert_eq!(res.status, BriefCheckStatus::Fail);
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_cycles" && c.status == BriefCheckStatus::Fail)
    );
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_layer_violations" && c.status == BriefCheckStatus::Fail)
    );
    assert!(
        res.checks.iter().any(
            |c| c.check == "no_new_dependency_violations" && c.status == BriefCheckStatus::Fail
        )
    );
}

#[test]
fn schema_v1_brief_without_additive_fields_deserializes_and_verifies() {
    let g = cycle_graph();
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::CutEdge {
        from: "lib".into(),
        to: "app".into(),
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &declared_layers(),
        &[],
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let json = serde_json::to_string(&brief).unwrap();
    assert!(
        !json.contains("added_nodes") && !json.contains("added_edges"),
        "empty additive invariants must be omitted for wire compatibility: {json}"
    );
    let parsed: crate::refactoring_brief::RefactoringBrief = serde_json::from_str(&json).unwrap();
    assert!(parsed.target_invariants.added_nodes.is_empty());
    assert!(parsed.target_invariants.added_edges.is_empty());
    let fixed = apply_ops(&g, &ops).unwrap();
    let res = verify_refactoring_brief(
        &parsed,
        &fixed,
        &Cut::at_depth(&fixed, 0),
        &declared_layers(),
        &[],
    )
    .unwrap();
    assert_eq!(res.status, BriefCheckStatus::Pass, "{res:?}");
}

#[test]
fn shrinking_cycle_brief_passes_when_new_scc_is_strict_subset() {
    let g = build(
        &[
            ("a", NodeKind::File, None),
            ("b", NodeKind::File, None),
            ("c", NodeKind::File, None),
        ],
        &[("a", "b"), ("b", "a"), ("b", "c"), ("c", "a")],
    );
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::CutEdge {
        from: "c".into(),
        to: "a".into(),
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &[],
        &[],
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let shrunk = apply_ops(&g, &ops).unwrap();
    let res =
        verify_refactoring_brief(&brief, &shrunk, &Cut::at_depth(&shrunk, 0), &[], &[]).unwrap();
    assert_eq!(res.status, BriefCheckStatus::Pass, "{res:?}");
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_cycles" && c.status == BriefCheckStatus::Pass),
        "{res:?}"
    );
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "resolved_cycle" && c.status == BriefCheckStatus::Pass),
        "{res:?}"
    );
}

#[test]
fn shrinking_cycle_brief_fails_when_new_node_joins_shrunk_cycle() {
    let g = build(
        &[
            ("a", NodeKind::File, None),
            ("b", NodeKind::File, None),
            ("c", NodeKind::File, None),
            ("d", NodeKind::File, None),
        ],
        &[("a", "b"), ("b", "a"), ("b", "c"), ("c", "a")],
    );
    let cut = Cut::at_depth(&g, 0);
    let ops = vec![SimOp::CutEdge {
        from: "c".into(),
        to: "a".into(),
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &[],
        &[],
        BriefMeta {
            view_depth: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let regressed = build(
        &[
            ("a", NodeKind::File, None),
            ("b", NodeKind::File, None),
            ("c", NodeKind::File, None),
            ("d", NodeKind::File, None),
        ],
        &[("a", "b"), ("b", "a"), ("b", "d"), ("d", "a")],
    );
    let res = verify_refactoring_brief(&brief, &regressed, &Cut::at_depth(&regressed, 0), &[], &[])
        .unwrap();
    assert_eq!(res.status, BriefCheckStatus::Fail, "{res:?}");
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_cycles" && c.status == BriefCheckStatus::Fail),
        "{res:?}"
    );
}

#[test]
fn deny_cycles_file_brief_fails_when_new_file_joins_intra_module_file_cycle() {
    use svelo_core::DenyCycles;
    let g = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/m", NodeKind::Module, Some("app")),
            ("app/m/a.ts", NodeKind::File, Some("app/m")),
            ("app/m/b.ts", NodeKind::File, Some("app/m")),
            ("app/m/c.ts", NodeKind::File, Some("app/m")),
        ],
        &[
            ("app/m/a.ts", "app/m/b.ts"),
            ("app/m/b.ts", "app/m/a.ts"),
            ("app/m/b.ts", "app/m/c.ts"),
            ("app/m/c.ts", "app/m/a.ts"),
        ],
    );
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![
        SimOp::AddNode {
            node: "app/m/d.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "app/m/b.ts".into(),
            to: "app/m/d.ts".into(),
        },
        SimOp::AddEdge {
            from: "app/m/d.ts".into(),
            to: "app/m/a.ts".into(),
        },
        SimOp::CutEdge {
            from: "app/m/c.ts".into(),
            to: "app/m/a.ts".into(),
        },
    ];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &[],
        &[],
        BriefMeta {
            view_depth: 1,
            deny_cycles: DenyCycles::File,
            ..Default::default()
        },
    )
    .unwrap();
    let after = apply_ops(&g, &ops).unwrap();
    let res =
        verify_refactoring_brief(&brief, &after, &Cut::at_depth(&after, 1), &[], &[]).unwrap();
    assert_eq!(res.status, BriefCheckStatus::Fail, "{res:?}");
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_file_cycles" && c.status == BriefCheckStatus::Fail),
        "new file joining intra-module file cycle must fail verify-brief under deny_cycles=file: {res:?}"
    );
}

#[test]
fn deny_cycles_file_brief_passes_when_intra_module_file_cycle_shrinks_strictly() {
    use svelo_core::DenyCycles;
    let g = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/m", NodeKind::Module, Some("app")),
            ("app/m/a.ts", NodeKind::File, Some("app/m")),
            ("app/m/b.ts", NodeKind::File, Some("app/m")),
            ("app/m/c.ts", NodeKind::File, Some("app/m")),
        ],
        &[
            ("app/m/a.ts", "app/m/b.ts"),
            ("app/m/b.ts", "app/m/a.ts"),
            ("app/m/b.ts", "app/m/c.ts"),
            ("app/m/c.ts", "app/m/a.ts"),
        ],
    );
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![SimOp::CutEdge {
        from: "app/m/c.ts".into(),
        to: "app/m/a.ts".into(),
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &[],
        &[],
        BriefMeta {
            view_depth: 1,
            deny_cycles: DenyCycles::File,
            ..Default::default()
        },
    )
    .unwrap();
    let after = apply_ops(&g, &ops).unwrap();
    let res =
        verify_refactoring_brief(&brief, &after, &Cut::at_depth(&after, 1), &[], &[]).unwrap();
    assert_eq!(res.status, BriefCheckStatus::Pass, "{res:?}");
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_file_cycles" && c.status == BriefCheckStatus::Pass),
        "{res:?}"
    );
}

#[test]
fn deny_cycles_file_brief_catches_new_intra_module_file_cycle_from_clean_baseline() {
    use svelo_core::DenyCycles;
    let g = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/m", NodeKind::Module, Some("app")),
            ("app/m/a.ts", NodeKind::File, Some("app/m")),
            ("app/m/b.ts", NodeKind::File, Some("app/m")),
        ],
        &[("app/m/a.ts", "app/m/b.ts")],
    );
    let cut = Cut::at_depth(&g, 1);
    let ops = vec![SimOp::AddNode {
        node: "app/m/c.ts".into(),
        kind: None,
    }];
    let brief = build_refactoring_brief(
        &g,
        &cut,
        &ops,
        &[],
        &[],
        BriefMeta {
            view_depth: 1,
            deny_cycles: DenyCycles::File,
            ..Default::default()
        },
    )
    .unwrap();
    let regressed = build(
        &[
            ("app", NodeKind::Module, None),
            ("app/m", NodeKind::Module, Some("app")),
            ("app/m/a.ts", NodeKind::File, Some("app/m")),
            ("app/m/b.ts", NodeKind::File, Some("app/m")),
            ("app/m/c.ts", NodeKind::File, Some("app/m")),
        ],
        &[("app/m/a.ts", "app/m/b.ts"), ("app/m/b.ts", "app/m/a.ts")],
    );
    let res = verify_refactoring_brief(&brief, &regressed, &Cut::at_depth(&regressed, 1), &[], &[])
        .unwrap();
    assert_eq!(res.status, BriefCheckStatus::Fail, "{res:?}");
    assert!(
        res.checks
            .iter()
            .any(|c| c.check == "no_new_file_cycles" && c.status == BriefCheckStatus::Fail),
        "{res:?}"
    );
}
