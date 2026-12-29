use svelo_core::{DecouplingLevel, Edge, Graph, Node, NodeId, NodeKind};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::decoupling_level::{decoupling_level, decoupling_level_with_sccs};
use crate::scc::{Scc, find_sccs};
use crate::tests_helpers::graph;

fn assert_close(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() < 1e-12,
        "{label}: expected {expected:.15}, got {actual:.15}"
    );
}

fn cycle_with_leaves(cycle_len: usize, leaf_count: usize, leaves_depend_on_cycle: bool) -> Graph {
    let total = cycle_len + leaf_count;
    let nodes = (0..total)
        .map(|i| Node {
            id: NodeId(i as u32),
            name: if i < cycle_len {
                format!("c{i:03}")
            } else {
                format!("l{:03}", i - cycle_len)
            },
            kind: NodeKind::File,
            parent: None,
            lang: None,
        })
        .collect();
    let mut edges = Vec::new();
    if cycle_len >= 2 {
        for i in 0..cycle_len {
            edges.push(Edge {
                from: NodeId(i as u32),
                to: NodeId(((i + 1) % cycle_len) as u32),
                refs: Vec::new(),
                count: None,
            });
        }
    }
    if leaves_depend_on_cycle && cycle_len > 0 {
        for j in 0..leaf_count {
            edges.push(Edge {
                from: NodeId((cycle_len + j) as u32),
                to: NodeId(0),
                refs: Vec::new(),
                count: None,
            });
        }
    }
    Graph {
        review_kpis: None,
        semantic: None,
        schema_version: 1,
        root: "/abs".to_string(),
        nodes,
        edges,
    }
}

#[test]
fn empty_graph_returns_zero_decoupling_level() {
    // SPEC: R2
    let res = decoupling_level(&graph(&[], &[]));
    assert_eq!(res.dl, 0.0);
    assert_eq!(res.total_nodes, 0);
    assert_eq!(res.layers, 0);
    assert_eq!(res.independent_modules, 0);
    assert_eq!(res.design_rule_nodes, 0);
}

#[test]
fn single_and_isolated_nodes_have_full_decoupling_level() {
    // SPEC: R2
    for n in [1usize, 5, 10] {
        let g = cycle_with_leaves(0, n, false);
        let res = decoupling_level(&g);
        assert_close(res.dl, 1.0, &format!("isolated N={n}"));
        assert_eq!(res.total_nodes, n);
        assert_eq!(res.layers, 1);
        assert_eq!(res.independent_modules, n);
        assert_eq!(res.design_rule_nodes, 0);
    }
}

#[test]
fn full_cycles_of_two_or_more_nodes_score_zero() {
    // SPEC: R2
    // Even for N <= small_cap (N=2, N=4), a single cycle covering all nodes has s == N,
    // so is_small is false and (1 - s/N) == 0.0.
    for n in [2usize, 4, 8] {
        let g = cycle_with_leaves(n, 0, false);
        let res = decoupling_level(&g);
        assert_close(res.dl, 0.0, &format!("full cycle N={n}"));
        assert_eq!(res.total_nodes, n);
        assert_eq!(res.layers, 1);
        assert_eq!(res.independent_modules, 1);
        assert_eq!(res.design_rule_nodes, 0);
    }
}

#[test]
fn design_rule_star_matches_exact_formula() {
    // SPEC: R2
    // K leaves -> 1 design-rule sink (N = K + 1): dl = K/N + 1/N^2.
    for k in [4usize, 9] {
        let n = k + 1;
        let g = cycle_with_leaves(1, k, true);
        let res = decoupling_level(&g);
        let expected = (k as f64 / n as f64) + 1.0 / ((n * n) as f64);
        assert_close(res.dl, expected, &format!("star K={k}"));
        assert_eq!(res.total_nodes, n);
        assert_eq!(res.layers, 2);
        assert_eq!(res.independent_modules, k);
        assert_eq!(res.design_rule_nodes, 1);
    }
}

#[test]
fn cross_coupling_between_leaves_strictly_lowers_dl() {
    // SPEC: R2
    let star = decoupling_level(&graph(
        &["dr", "l0", "l1", "l2", "l3"],
        &[("l0", "dr"), ("l1", "dr"), ("l2", "dr"), ("l3", "dr")],
    ));
    let coupled = decoupling_level(&graph(
        &["dr", "l0", "l1", "l2", "l3"],
        &[
            ("l0", "dr"),
            ("l1", "dr"),
            ("l2", "dr"),
            ("l3", "dr"),
            ("l0", "l1"),
        ],
    ));
    assert_close(star.dl, 0.84, "uncoupled star");
    assert!(
        coupled.dl < star.dl,
        "cross-coupling must lower dl: coupled={} >= star={}",
        coupled.dl,
        star.dl
    );
    // dr (dep=4 -> 1/25), l1 (dep=1 -> 4/25), l0/l2/l3 (dep=0 -> 3*5/25) => 20/25 = 0.80.
    assert_close(coupled.dl, 0.80, "cross-coupled star");
    assert_eq!(coupled.layers, 3);
    assert_eq!(coupled.design_rule_nodes, 2);
    assert_eq!(coupled.independent_modules, 3);
    assert_eq!(coupled.total_nodes, 5);
}

