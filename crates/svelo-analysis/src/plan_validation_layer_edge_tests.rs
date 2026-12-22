//! `validate_plan`: a layer edge is new by its file edges, not by the view
//! modules they happen to sit in.

use svelo_core::{DenyCycles, Graph, LayerConfig, LayerOrigin};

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
