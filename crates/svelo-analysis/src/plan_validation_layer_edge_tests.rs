//! `validate_plan`: a layer edge is new by its file edges, not by the view
//! modules they happen to sit in.

use svelo_core::{DenyCycles, Graph, LayerConfig, LayerOrigin};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::plan_validation::PlanStatus;
use crate::plan_validation_identity_tests::{F, M, add_edge, run};
use crate::plan_validation_tests::build;
use crate::simulate::SimOp;

/// `core` may not use `app` (it already does, from `core/a` and its
/// submodule); `lib` may.
fn layered() -> (Graph, Vec<LayerConfig>) {
    let g = build(
        &[
            ("app", M, None),
            ("app/x", M, Some("app")),
            ("app/x/x.ts", F, Some("app/x")),
            ("app/y", M, Some("app")),
            ("app/y/y.ts", F, Some("app/y")),
            ("core", M, None),
            ("core/a", M, Some("core")),
            ("core/a/o.ts", F, Some("core/a")),
            ("core/a/sub", M, Some("core/a")),
            ("core/a/sub/s.ts", F, Some("core/a/sub")),
            ("core/b", M, Some("core")),
            ("core/b/b.ts", F, Some("core/b")),
            ("core/n", M, Some("core")),
            ("core/n/deep", M, Some("core/n")),
            ("core/n/deep/d.ts", F, Some("core/n/deep")),
            ("lib", M, None),
            ("lib/l", M, Some("lib")),
            ("lib/l/l.ts", F, Some("lib/l")),
        ],
        &[
            ("core/a/o.ts", "app/x/x.ts"),
            ("core/a/sub/s.ts", "app/x/x.ts"),
            ("lib/l/l.ts", "app/x/x.ts"),
        ],
    );
    let layer = |name: &str, may: &[&str]| LayerConfig {
        name: name.into(),
        contains: vec![format!("{name}/**")],
        may_depend_on: may.iter().map(|n| n.to_string()).collect(),
        origin: LayerOrigin::Declared,
    };
    let layers = vec![
        layer("app", &[]),
        layer("core", &[]),
        layer("lib", &["app"]),
    ];
    (g, layers)
}

fn move_to(node: &str, new_parent: &str) -> SimOp {
    SimOp::MoveNode {
        node: node.into(),
        new_parent: new_parent.into(),
    }
}

fn merge(survivor: &str, absorbed: &str) -> SimOp {
    SimOp::Merge {
        survivor: survivor.into(),
        absorbed: absorbed.into(),
    }
}

fn status(ops: &[SimOp]) -> PlanStatus {
    let (g, layers) = layered();
    run(&g, ops, &layers, DenyCycles::Off, &[]).status
}

