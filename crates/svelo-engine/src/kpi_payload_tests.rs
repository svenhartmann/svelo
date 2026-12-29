//! Unit and scaling tests for structural KPI wiring in `kpi_payload` (R5).

use std::collections::BTreeMap;
use std::hint::black_box;

use svelo_analysis::find_sccs;
use svelo_core::{Config, Edge, Graph, Node, NodeId, NodeKind};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::kpi_payload::{
    FileScans, compute_review_kpis_historical, compute_review_kpis_with_view,
};

fn build_graph(names: &[&str], edges: &[(&str, &str)]) -> Graph {
    let ids: BTreeMap<&str, NodeId> = names
        .iter()
        .enumerate()
        .map(|(i, &name)| (name, NodeId(i as u32)))
        .collect();
    let nodes = names
        .iter()
        .enumerate()
        .map(|(i, &name)| Node {
            id: NodeId(i as u32),
            name: name.to_string(),
            kind: NodeKind::File,
            parent: None,
            lang: None,
        })
        .collect();
    let edges = edges
        .iter()
        .map(|&(from, to)| Edge {
            from: ids[from],
            to: ids[to],
            refs: Vec::new(),
            count: None,
        })
        .collect();
    Graph {
        semantic: None,
        review_kpis: None,
        schema_version: 1,
        root: "/p".to_string(),
        nodes,
        edges,
    }
}

fn hub_graph() -> Graph {
    build_graph(
        &[
            "in0", "in1", "in2", "in3", "hub", "out0", "out1", "out2", "out3",
        ],
        &[
            ("in0", "hub"),
            ("in1", "hub"),
            ("in2", "hub"),
            ("in3", "hub"),
            ("hub", "out0"),
            ("hub", "out1"),
            ("hub", "out2"),
            ("hub", "out3"),
        ],
    )
}

fn build_disjoint_chains(chains: usize, name_pad: usize) -> Graph {
    let pad = "x".repeat(name_pad);
    let mut nodes = Vec::with_capacity(chains * 4);
    let mut edges = Vec::with_capacity(chains * 3);
    for c in 0..chains {
        let base = (c * 4) as u32;
        for step in 0..4u32 {
            nodes.push(Node {
                id: NodeId(base + step),
                name: format!("c{c:04}_{step}_{pad}"),
                kind: NodeKind::File,
                parent: None,
                lang: None,
            });
            if step > 0 {
                edges.push(Edge {
                    from: NodeId(base + step - 1),
                    to: NodeId(base + step),
                    refs: Vec::new(),
                    count: None,
                });
            }
        }
    }
    Graph {
        semantic: None,
        review_kpis: None,
        schema_version: 1,
        root: "/p".to_string(),
        nodes,
        edges,
    }
}

#[test]
fn compute_review_kpis_with_view_populates_structural_kpis_on_chain() {
    // SPEC: R5
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = Config::default();
    let chain = build_graph(
        &["a/x.rs", "b/x.rs", "c/x.rs", "d/x.rs"],
        &[
            ("a/x.rs", "b/x.rs"),
            ("b/x.rs", "c/x.rs"),
            ("c/x.rs", "d/x.rs"),
        ],
    );
    let kpis = compute_review_kpis_with_view(dir.path(), &cfg, &chain, FileScans::default(), None)
        .expect("chain kpis");
    let spc = kpis
        .system_propagation_cost
        .as_ref()
        .expect("chain system_propagation_cost");
    assert_eq!((spc.ccd, spc.nodes), (10, 4));
    assert!((spc.pc - 0.625).abs() < 1e-12, "pc={}", spc.pc);

    let dl = kpis
        .decoupling_level
        .as_ref()
        .expect("chain decoupling_level");
    assert_eq!(
        (
            dl.layers,
            dl.independent_modules,
            dl.design_rule_nodes,
            dl.total_nodes
        ),
        (4, 1, 3, 4)
    );
    assert!((dl.dl - 0.625).abs() < 1e-12, "dl={}", dl.dl);

    let cp = kpis.core_periphery.as_ref().expect("chain core_periphery");
    assert_eq!(
        (
            cp.core,
            cp.shared,
            cp.control,
            cp.periphery,
            cp.isolated,
            cp.total
        ),
        (0, 2, 2, 0, 0, 4)
    );
    assert!(kpis.hub_like_dependencies.is_empty());
}

