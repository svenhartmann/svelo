//! `verify-brief` maps relocated names back before comparing baselines (R6).

use svelo_core::{Cut, DenyCycles, DependencyRule, Graph, NodeKind};

use crate::refactoring_brief::{BriefMeta, RefactoringBrief, build_refactoring_brief};
use crate::refactoring_brief_tests::{build, declared_layers};
use crate::refactoring_brief_verify::{
    BriefCheckStatus, BriefVerificationResult, verify_refactoring_brief,
};
use crate::simulate::{SimOp, apply_ops};

const M: NodeKind = NodeKind::Module;
const F: NodeKind = NodeKind::File;

fn move_to(node: &str, new_parent: &str) -> SimOp {
    SimOp::MoveNode {
        node: node.into(),
        new_parent: new_parent.into(),
    }
}

fn add_edge(from: &str, to: &str) -> SimOp {
    SimOp::AddEdge {
        from: from.into(),
        to: to.into(),
    }
}

fn brief(g: &Graph, ops: &[SimOp], rules: &[DependencyRule], deny: DenyCycles) -> RefactoringBrief {
    let meta = BriefMeta {
        view_depth: 1,
        deny_cycles: deny,
        ..Default::default()
    };
    build_refactoring_brief(g, &Cut::at_depth(g, 1), ops, &[], rules, meta).expect("brief")
}

/// Verify `brief` against `g` with `ops` applied (the brief's ops plus any drift).
fn verify(
    brief: &RefactoringBrief,
    g: &Graph,
    ops: &[SimOp],
    rules: &[DependencyRule],
) -> BriefVerificationResult {
    let after = apply_ops(g, ops).expect("ops");
    verify_refactoring_brief(brief, &after, &Cut::at_depth(&after, 1), &[], rules).expect("verify")
}

fn failed(res: &BriefVerificationResult, check: &str) -> usize {
    res.checks
        .iter()
        .filter(|c| c.check == check && c.status == BriefCheckStatus::Fail)
        .count()
}