#[test]
fn chain_and_diamond_count_transitive_dependents_without_double_counting() {
    // SPEC: R2
    // Chain a -> b -> c -> d: dep_others = [0, 1, 2, 3], dl = (4 + 3 + 2 + 1) / 16 = 0.625.
    let chain = decoupling_level(&graph(
        &["a", "b", "c", "d"],
        &[("a", "b"), ("b", "c"), ("c", "d")],
    ));
    assert_close(chain.dl, 10.0 / 16.0, "4-node chain");
    assert_eq!(chain.layers, 4);
    assert_eq!(chain.independent_modules, 1);
    assert_eq!(chain.design_rule_nodes, 3);
    assert_eq!(chain.total_nodes, 4);

    // Diamond top -> {left, right} -> base: base has dep_others = 3 (top counted once).
    // contribs: base 1/16, left 3/16, right 3/16, top 4/16 => 11/16 = 0.6875.
    let diamond = decoupling_level(&graph(
        &["top", "left", "right", "base"],
        &[
            ("top", "left"),
            ("top", "right"),
            ("left", "base"),
            ("right", "base"),
        ],
    ));
    assert_close(diamond.dl, 11.0 / 16.0, "4-node diamond");
    assert_eq!(diamond.layers, 3);
    assert_eq!(diamond.independent_modules, 1);
    assert_eq!(diamond.design_rule_nodes, 3);
    assert_eq!(diamond.total_nodes, 4);
}

#[test]
fn large_module_receives_size_penalty_and_small_cap_scales_with_n() {
    // SPEC: R2
    // N = 10 => small_cap = max(5, floor(0.5)) = 5.
    // 6-node SCC + 4 isolated leaves: SCC penalized (6/10)*(1 - 6/10)*(1 - 0) = 0.24; total 0.64.
    let large_iso = decoupling_level(&cycle_with_leaves(6, 4, false));
    assert_close(large_iso.dl, 0.64, "6-SCC + 4 isolated");
    assert_eq!(large_iso.layers, 1);
    assert_eq!(large_iso.independent_modules, 5);
    assert_eq!(large_iso.design_rule_nodes, 0);
    assert_eq!(large_iso.total_nodes, 10);

    // 6-node SCC + 4 leaves -> c0: SCC penalized (6/10)*(4/10)*(6/10) = 0.144; total 0.544.
    let large_dr = decoupling_level(&cycle_with_leaves(6, 4, true));
    assert_close(large_dr.dl, 0.544, "6-SCC + 4 dependent leaves");
    assert_eq!(large_dr.layers, 2);
    assert_eq!(large_dr.independent_modules, 4);
    assert_eq!(large_dr.design_rule_nodes, 6);
    assert_eq!(large_dr.total_nodes, 10);

    // Boundary s == 5 at N = 10: small_cap = 5 and 5 < 10 => small (no size penalty).
    let at_cap_10 = decoupling_level(&cycle_with_leaves(5, 5, false));
    assert_close(at_cap_10.dl, 1.0, "5-SCC + 5 isolated at N=10");

    // N = 120 => small_cap = max(5, floor(6.0)) = 6: s=6 is small, s=7 is penalized.
    let at_cap_120 = decoupling_level(&cycle_with_leaves(6, 114, false));
    assert_close(at_cap_120.dl, 1.0, "6-SCC at N=120");
    let over_cap_120 = decoupling_level(&cycle_with_leaves(7, 113, false));
    let expected_over = (7.0 / 120.0) * (1.0 - 7.0 / 120.0) + (113.0 / 120.0);
    assert_close(over_cap_120.dl, expected_over, "7-SCC at N=120");
}

#[test]
fn ignores_unknown_edges_duplicates_and_self_loops() {
    // SPEC: R2
    let clean = cycle_with_leaves(1, 4, true);
    let mut noisy = clean.clone();
    noisy.edges.push(Edge {
        from: NodeId(1),
        to: NodeId(0),
        refs: Vec::new(),
        count: None,
    }); // duplicate l0 -> c0
    noisy.edges.push(Edge {
        from: NodeId(0),
        to: NodeId(0),
        refs: Vec::new(),
        count: None,
    }); // self-loop on design rule
    noisy.edges.push(Edge {
        from: NodeId(1),
        to: NodeId(1),
        refs: Vec::new(),
        count: None,
    }); // self-loop on leaf
    noisy.edges.push(Edge {
        from: NodeId(1),
        to: NodeId(999),
        refs: Vec::new(),
        count: None,
    }); // unknown target
    noisy.edges.push(Edge {
        from: NodeId(888),
        to: NodeId(0),
        refs: Vec::new(),
        count: None,
    }); // unknown source
    noisy.edges.push(Edge {
        from: NodeId(777),
        to: NodeId(666),
        refs: Vec::new(),
        count: None,
    }); // both unknown
    assert_eq!(decoupling_level(&noisy), decoupling_level(&clean));

    // Isolated nodes with self-loops remain independent with dl = 1.0.
    let self_only = graph(&["x", "y", "z"], &[("x", "x"), ("y", "y"), ("z", "z")]);
    let res = decoupling_level(&self_only);
    assert_close(res.dl, 1.0, "self-loops only");
    assert_eq!(res.layers, 1);
    assert_eq!(res.independent_modules, 3);
    assert_eq!(res.design_rule_nodes, 0);
}

