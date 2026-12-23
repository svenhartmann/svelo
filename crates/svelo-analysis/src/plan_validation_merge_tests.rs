//! `validate_plan`: a merge moves existing violations to the survivor (R6).

use svelo_core::{DenyCycles, DependencyRule, Graph, LayerConfig, LayerOrigin};

use crate::plan_validation::{PlanStatus, PlanValidation};
use crate::plan_validation_identity_tests::{
    F, M, add_edge, rule_project, run, three_cycle, violated_pair,
};
use crate::plan_validation_tests::build;
use crate::simulate::SimOp;

fn merge(survivor: &str, absorbed: &str) -> SimOp {
    SimOp::Merge {
        survivor: survivor.into(),
        absorbed: absorbed.into(),
    }
}

fn assert_nothing_new(res: &PlanValidation) {
    assert_eq!(res.status, PlanStatus::Pass, "{res:?}");
    assert!(res.introduced_findings.is_empty(), "{res:?}");
}

fn layer(name: &str, may_depend_on: &[&str]) -> LayerConfig {
    LayerConfig {
        name: name.into(),
        contains: vec![format!("{name}/**")],
        may_depend_on: may_depend_on.iter().map(|n| n.to_string()).collect(),
        origin: LayerOrigin::Declared,
    }
}

/// `core/old` already depends on `app`; `core/mid` and `core/clean` do not.
fn mergeable() -> Graph {
    build(
        &[
            ("app", M, None),
            ("app/x", M, Some("app")),
            ("app/x/x.ts", F, Some("app/x")),
            ("core", M, None),
            ("core/old", M, Some("core")),
            ("core/old/o.ts", F, Some("core/old")),
            ("core/mid", M, Some("core")),
            ("core/mid/m.ts", F, Some("core/mid")),
            ("core/clean", M, Some("core")),
            ("core/clean/c.ts", F, Some("core/clean")),
            ("lib", M, None),
            ("lib/l", M, Some("lib")),
            ("lib/l/l.ts", F, Some("lib/l")),
        ],
        &[("core/old/o.ts", "app/x/x.ts")],
    )
}

#[test]
fn merging_a_violation_into_a_clean_module_of_the_same_layer_passes() {
    let layers = [layer("app", &[]), layer("core", &[])];
    for ops in [
        vec![merge("core/clean", "core/old")],
        vec![
            merge("core/mid", "core/old"),
            merge("core/clean", "core/mid"),
        ],
    ] {
        assert_nothing_new(&run(&mergeable(), &ops, &layers, DenyCycles::Off, &[]));
    }
}

#[test]
fn merging_a_violation_into_a_forbidding_layer_fails() {
    let layers = [layer("app", &[]), layer("core", &[]), layer("lib", &[])];
    let ops = [merge("lib/l", "core/old")];
    let res = run(&mergeable(), &ops, &layers, DenyCycles::Off, &[]);
    assert_eq!(res.status, PlanStatus::Fail, "{res:?}");
}

#[test]
fn merging_a_rule_violating_file_passes() {
    let rules = [DependencyRule {
        name: "no-q".into(),
        from: vec!["**/a/**".into()],
        to: vec!["q/**".into()],
        ..Default::default()
    }];
    let ops = [merge("p/a/free.ts", "p/a/a.ts")];
    assert_nothing_new(&run(&rule_project(), &ops, &[], DenyCycles::Off, &rules));
}

#[test]
fn merging_a_cycle_member_into_an_outside_module_keeps_the_cycle_known() {
    let ops = [merge("q/d", "p/a")];
    assert_nothing_new(&run(&three_cycle(), &ops, &[], DenyCycles::File, &[]));
}

#[test]
fn merge_that_closes_a_new_cycle_fails() {
    let mut g = three_cycle();
    g.edges.clear();
    let g = crate::simulate::apply_ops(
        &g,
        &[
            add_edge("p/a/a.ts", "q/c/c.ts"),
            add_edge("q/c/c.ts", "q/d/d.ts"),
        ],
    )
    .expect("edges");
    let res = run(&g, &[merge("p/a", "q/d")], &[], DenyCycles::Module, &[]);
    assert_eq!(res.status, PlanStatus::Fail, "{res:?}");
}

#[test]
fn a_single_new_layer_edge_is_named_in_the_singular() {
    let (g, layers) = violated_pair();
    let ops = [add_edge("core/m000/f.ts", "app/billing/a.ts")];
    let res = run(&g, &ops, &layers, DenyCycles::Off, &[]);
    assert!(
        res.introduced_findings[0].message.ends_with("(1 new edge)"),
        "{res:?}"
    );
}

/// The edge runs against the name order, so `nodes` only come out as
/// `from, to` while the direction is read from the rule message.
fn assert_direction(message: &str) {
    let rules = [DependencyRule {
        name: "back".into(),
        from: vec!["q/**".into()],
        to: vec!["p/**".into()],
        message: message.into(),
        ..Default::default()
    }];
    let ops = [add_edge("q/c/c.ts", "p/a/free.ts")];
    let res = run(&rule_project(), &ops, &[], DenyCycles::Off, &rules);
    assert_eq!(
        res.introduced_findings[0].nodes,
        ["q/c/c.ts", "p/a/free.ts"],
        "{res:?}"
    );
}

#[test]
fn direction_is_read_from_the_default_rule_message() {
    assert_direction("");
}

#[test]
fn direction_is_read_from_the_custom_rule_message() {
    assert_direction("keep apart");
}