/// 3-cycle `p/a -> p/b -> q/c -> p/a`; `q/d` and the empty `r` stay outside.
fn three_cycle() -> Graph {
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

#[test]
fn moved_member_of_a_cycle_verifies() {
    let g = three_cycle();
    let ops = [move_to("p/a", "r")];
    let res = verify(&brief(&g, &ops, &[], DenyCycles::Module), &g, &ops, &[]);
    assert_eq!(res.status, BriefCheckStatus::Pass, "{res:?}");
}

#[test]
fn nested_move_keeps_intra_module_file_cycle_known() {
    let g = build(
        &[
            ("p", M, None),
            ("p/outer", M, Some("p")),
            ("p/outer/y.ts", F, Some("p/outer")),
            ("p/outer/inner", M, Some("p/outer")),
            ("p/outer/inner/x.ts", F, Some("p/outer/inner")),
            ("r", M, None),
        ],
        &[
            ("p/outer/inner/x.ts", "p/outer/y.ts"),
            ("p/outer/y.ts", "p/outer/inner/x.ts"),
        ],
    );
    let ops = [move_to("p/outer", "r")];
    let res = verify(&brief(&g, &ops, &[], DenyCycles::File), &g, &ops, &[]);
    assert_eq!(res.status, BriefCheckStatus::Pass, "{res:?}");
}

#[test]
fn moved_cycle_that_grows_fails_verification() {
    let g = three_cycle();
    let ops = [move_to("p/a", "r")];
    let b = brief(&g, &ops, &[], DenyCycles::Module);
    let drifted = [
        move_to("p/a", "r"),
        add_edge("q/c/c.ts", "q/d/d.ts"),
        add_edge("q/d/d.ts", "r/a/a.ts"),
    ];
    let res = verify(&b, &g, &drifted, &[]);
    assert_eq!(failed(&res, "no_new_cycles"), 1, "{res:?}");
}

fn rule(from: &str) -> DependencyRule {
    DependencyRule {
        name: "no-q".into(),
        from: vec![from.into()],
        to: vec!["q/**".into()],
        ..Default::default()
    }
}

fn rule_project() -> Graph {
    let mut g = three_cycle();
    g.edges.clear();
    apply_ops(&g, &[add_edge("p/a/a.ts", "q/c/c.ts")]).expect("edge")
}

#[test]
fn moved_dependency_rule_violation_verifies_and_new_one_is_reported_once() {
    let g = rule_project();
    let rules = [rule("**/a/**")];
    let ops = [move_to("p/a", "r")];
    let b = brief(&g, &ops, &rules, DenyCycles::Module);
    let res = verify(&b, &g, &ops, &rules);
    assert_eq!(res.status, BriefCheckStatus::Pass, "{res:?}");

    let drifted = [move_to("p/a", "r"), add_edge("r/a/free.ts", "q/c/c.ts")];
    let res = verify(&b, &g, &drifted, &rules);
    assert_eq!(failed(&res, "no_new_dependency_violations"), 1, "{res:?}");
}

#[test]
fn move_into_a_rule_zone_fails_verification() {
    let g = rule_project();
    let rules = [rule("r/**")];
    let ops = [move_to("p/a", "r")];
    let res = verify(
        &brief(&g, &ops, &rules, DenyCycles::Module),
        &g,
        &ops,
        &rules,
    );
    assert_eq!(failed(&res, "no_new_dependency_violations"), 1, "{res:?}");
}

/// `app/xy` only shares a string prefix with the relocated `app/x`; mapping
/// it back to `domain/xy` would hide the new cycle behind the old one.
#[test]
fn name_prefix_lookalike_is_not_mapped_back() {
    let g = build(
        &[
            ("domain", M, None),
            ("domain/x", M, Some("domain")),
            ("domain/x/x.ts", F, Some("domain/x")),
            ("domain/xy", M, Some("domain")),
            ("domain/xy/f.ts", F, Some("domain/xy")),
            ("app", M, None),
            ("app/xy", M, Some("app")),
            ("app/xy/f.ts", F, Some("app/xy")),
            ("q", M, None),
            ("q/c", M, Some("q")),
            ("q/c/c.ts", F, Some("q/c")),
        ],
        &[
            ("domain/xy/f.ts", "q/c/c.ts"),
            ("q/c/c.ts", "domain/xy/f.ts"),
        ],
    );
    let ops = [move_to("domain/x", "app")];
    let b = brief(&g, &ops, &[], DenyCycles::Module);
    let drifted = [
        move_to("domain/x", "app"),
        SimOp::CutEdge {
            from: "domain/xy".into(),
            to: "q/c".into(),
        },
        add_edge("app/xy/f.ts", "q/c/c.ts"),
        add_edge("q/c/c.ts", "app/xy/f.ts"),
    ];
    let res = verify(&b, &g, &drifted, &[]);
    assert_eq!(failed(&res, "no_new_cycles"), 1, "{res:?}");
}

#[test]
fn merge_is_not_mapped_back() {
    let g = three_cycle();
    let ops = [SimOp::Merge {
        survivor: "q/d".into(),
        absorbed: "p/a".into(),
    }];
    let res = verify(&brief(&g, &ops, &[], DenyCycles::Module), &g, &ops, &[]);
    assert_eq!(failed(&res, "no_new_cycles"), 1, "{res:?}");
}

#[test]
fn layer_pair_key_stays_coarse_in_verify_brief() {
    let g = build(
        &[
            ("app", M, None),
            ("app/a.ts", F, Some("app")),
            ("lib", M, None),
            ("lib/old.ts", F, Some("lib")),
            ("lib/new.ts", F, Some("lib")),
        ],
        &[("lib/old.ts", "app/a.ts")],
    );
    let layers = declared_layers();
    let cut = Cut::at_depth(&g, 1);
    let ops = [SimOp::AddNode {
        node: "lib/extra.ts".into(),
        kind: None,
    }];
    let meta = BriefMeta {
        view_depth: 1,
        ..Default::default()
    };
    let b = build_refactoring_brief(&g, &cut, &ops, &layers, &[], meta).expect("brief");
    let after = apply_ops(&g, &[ops[0].clone(), add_edge("lib/new.ts", "app/a.ts")]).expect("ops");
    let res = verify_refactoring_brief(&b, &after, &Cut::at_depth(&after, 1), &layers, &[])
        .expect("verify");
    assert_eq!(failed(&res, "no_new_layer_violations"), 0, "{res:?}");
}

fn cut_edge(from: &str, to: &str) -> SimOp {
    SimOp::CutEdge {
        from: from.into(),
        to: to.into(),
    }
}

/// Two 2-cycles: `p/a <-> q/c` and `p/b <-> q/d`.
fn two_cycles() -> Graph {
    let mut g = three_cycle();
    g.edges.clear();
    apply_ops(
        &g,
        &[
            add_edge("p/a/a.ts", "q/c/c.ts"),
            add_edge("q/c/c.ts", "p/a/a.ts"),
            add_edge("p/b/b.ts", "q/d/d.ts"),
            add_edge("q/d/d.ts", "p/b/b.ts"),
        ],
    )
    .expect("edges")
}

#[test]
fn moving_instead_of_cutting_a_target_cycle_fails_verification() {
    let g = two_cycles();
    let ops = [cut_edge("p/a", "q/c"), move_to("p/a", "r")];
    let b = brief(&g, &ops, &[], DenyCycles::Module);
    let res = verify(&b, &g, &ops[1..], &[]);
    assert_eq!(failed(&res, "resolved_cycle"), 1, "{res:?}");
}

#[test]
fn moved_cycle_that_the_brief_does_not_resolve_still_passes() {
    let g = two_cycles();
    let ops = [cut_edge("p/b", "q/d"), move_to("p/a", "r")];
    let res = verify(&brief(&g, &ops, &[], DenyCycles::Module), &g, &ops, &[]);
    assert_eq!(res.status, BriefCheckStatus::Pass, "{res:?}");
}