#[test]
fn moving_or_merging_existing_violating_file_edges_passes() {
    let split = SimOp::AddNode {
        node: "core/new".into(),
        kind: Some(crate::simulate_add::SimNodeKind::Module),
    };
    let plans = [
        ("file move", vec![move_to("core/a/o.ts", "core/b")]),
        (
            "module split",
            vec![split, move_to("core/a/o.ts", "core/new")],
        ),
        ("submodule move", vec![move_to("core/a/sub", "core/b")]),
        ("file merge", vec![merge("core/b/b.ts", "core/a/o.ts")]),
        (
            "merge into nested module",
            vec![merge("core/n/deep", "core/a")],
        ),
        ("submodule merge", vec![merge("core/b", "core/a/sub")]),
        ("target file move", vec![move_to("app/x/x.ts", "app/y")]),
        (
            "planned module edge on a violating pair",
            vec![add_edge("core/a", "app/x")],
        ),
    ];
    let failed: Vec<_> = plans
        .iter()
        .filter(|(_, ops)| status(ops) != PlanStatus::Pass)
        .map(|(name, _)| *name)
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn bringing_a_clean_file_edge_into_a_violated_pair_fails() {
    let plans = [
        ("file move", vec![move_to("lib/l/l.ts", "core/b")]),
        ("module move", vec![move_to("lib/l", "core")]),
        ("merge", vec![merge("core/b", "lib/l")]),
        ("planned module edge", vec![add_edge("core/b", "app/x")]),
    ];
    let passed: Vec<_> = plans
        .iter()
        .filter(|(_, ops)| status(ops) != PlanStatus::Fail)
        .map(|(name, _)| *name)
        .collect();
    assert!(passed.is_empty(), "{passed:?}");
}

/// `a` may not use `b`. `f` -> `i` already violates that; merging both files
/// into sibling modules leaves only a module edge under `a/m1` -> `b/m0`.
fn after_two_merges(extra: Option<SimOp>) -> PlanStatus {
    let g = build(
        &[
            ("a", M, None),
            ("a/m0", M, Some("a")),
            ("a/m0/f.ts", F, Some("a/m0")),
            ("a/m1", M, Some("a")),
            ("a/m1/g.ts", F, Some("a/m1")),
            ("b", M, None),
            ("b/m0", M, Some("b")),
            ("b/m0/h.ts", F, Some("b/m0")),
            ("b/m1", M, Some("b")),
            ("b/m1/i.ts", F, Some("b/m1")),
        ],
        &[("a/m0/f.ts", "b/m1/i.ts")],
    );
    let layer = |name: &str| LayerConfig {
        name: name.into(),
        contains: vec![format!("{name}/**")],
        may_depend_on: vec![],
        origin: LayerOrigin::Declared,
    };
    let mut ops = vec![merge("a/m1", "a/m0/f.ts"), merge("b/m0", "b/m1/i.ts")];
    ops.extend(extra);
    run(&g, &ops, &[layer("a"), layer("b")], DenyCycles::Off, &[]).status
}

#[test]
fn two_merges_that_leave_only_a_module_edge_pass() {
    assert_eq!(after_two_merges(None), PlanStatus::Pass);
}

#[test]
fn two_merges_plus_a_new_violating_edge_fail() {
    for extra in [add_edge("a/m1/g.ts", "b/m0/h.ts"), add_edge("a/m0", "b/m0")] {
        assert_eq!(
            after_two_merges(Some(extra.clone())),
            PlanStatus::Fail,
            "{extra:?}"
        );
    }
}

/// 4000 files under one folder `depth` levels below `a`, with a violating edge.
fn deep_project(depth: usize) -> Graph {
    let mut nodes = vec![("a".to_string(), M, None::<String>)];
    let mut folder = "a".to_string();
    for _ in 0..depth {
        let child = format!("{folder}/d");
        nodes.push((child.clone(), M, Some(folder)));
        folder = child;
    }
    nodes.push(("b".into(), M, None));
    nodes.push(("b/x.ts".into(), F, Some("b".into())));
    nodes.push(("c".into(), M, None));
    let files: Vec<String> = (0..4000).map(|i| format!("{folder}/f{i}.ts")).collect();
    for file in &files {
        nodes.push((file.clone(), F, Some(folder.clone())));
    }
    let nodes: Vec<_> = nodes
        .iter()
        .map(|(n, k, p)| (n.as_str(), *k, p.as_deref()))
        .collect();
    build(&nodes, &[(files[0].as_str(), "b/x.ts")])
}

#[test]
fn validate_plan_does_not_walk_the_folder_depth_per_file() {
    let layer = |name: &str| LayerConfig {
        name: name.into(),
        contains: vec![format!("{name}/**")],
        may_depend_on: vec![],
        origin: LayerOrigin::Declared,
    };
    let layers = [layer("a"), layer("b")];
    let ops = [move_to("b/x.ts", "c")];
    let (shallow, deep) = (deep_project(8), deep_project(320));
    let check = |g: &Graph| {
        run(g, &ops, &layers, DenyCycles::Off, &[]);
    };
    let (small, large) = fastest_pair(3, || check(&shallow), || check(&deep));
    // Names are 40x longer when deep, so copying them alone costs a few times more.
    assert!(small >= MIN_SMALL_SECS, "small run too short: {small}s");
    assert!(
        large / small < 8.0,
        "40x depth took {:.1}x CPU ({small}s -> {large}s)",
        large / small
    );
}