#[test]
fn deterministic_across_permutations_and_with_sccs_parity() {
    // SPEC: R2
    let f1: fn(&Graph) -> DecouplingLevel = decoupling_level;
    let f2: fn(&Graph, &[Scc]) -> DecouplingLevel = decoupling_level_with_sccs;

    // {a0,a1} -> shared, {b0,b1,b2} -> shared, leaf -> a0, solo isolated (N=8).
    // dl = (2 + 8 + 14 + 24 + 8) / 64 = 56 / 64 = 0.875.
    let g = graph(
        &["shared", "a0", "a1", "b0", "b1", "b2", "leaf", "solo"],
        &[
            ("a0", "a1"),
            ("a1", "a0"),
            ("a0", "shared"),
            ("b0", "b1"),
            ("b1", "b2"),
            ("b2", "b0"),
            ("b0", "shared"),
            ("leaf", "a0"),
        ],
    );
    let direct = f1(&g);
    let cached = f2(&g, &find_sccs(&g));
    assert_eq!(direct, cached);
    assert_close(direct.dl, 0.875, "mixed SCCs and layers");
    assert_eq!(direct.layers, 3);
    assert_eq!(direct.design_rule_nodes, 3);
    assert_eq!(direct.independent_modules, 3);
    assert_eq!(direct.total_nodes, 8);

    // Reverse node & edge insertion order and remap to non-contiguous NodeIds.
    let remap = |id: NodeId| NodeId(id.0 * 17 + 10);
    let permuted = Graph {
        nodes: g
            .nodes
            .iter()
            .rev()
            .map(|n| Node {
                id: remap(n.id),
                ..n.clone()
            })
            .collect(),
        edges: g
            .edges
            .iter()
            .rev()
            .map(|e| Edge {
                from: remap(e.from),
                to: remap(e.to),
                refs: Vec::new(),
                count: None,
            })
            .collect(),
        ..g.clone()
    };
    assert_eq!(f1(&permuted), direct);
    assert_eq!(f2(&permuted, &find_sccs(&permuted)), direct);
}

#[test]
fn decoupling_level_scales_polynomially_in_cpu_time() {
    // SPEC: R2
    // Chain of length n: dl = (n + 1) / (2 * n), layers = n, independent = 1, dr = n - 1.
    // O(V * (V + E)) is at most quadratic on a sparse chain: 4x nodes => <= 16x CPU (< 32x bound).
    const N_SMALL: usize = 250;
    let build_chain = |n: usize| Graph {
        review_kpis: None,
        semantic: None,
        schema_version: 1,
        root: "/abs".to_string(),
        nodes: (0..n)
            .map(|i| Node {
                id: NodeId(i as u32),
                name: format!("m{i:04}"),
                kind: NodeKind::File,
                parent: None,
                lang: None,
            })
            .collect(),
        edges: (0..n - 1)
            .map(|i| Edge {
                from: NodeId(i as u32),
                to: NodeId((i + 1) as u32),
                refs: Vec::new(),
                count: None,
            })
            .collect(),
    };
    let (g_small, g_large) = (build_chain(N_SMALL), build_chain(4 * N_SMALL));
    let (mut res_small, mut res_large) = (DecouplingLevel::default(), DecouplingLevel::default());
    let (small_s, large_s) = fastest_pair(
        3,
        || {
            res_small = decoupling_level(&g_small);
            std::hint::black_box(res_small.dl);
        },
        || {
            res_large = decoupling_level(&g_large);
            std::hint::black_box(res_large.dl);
        },
    );
    assert_close(
        res_small.dl,
        (N_SMALL + 1) as f64 / (2 * N_SMALL) as f64,
        "small chain dl",
    );
    assert_eq!(
        (
            res_small.layers,
            res_small.independent_modules,
            res_small.design_rule_nodes,
            res_small.total_nodes,
        ),
        (N_SMALL, 1, N_SMALL - 1, N_SMALL)
    );
    assert_close(
        res_large.dl,
        (4 * N_SMALL + 1) as f64 / (8 * N_SMALL) as f64,
        "large chain dl",
    );
    assert_eq!(res_large.layers, 4 * N_SMALL);
    assert!(small_s >= MIN_SMALL_SECS, "small CPU {small_s}s");
    let ratio = large_s / small_s;
    assert!(
        ratio < 32.0,
        "4x nodes took {ratio:.1}x CPU ({small_s}s -> {large_s}s)"
    );
}
