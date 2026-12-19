//! Unit tests for Ticket 05: cycle-safe O(V + E) BFS, direction separation,
//! depth/budget caps, SHA-256 revision, lazy analyzer planning and CPU-time linearity.
use crate::impact::graph_builder::ImpactGraph;
use crate::impact::target::ImpactOptions;
use crate::impact::traverse::{
    RequiredAnalyzers, TraverseParams, compute_revision, traverse_impact,
};
use std::collections::BTreeMap;
use svelo_core::{
    EdgeProvenance, ImpactDirection, ImpactEdgeRelation, ImpactGapKind, ImpactLayer,
    ImpactNodeKind, ImpactQueryDirection, ImpactTarget,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

fn params_for(seeds: Vec<usize>, options: ImpactOptions) -> TraverseParams {
    TraverseParams {
        seeds,
        requested: vec!["seed".into()],
        base: None,
        base_commit: None,
        projects: vec![],
        options,
        analyzers: BTreeMap::from([("graph".into(), "ready".into())]),
        extra_gaps: vec![],
    }
}

#[test]
fn cyclic_graphs_across_code_service_event_and_ui_terminate_deterministically() {
    let mut g = ImpactGraph::new(None);
    // Code cycle: a <-> b
    let fa = g.ensure_node(
        "file:a.ts",
        ImpactNodeKind::File,
        "a.ts",
        Some("a.ts".into()),
        None,
    );
    let fb = g.ensure_node(
        "file:b.ts",
        ImpactNodeKind::File,
        "b.ts",
        Some("b.ts".into()),
        None,
    );
    g.add_edge(
        fb,
        fa,
        ImpactEdgeRelation::Imports,
        EdgeProvenance::StaticImport,
        None,
    );
    g.add_edge(
        fa,
        fb,
        ImpactEdgeRelation::Imports,
        EdgeProvenance::StaticImport,
        None,
    );
    // Service cycle: s1 -> s2 -> s1
    let s1 = g.ensure_node("service:s1", ImpactNodeKind::Service, "s1", None, None);
    let s2 = g.ensure_node("service:s2", ImpactNodeKind::Service, "s2", None, None);
    g.add_edge(
        s1,
        fa,
        ImpactEdgeRelation::Imports,
        EdgeProvenance::ServiceConfig,
        None,
    );
    g.add_edge(
        s2,
        s1,
        ImpactEdgeRelation::CallsService,
        EdgeProvenance::ServiceConfig,
        None,
    );
    g.add_edge(
        s1,
        s2,
        ImpactEdgeRelation::CallsService,
        EdgeProvenance::ServiceConfig,
        None,
    );
    // Event ping-pong: e1 <-> e2
    let e1 = g.ensure_node("event:Ping", ImpactNodeKind::Event, "Ping", None, None);
    let e2 = g.ensure_node("event:Pong", ImpactNodeKind::Event, "Pong", None, None);
    g.add_edge(
        e1,
        s1,
        ImpactEdgeRelation::PublishesEvent,
        EdgeProvenance::EventChain,
        None,
    );
    g.add_edge(
        e2,
        e1,
        ImpactEdgeRelation::HandlesEvent,
        EdgeProvenance::EventChain,
        None,
    );
    g.add_edge(
        e1,
        e2,
        ImpactEdgeRelation::HandlesEvent,
        EdgeProvenance::EventChain,
        None,
    );
    // UI loop: sc1 <-> sc2
    let sc1 = g.ensure_node("screen:home", ImpactNodeKind::Screen, "Home", None, None);
    let sc2 = g.ensure_node(
        "screen:detail",
        ImpactNodeKind::Screen,
        "Detail",
        None,
        None,
    );
    g.add_edge(
        sc1,
        e1,
        ImpactEdgeRelation::TriggersEndpoint,
        EdgeProvenance::UiBinding,
        None,
    );
    g.add_edge(
        sc2,
        sc1,
        ImpactEdgeRelation::NavigatesTo,
        EdgeProvenance::UiBinding,
        None,
    );
    g.add_edge(
        sc1,
        sc2,
        ImpactEdgeRelation::NavigatesTo,
        EdgeProvenance::UiBinding,
        None,
    );

    let opts = ImpactOptions {
        targets: vec!["file:a.ts".into()],
        direction: ImpactQueryDirection::Both,
        max_depth: 6,
        ..Default::default()
    };
    let r1 = traverse_impact(&mut g, params_for(vec![fa], opts.clone()));
    let r2 = traverse_impact(&mut g, params_for(vec![fa], opts));
    assert_eq!(r1, r2);
    assert_eq!(r1.nodes.len(), 8);
    assert_eq!(r1.revision.len(), 64);
    assert!(r1.revision.bytes().all(|b| b.is_ascii_hexdigit()));
}

#[test]
fn both_direction_never_mixes_downstream_and_upstream_paths() {
    // Chain: ui_screen -> api_file -> core_file -> db_table
    // Plus unrelated sibling: other_ui -> other_api -> core_file
    // Wait: to test non-mixing, build a diamond where `mid` depends on `dep` AND
    // `caller` depends on `mid`, and `sibling_caller` ALSO depends on `dep`.
    // Starting at `mid` with `both`:
    //   - downstream reaches `caller` (depth 1)
    //   - upstream reaches `dep` (depth 1)
    //   - MUST NOT walk upstream to `dep` and then downstream to `sibling_caller`!
    let mut g = ImpactGraph::new(None);
    let dep = g.ensure_node("table:orders", ImpactNodeKind::Table, "orders", None, None);
    let mid = g.ensure_node("file:mid.ts", ImpactNodeKind::File, "mid.ts", None, None);
    let caller = g.ensure_node("screen:mid", ImpactNodeKind::Screen, "Mid", None, None);
    let sibling = g.ensure_node(
        "file:sibling.ts",
        ImpactNodeKind::File,
        "sibling.ts",
        None,
        None,
    );
    g.add_edge(
        mid,
        dep,
        ImpactEdgeRelation::Reads,
        EdgeProvenance::SqlLiteral,
        None,
    );
    g.add_edge(
        caller,
        mid,
        ImpactEdgeRelation::TriggersEndpoint,
        EdgeProvenance::UiBinding,
        None,
    );
    g.add_edge(
        sibling,
        dep,
        ImpactEdgeRelation::Reads,
        EdgeProvenance::SqlLiteral,
        None,
    );

    let opts = ImpactOptions {
        targets: vec!["file:mid.ts".into()],
        direction: ImpactQueryDirection::Both,
        max_depth: 4,
        ..Default::default()
    };
    let report = traverse_impact(&mut g, params_for(vec![mid], opts));
    let ids: Vec<&str> = report.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(ids.contains(&"file:mid.ts"));
    assert!(ids.contains(&"table:orders"));
    assert!(ids.contains(&"screen:mid"));
    assert!(
        !ids.contains(&"file:sibling.ts"),
        "must not mix up+down directions: {ids:?}"
    );

    let dep_node = report
        .nodes
        .iter()
        .find(|n| n.id == "table:orders")
        .unwrap();
    let caller_node = report.nodes.iter().find(|n| n.id == "screen:mid").unwrap();
    assert_eq!(dep_node.direction, ImpactDirection::Upstream);
    assert_eq!(caller_node.direction, ImpactDirection::Downstream);
}

#[test]
fn depth_and_budget_caps_emit_exact_truncation_gaps_and_revision() {
    let mut g = ImpactGraph::new(None);
    let mut chain = Vec::new();
    for i in 0..6 {
        let idx = g.ensure_node(
            &format!("file:f{i}.ts"),
            ImpactNodeKind::File,
            format!("f{i}.ts"),
            None,
            None,
        );
        chain.push(idx);
    }
    for pair in chain.windows(2) {
        g.add_edge(
            pair[1],
            pair[0],
            ImpactEdgeRelation::Imports,
            EdgeProvenance::StaticImport,
            None,
        );
    }

    // Depth cap at 2 -> stops before f3..f5 and records TruncatedDepth.
    let depth_opts = ImpactOptions {
        targets: vec!["file:f0.ts".into()],
        max_depth: 2,
        ..Default::default()
    };
    let r_depth = traverse_impact(&mut g, params_for(vec![chain[0]], depth_opts));
    assert_eq!(r_depth.nodes.len(), 3);
    assert!(!r_depth.coverage.complete);
    assert_eq!(r_depth.coverage.truncated_branches, 1);
    assert!(
        r_depth
            .gaps
            .iter()
            .any(|g| g.kind == ImpactGapKind::TruncatedDepth)
    );
    assert_eq!(r_depth.revision, compute_revision(&r_depth));

    // Node budget cap at 2 -> stops after 1 neighbor and records TruncatedBudget.
    let budget_opts = ImpactOptions {
        targets: vec!["file:f0.ts".into()],
        max_depth: 6,
        max_nodes: 2,
        ..Default::default()
    };
    let r_budget = traverse_impact(&mut g, params_for(vec![chain[0]], budget_opts));
    assert_eq!(r_budget.nodes.len(), 2);
    assert!(!r_budget.coverage.complete);
    assert!(r_budget.coverage.truncated_branches >= 1);
    assert!(
        r_budget
            .gaps
            .iter()
            .any(|g| g.kind == ImpactGapKind::TruncatedBudget)
    );
    assert_ne!(r_depth.revision, r_budget.revision);
}

#[test]
fn lazy_analyzer_plan_skips_excluded_layers_and_depth_zero() {
    let code_only = ImpactOptions {
        targets: vec!["file:src/a.ts".into()],
        layers: vec![ImpactLayer::Code],
        ..Default::default()
    };
    let targets = code_only.validate().unwrap();
    let plan = RequiredAnalyzers::plan(&code_only, &targets);
    assert!(plan.graph && plan.calls);
    assert!(!plan.services && !plan.domain && !plan.ui_flow && !plan.contracts && !plan.tests);

    let depth_zero = ImpactOptions {
        targets: vec!["table:orders".into()],
        max_depth: 0,
        ..Default::default()
    };
    let t0 = vec![ImpactTarget::parse("table:orders").unwrap()];
    let p0 = RequiredAnalyzers::plan(&depth_zero, &t0);
    assert!(p0.services);
    assert!(!p0.graph && !p0.calls && !p0.domain && !p0.ui_flow && !p0.contracts && !p0.tests);
}

fn build_linear_dag(n: usize) -> (ImpactGraph, usize) {
    let mut g = ImpactGraph::new(None);
    let seed = g.ensure_node("file:n0.ts", ImpactNodeKind::File, "n0.ts", None, None);
    for i in 1..n {
        let cur = g.ensure_node(
            &format!("file:n{i}.ts"),
            ImpactNodeKind::File,
            format!("n{i}.ts"),
            None,
            None,
        );
        let parent = (i - 1) / 3;
        g.add_edge(
            cur,
            parent,
            ImpactEdgeRelation::Imports,
            EdgeProvenance::StaticImport,
            None,
        );
    }
    (g, seed)
}

#[test]
fn bfs_scales_linearly_in_cpu_time() {
    let (mut g_small, s_small) = build_linear_dag(250);
    let (mut g_large, s_large) = build_linear_dag(1000);
    let opts = ImpactOptions {
        targets: vec!["file:n0.ts".into()],
        max_depth: 8,
        max_nodes: 2000,
        max_edges: 10_000,
        ..Default::default()
    };
    let (t_small, t_large) = fastest_pair(
        3,
        || {
            let r = traverse_impact(&mut g_small, params_for(vec![s_small], opts.clone()));
            std::hint::black_box(r.nodes.len());
        },
        || {
            let r = traverse_impact(&mut g_large, params_for(vec![s_large], opts.clone()));
            std::hint::black_box(r.nodes.len());
        },
    );
    assert!(
        t_small >= MIN_SMALL_SECS,
        "small CPU time {t_small}s < 20ms"
    );
    let ratio = t_large / t_small;
    // 4x input size: linear O(V + E) should stay well below quadratic (16x).
    assert!(
        ratio < 9.5,
        "expected near-linear O(V + E) scaling for 4x graph, got ratio={ratio:.2} (small={t_small:.4}s, large={t_large:.4}s)"
    );
}
