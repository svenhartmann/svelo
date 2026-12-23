//! `validate_plan` compares findings by stable `NodeId`, not by name (R6).

use svelo_core::{
    Cut, DenyCycles, DependencyRule, Graph, LayerConfig, LayerOrigin, NodeKind, ReviewConfig,
};

use crate::plan_validation::{
    PlanFindingKind, PlanRules, PlanStatus, PlanValidation, validate_plan,
};
use crate::plan_validation_tests::build;
use crate::simulate::{SimOp, simulate};

pub(crate) const M: NodeKind = NodeKind::Module;
pub(crate) const F: NodeKind = NodeKind::File;

/// 3-cycle `p/a -> p/b -> q/c -> p/a`; `q/d` and the empty `r` stay outside.
pub(crate) fn three_cycle() -> Graph {
    build(
        &[
            ("p", M, None),
            ("p/a", M, Some("p")),
            ("p/a/a.ts", F, Some("p/a")),
            ("p/a/free.ts", F, Some("p/a")),
            ("p/b", M, Some("p")),
            ("p/b/b.ts", F, Some("p/b")),
            ("q", M, None),
            ("q/c", M, Some("q")),
            ("q/c/c.ts", F, Some("q/c")),
            ("q/d", M, Some("q")),
            ("q/d/d.ts", F, Some("q/d")),
            ("r", M, None),
        ],
        &[
            ("p/a/a.ts", "p/b/b.ts"),
            ("p/b/b.ts", "q/c/c.ts"),
            ("q/c/c.ts", "p/a/a.ts"),
        ],
    )
}

fn move_to(node: &str, new_parent: &str) -> SimOp {
    SimOp::MoveNode {
        node: node.into(),
        new_parent: new_parent.into(),
    }
}

pub(crate) fn add_edge(from: &str, to: &str) -> SimOp {
    SimOp::AddEdge {
        from: from.into(),
        to: to.into(),
    }
}

pub(crate) fn run(
    g: &Graph,
    ops: &[SimOp],
    layers: &[LayerConfig],
    deny_cycles: DenyCycles,
    dependency_rules: &[DependencyRule],
) -> PlanValidation {
    validate_plan(
        g,
        &Cut::at_depth(g, 1),
        ops,
        layers,
        &PlanRules {
            deny_cycles,
            dependency_rules,
        },
        &ReviewConfig::default(),
    )
    .expect("valid plan")
}

fn assert_unchanged(res: &PlanValidation) {
    assert_eq!(res.status, PlanStatus::Pass, "{res:?}");
    assert!(res.introduced_findings.is_empty(), "{res:?}");
    assert!(res.resolved_findings.is_empty(), "{res:?}");
}

#[test]
fn moving_a_member_of_a_three_cycle_passes() {
    for scope in [DenyCycles::Module, DenyCycles::File] {
        let res = run(&three_cycle(), &[move_to("p/a", "r")], &[], scope, &[]);
        assert_eq!((res.scc_count_before, res.scc_count_after), (1, 1));
        assert_unchanged(&res);
    }
}

#[test]
fn move_plus_new_edge_inside_the_same_cycle_passes() {
    let ops = [move_to("p/a", "r"), add_edge("r/a/a.ts", "q/c/c.ts")];
    assert_unchanged(&run(&three_cycle(), &ops, &[], DenyCycles::Module, &[]));
}

#[test]
fn nested_module_move_keeps_module_and_file_cycles_known() {
    let g = build(
        &[
            ("p", M, None),
            ("p/outer", M, Some("p")),
            ("p/outer/y.ts", F, Some("p/outer")),
            ("p/outer/inner", M, Some("p/outer")),
            ("p/outer/inner/x.ts", F, Some("p/outer/inner")),
            ("q", M, None),
            ("q/m", M, Some("q")),
            ("q/m/z.ts", F, Some("q/m")),
            ("r", M, None),
        ],
        &[
            ("p/outer/inner/x.ts", "p/outer/y.ts"),
            ("p/outer/y.ts", "q/m/z.ts"),
            ("q/m/z.ts", "p/outer/inner/x.ts"),
        ],
    );
    assert_unchanged(&run(
        &g,
        &[move_to("p/outer", "r")],
        &[],
        DenyCycles::File,
        &[],
    ));
}