#[test]
fn compute_review_kpis_with_view_populates_structural_kpis_on_star() {
    // SPEC: R5
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = Config::default();
    let star = build_graph(
        &["u1", "u2", "u3", "u4", "sink"],
        &[
            ("u1", "sink"),
            ("u2", "sink"),
            ("u3", "sink"),
            ("u4", "sink"),
        ],
    );
    let sccs = find_sccs(&star);
    let kpis = compute_review_kpis_with_view(
        dir.path(),
        &cfg,
        &star,
        FileScans::default(),
        Some((&star, &sccs)),
    )
    .expect("star kpis");
    let spc = kpis
        .system_propagation_cost
        .as_ref()
        .expect("star system_propagation_cost");
    assert_eq!((spc.ccd, spc.nodes), (9, 5));
    assert!((spc.pc - 0.36).abs() < 1e-12, "pc={}", spc.pc);

    let dl = kpis
        .decoupling_level
        .as_ref()
        .expect("star decoupling_level");
    assert!((dl.dl - 0.84).abs() < 1e-12, "dl={}", dl.dl);
    assert_eq!(
        (dl.independent_modules, dl.design_rule_nodes, dl.layers),
        (4, 1, 2)
    );

    let cp = kpis.core_periphery.as_ref().expect("star core_periphery");
    assert_eq!((cp.shared, cp.periphery, cp.total), (1, 4, 5));
    assert!(kpis.hub_like_dependencies.is_empty());
}

#[test]
fn compute_review_kpis_with_view_populates_structural_kpis_on_hub() {
    // SPEC: R5
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = Config::default();
    let hub = hub_graph();
    let sccs = find_sccs(&hub);
    let kpis = compute_review_kpis_with_view(
        dir.path(),
        &cfg,
        &hub,
        FileScans::default(),
        Some((&hub, &sccs)),
    )
    .expect("hub kpis");
    let spc = kpis
        .system_propagation_cost
        .as_ref()
        .expect("hub system_propagation_cost");
    assert_eq!((spc.ccd, spc.nodes), (33, 9));
    assert!((spc.pc - 33.0 / 81.0).abs() < 1e-12, "pc={}", spc.pc);
    assert!(kpis.decoupling_level.is_some());
    assert!(kpis.core_periphery.is_some());

    assert_eq!(kpis.hub_like_dependencies.len(), 1);
    let found = &kpis.hub_like_dependencies[0];
    assert_eq!(
        (
            found.module.as_str(),
            found.fan_in,
            found.fan_out,
            found.total_degree
        ),
        ("hub", 4, 4, 8)
    );
    assert!((found.balance_ratio - 1.0).abs() < 1e-12);
}

#[test]
fn compute_review_kpis_historical_populates_structural_kpis_matching_live() {
    // SPEC: R5
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = Config::default();

    for graph in [
        hub_graph(),
        build_graph(
            &["a", "b", "c", "d"],
            &[("a", "b"), ("b", "c"), ("c", "a"), ("c", "d")],
        ),
    ] {
        let sccs = find_sccs(&graph);
        let live = compute_review_kpis_with_view(
            dir.path(),
            &cfg,
            &graph,
            FileScans::default(),
            Some((&graph, &sccs)),
        )
        .expect("live kpis");
        let hist =
            compute_review_kpis_historical(&cfg, &graph, FileScans::default(), &graph, &sccs);

        assert!(hist.system_propagation_cost.is_some());
        assert!(hist.decoupling_level.is_some());
        assert!(hist.core_periphery.is_some());
        assert_eq!(hist.system_propagation_cost, live.system_propagation_cost);
        assert_eq!(hist.decoupling_level, live.decoupling_level);
        assert_eq!(hist.core_periphery, live.core_periphery);
        assert_eq!(hist.hub_like_dependencies, live.hub_like_dependencies);
    }
}