#[test]
fn moved_cycle_that_grows_fails() {
    let ops = [
        move_to("p/a", "r"),
        add_edge("q/c/c.ts", "q/d/d.ts"),
        add_edge("q/d/d.ts", "r/a/a.ts"),
    ];
    let res = run(&three_cycle(), &ops, &[], DenyCycles::Module, &[]);
    assert_eq!(res.status, PlanStatus::Fail);
    assert_eq!(res.introduced_findings.len(), 1, "{res:?}");
    assert_eq!(res.introduced_findings[0].nodes.len(), 4);
}

#[test]
fn merge_inside_a_cycle_passes() {
    let ops = [SimOp::Merge {
        survivor: "p/b".into(),
        absorbed: "p/a".into(),
    }];
    let res = run(&three_cycle(), &ops, &[], DenyCycles::Module, &[]);
    assert_eq!(res.status, PlanStatus::Pass, "{res:?}");
    assert!(res.introduced_findings.is_empty(), "{res:?}");
}

const NEW_EDGES: usize = 237;

/// `core` may not depend on `app`; `core/a_old` already does. `NEW_EDGES`
/// further `core/mNNN` modules are free to add the same kind of edge.
pub(crate) fn violated_pair() -> (Graph, Vec<LayerConfig>) {
    let mut names: Vec<(String, NodeKind, Option<String>)> = vec![
        ("app".into(), M, None),
        ("app/billing".into(), M, Some("app".into())),
        ("app/billing/a.ts".into(), F, Some("app/billing".into())),
        ("core".into(), M, None),
        ("core/a_old".into(), M, Some("core".into())),
        ("core/a_old/f.ts".into(), F, Some("core/a_old".into())),
        ("lib".into(), M, None),
    ];
    for i in 0..NEW_EDGES {
        let module = format!("core/m{i:03}");
        names.push((module.clone(), M, Some("core".into())));
        names.push((format!("{module}/f.ts"), F, Some(module)));
    }
    let nodes: Vec<_> = names
        .iter()
        .map(|(n, k, p)| (n.as_str(), *k, p.as_deref()))
        .collect();
    let g = build(&nodes, &[("core/a_old/f.ts", "app/billing/a.ts")]);
    let layer = |name: &str| LayerConfig {
        name: name.into(),
        contains: vec![format!("{name}/**")],
        may_depend_on: vec![],
        origin: LayerOrigin::Declared,
    };
    (g, vec![layer("app"), layer("core")])
}

fn new_forbidden(count: usize) -> Vec<SimOp> {
    (0..count)
        .map(|i| add_edge(&format!("core/m{i:03}/f.ts"), "app/billing/a.ts"))
        .collect()
}

#[test]
fn new_edge_in_already_violated_layer_pair_fails_with_one_finding() {
    let (g, layers) = violated_pair();
    let res = run(&g, &new_forbidden(1), &layers, DenyCycles::Off, &[]);
    assert_eq!(res.status, PlanStatus::Fail, "{res:?}");
    assert_eq!(res.introduced_findings.len(), 1, "{res:?}");
    let finding = &res.introduced_findings[0];
    assert_eq!(finding.kind, PlanFindingKind::LayerViolation);
    let number = finding.id.strip_prefix("layer-").expect("layer-N id");
    assert!(number.parse::<u32>().is_ok(), "{}", finding.id);
    assert_eq!(finding.nodes, ["core/m000", "app/billing"]);

    // `simulate` keeps its layer-pair identity (guard).
    let delta = simulate(&g, &Cut::at_depth(&g, 1), &new_forbidden(1), &layers).expect("simulate");
    assert!(delta.introduced_findings.is_empty(), "{delta:?}");
}