#[test]
fn structural_kpis_do_not_alter_health_index_score_or_parts() {
    // SPEC: R5
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = Config::default();
    let hub = hub_graph();
    let sccs = find_sccs(&hub);

    let live = compute_review_kpis_with_view(
        dir.path(),
        &cfg,
        &hub,
        FileScans::default(),
        Some((&hub, &sccs)),
    )
    .expect("live kpis");
    let hist = compute_review_kpis_historical(&cfg, &hub, FileScans::default(), &hub, &sccs);

    for kpis in [&live, &hist] {
        assert!(kpis.system_propagation_cost.is_some());
        assert!(kpis.decoupling_level.is_some());
        assert!(kpis.core_periphery.is_some());
        assert_eq!(kpis.hub_like_dependencies.len(), 1);

        let health = kpis.health.as_ref().expect("health index");
        assert_eq!(health.score, Some(100.0));
        let keys: Vec<&str> = health.parts.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["sdp", "tangledness"]);
        assert_eq!(health.parts["sdp"], 1.0);
        assert_eq!(health.parts["tangledness"], 1.0);
    }
}

#[test]
fn compute_review_kpis_with_view_scales_linearly_in_node_count() {
    // SPEC: R5
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = Config::default();
    let small_n = build_disjoint_chains(12, 8);
    let large_n = build_disjoint_chains(24, 8);
    let sccs_s = find_sccs(&small_n);
    let sccs_l = find_sccs(&large_n);

    let run = |g: &Graph, sccs: &[svelo_analysis::Scc]| {
        compute_review_kpis_with_view(dir.path(), &cfg, g, FileScans::default(), Some((g, sccs)))
            .expect("kpis")
    };
    let k_small = run(&small_n, &sccs_s);
    let k_large = run(&large_n, &sccs_l);
    assert_eq!(
        k_small.system_propagation_cost.as_ref().expect("spc").nodes,
        48
    );
    assert_eq!(
        k_large.system_propagation_cost.as_ref().expect("spc").nodes,
        96
    );
    assert!(k_small.decoupling_level.is_some() && k_large.core_periphery.is_some());

    let (t_small, t_large) = fastest_pair(
        3,
        || drop(black_box(run(&small_n, &sccs_s))),
        || drop(black_box(run(&large_n, &sccs_l))),
    );
    assert!(t_small >= MIN_SMALL_SECS, "small CPU {t_small}s");
    let ratio_n = t_large / t_small;
    assert!(
        ratio_n < 6.0,
        "2x nodes took {ratio_n:.2}x CPU ({t_small}s -> {t_large}s)"
    );
}

#[test]
fn compute_review_kpis_with_view_scales_linearly_in_name_length() {
    // SPEC: R5
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = Config::default();
    let short_l = build_disjoint_chains(8, 256);
    let long_l = build_disjoint_chains(8, 512);
    let sccs_short = find_sccs(&short_l);
    let sccs_long = find_sccs(&long_l);

    let run = |g: &Graph, sccs: &[svelo_analysis::Scc]| {
        compute_review_kpis_with_view(dir.path(), &cfg, g, FileScans::default(), Some((g, sccs)))
            .expect("kpis")
    };
    assert!(run(&short_l, &sccs_short).system_propagation_cost.is_some());
    assert!(run(&long_l, &sccs_long).core_periphery.is_some());

    let (l_small, l_large) = fastest_pair(
        3,
        || drop(black_box(run(&short_l, &sccs_short))),
        || drop(black_box(run(&long_l, &sccs_long))),
    );
    assert!(l_small >= MIN_SMALL_SECS, "short CPU {l_small}s");
    let ratio_l = l_large / l_small;
    assert!(
        ratio_l < 4.5,
        "2x name length took {ratio_l:.2}x CPU ({l_small}s -> {l_large}s)"
    );
}