#[test]
fn many_new_edges_in_one_layer_pair_are_capped_and_counted() {
    let (g, layers) = violated_pair();
    let ops = new_forbidden(NEW_EDGES);
    let res = run(&g, &ops, &layers, DenyCycles::Off, &[]);
    assert_eq!(res.status, PlanStatus::Fail, "{res:?}");
    assert_eq!(res.introduced_findings.len(), 1, "{res:?}");
    let finding = &res.introduced_findings[0];
    assert_eq!(finding.nodes.len(), 20, "10 edges as src, tgt pairs");
    assert!(!finding.nodes.iter().any(|n| n == "core/a_old"));
    assert!(
        finding.message.contains(&NEW_EDGES.to_string()),
        "{}",
        finding.message
    );
}

#[test]
fn moving_a_violating_module_within_its_layer_passes() {
    let (g, layers) = violated_pair();
    let ops = [move_to("core/a_old", "core/m000")];
    assert_unchanged(&run(&g, &ops, &layers, DenyCycles::Off, &[]));
}

fn rule(from: &str) -> DependencyRule {
    DependencyRule {
        name: "no-q".into(),
        from: vec![from.into()],
        to: vec!["q/**".into()],
        ..Default::default()
    }
}

/// `p/a/a.ts -> q/c/c.ts` violates `rule`, without any cycle.
pub(crate) fn rule_project() -> Graph {
    let mut g = three_cycle();
    g.edges.clear();
    crate::simulate::apply_ops(&g, &[add_edge("p/a/a.ts", "q/c/c.ts")]).expect("edge")
}

#[test]
fn moving_a_dependency_rule_violation_passes() {
    let rules = [rule("**/a/**")];
    let res = run(
        &rule_project(),
        &[move_to("p/a", "r")],
        &[],
        DenyCycles::Module,
        &rules,
    );
    assert_unchanged(&res);
}

#[test]
fn move_plus_new_rule_violation_reports_only_the_new_one() {
    let rules = [rule("**/a/**")];
    let ops = [move_to("p/a", "r"), add_edge("r/a/free.ts", "q/c/c.ts")];
    let res = run(&rule_project(), &ops, &[], DenyCycles::Module, &rules);
    assert_eq!(res.status, PlanStatus::Fail);
    assert_eq!(res.introduced_findings.len(), 1, "{res:?}");
    assert_eq!(
        res.introduced_findings[0].nodes,
        ["r/a/free.ts", "q/c/c.ts"]
    );
    assert!(res.resolved_findings.is_empty(), "{res:?}");
}

#[test]
fn moving_into_a_rule_zone_fails() {
    let rules = [rule("r/**")];
    let res = run(
        &rule_project(),
        &[move_to("p/a", "r")],
        &[],
        DenyCycles::Module,
        &rules,
    );
    assert_eq!(res.status, PlanStatus::Fail);
    assert_eq!(res.introduced_findings.len(), 1, "{res:?}");
}

/// Both directions of one pair are different violations, with and without a
/// custom rule message.
#[test]
fn reverse_direction_of_a_violating_pair_is_a_new_finding() {
    for message in ["", "keep apart"] {
        let rules = [DependencyRule {
            name: "no:mutual".into(),
            from: vec!["**".into()],
            to: vec!["**".into()],
            message: message.into(),
            ..Default::default()
        }];
        let ops = [move_to("p/a", "r"), add_edge("q/c/c.ts", "r/a/a.ts")];
        let res = run(&rule_project(), &ops, &[], DenyCycles::Off, &rules);
        let new: Vec<_> = res
            .introduced_findings
            .iter()
            .filter(|f| f.kind == PlanFindingKind::DependencyRule)
            .collect();
        assert_eq!(new.len(), 1, "{res:?}");
        assert_eq!(new[0].nodes, ["q/c/c.ts", "r/a/a.ts"]);
    }
}
