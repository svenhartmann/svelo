// SPEC: R4
//! Unit tests for Declared-vs-Optimal Modularity Alignment and Wen & Tzerpos
//! (2004) MoJoFM in `clustering/alignment.rs`.

use std::hint::black_box;

use svelo_core::{Cut, Edge, Graph, LayerConfig, LayerOrigin, Node, NodeId, NodeKind};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use super::alignment::{ModularityAlignment, compute_modularity_alignment};
use super::louvain::run_louvain;
use super::signals::{
    ClusteringConfig, ClusteringInput, SignalMatrix, SimulationContext, build_signal_matrix,
};

fn make_graph(nodes: &[&str], edges: &[(&str, &str, u64)]) -> Graph {
    let id_of = |name: &str| -> NodeId {
        NodeId(
            nodes
                .iter()
                .position(|n| *n == name)
                .expect("test node exists") as u32,
        )
    };
    Graph {
        schema_version: 1,
        root: "/test".into(),
        semantic: None,
        review_kpis: None,
        nodes: nodes
            .iter()
            .enumerate()
            .map(|(i, name)| Node {
                id: NodeId(i as u32),
                name: (*name).into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            })
            .collect(),
        edges: edges
            .iter()
            .map(|(from, to, count)| Edge {
                from: id_of(from),
                to: id_of(to),
                refs: Vec::new(),
                count: Some(*count),
            })
            .collect(),
    }
}

fn layer(name: &str, contains: &[&str], origin: LayerOrigin) -> LayerConfig {
    LayerConfig {
        name: name.to_string(),
        contains: contains.iter().map(|g| (*g).to_string()).collect(),
        may_depend_on: Vec::new(),
        origin,
    }
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

fn build_block_alignment_fixture(blocks: usize) -> (Graph, SignalMatrix, Vec<Vec<usize>>, f64) {
    let mut nodes = Vec::with_capacity(blocks * 4);
    let mut edges = Vec::with_capacity(blocks * 2);
    let mut optimal = Vec::with_capacity(blocks * 2);

    for b in 0..blocks {
        let base = b * 4;
        for (slot, suffix) in ["a/0", "a/1", "a/2", "b/3"].iter().enumerate() {
            nodes.push(Node {
                id: NodeId((base + slot) as u32),
                name: format!("blk{b:04}_{suffix}"),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            });
        }
        edges.push(Edge {
            from: NodeId(base as u32),
            to: NodeId((base + 1) as u32),
            refs: Vec::new(),
            count: Some(1),
        });
        edges.push(Edge {
            from: NodeId((base + 2) as u32),
            to: NodeId((base + 3) as u32),
            refs: Vec::new(),
            count: Some(1),
        });
        optimal.push(vec![base, base + 1]);
        optimal.push(vec![base + 2, base + 3]);
    }

    let g = Graph {
        schema_version: 1,
        root: "/test".into(),
        semantic: None,
        review_kpis: None,
        nodes,
        edges,
    };
    let input = ClusteringInput::from_view(&g);
    let matrix = build_signal_matrix(&input, &ClusteringConfig::default()).unwrap();
    let optimal_q = 1.0 - 1.0 / (2 * blocks) as f64;
    (g, matrix, optimal, optimal_q)
}

#[test]
fn identical_partitions_yield_zero_gap_and_full_mojofm_across_resolutions() {
    // SPEC: R4
    let g = make_graph(
        &["a/0", "a/1", "b/0", "b/1"],
        &[("a/0", "a/1", 1), ("b/0", "b/1", 1)],
    );
    let input = ClusteringInput::from_view(&g);

    for (resolution, expected_q) in [(1.0, 0.5), (2.0, 0.0)] {
        let cfg = ClusteringConfig {
            resolution,
            ..Default::default()
        };
        let matrix = build_signal_matrix(&input, &cfg).unwrap();
        let out = run_louvain(matrix.node_names.len(), &matrix.combined_adj, &cfg);
        let alignment = compute_modularity_alignment(
            &input,
            &matrix,
            &out.clusters,
            out.modularity_q,
            resolution,
        )
        .expect("identical partition should produce alignment");

        let ModularityAlignment {
            partition_source,
            declared_clusters,
            optimal_clusters,
            assigned_nodes,
            declared_modularity_q,
            optimal_modularity_q,
            modularity_gap,
            mojofm,
        } = alignment;

        assert_eq!(partition_source, "module_prefix");
        assert_eq!(declared_clusters, 2);
        assert_eq!(optimal_clusters, 2);
        assert_eq!(assigned_nodes, 4);
        assert_close(declared_modularity_q, expected_q);
        assert_close(optimal_modularity_q, expected_q);
        assert_close(declared_modularity_q, optimal_modularity_q);
        assert_close(modularity_gap, 0.0);
        assert_close(mojofm, 100.0);
    }
}

#[test]
fn wen_tzerpos_reference_examples_match_exact_mojofm_and_modularity_gap() {
    // SPEC: R4
    // Reference 1 (Wen & Tzerpos 2004): n = 4, B = {{0,1},{2,3}}, A = {{0,1,2},{3}} -> MoJoFM = 50.0.
    let g1 = make_graph(
        &["a/0", "a/1", "a/2", "b/3"],
        &[("a/0", "a/1", 1), ("a/2", "b/3", 1)],
    );
    let input1 = ClusteringInput::from_view(&g1);
    let m1 = build_signal_matrix(&input1, &ClusteringConfig::default()).unwrap();
    let a1 = compute_modularity_alignment(&input1, &m1, &[vec![0, 1], vec![2, 3]], 0.5, 1.0)
        .expect("reference 1 alignment");
    assert_eq!(a1.declared_clusters, 2);
    assert_eq!(a1.optimal_clusters, 2);
    assert_eq!(a1.assigned_nodes, 4);
    assert_close(a1.mojofm, 50.0);
    assert_close(a1.declared_modularity_q, -0.125);
    assert_close(a1.optimal_modularity_q, 0.5);
    assert_close(a1.modularity_gap, 0.625);

    // Reference 2 (Wen & Tzerpos 2004): n = 4, B = {{0,1},{2,3}}, A = {{0,2},{1,3}} -> MoJoFM = 0.0.
    // Canonical order of ["a/0", "a/2", "b/1", "b/3"] gives A = {{0,1},{2,3}} and B = {{0,2},{1,3}}.
    let g2 = make_graph(
        &["a/0", "a/2", "b/1", "b/3"],
        &[("a/0", "b/1", 1), ("a/2", "b/3", 1)],
    );
    let input2 = ClusteringInput::from_view(&g2);
    let m2 = build_signal_matrix(&input2, &ClusteringConfig::default()).unwrap();
    let a2 = compute_modularity_alignment(&input2, &m2, &[vec![0, 2], vec![1, 3]], 0.5, 1.0)
        .expect("reference 2 alignment");
    assert_eq!(a2.declared_clusters, 2);
    assert_eq!(a2.optimal_clusters, 2);
    assert_eq!(a2.assigned_nodes, 4);
    assert_close(a2.mojofm, 0.0);
    assert_close(a2.declared_modularity_q, -0.5);
    assert_close(a2.optimal_modularity_q, 0.5);
    assert_close(a2.modularity_gap, 1.0);
}

#[test]
fn mojofm_handles_join_cost_and_kuhn_augmenting_path() {
    // SPEC: R4
    // Join cost (|A| - g > 0): A = {{0}, {1}, {2,3}}, B = {{0,1}, {2,3}} -> mno = 1, max_mno = 2 -> 50.0.
    let g_join = make_graph(
        &["a/0", "b/1", "c/2", "c/3"],
        &[("a/0", "b/1", 1), ("c/2", "c/3", 1)],
    );
    let input_join = ClusteringInput::from_view(&g_join);
    let m_join = build_signal_matrix(&input_join, &ClusteringConfig::default()).unwrap();
    let a_join =
        compute_modularity_alignment(&input_join, &m_join, &[vec![0, 1], vec![2, 3]], 0.5, 1.0)
            .expect("join-cost alignment");
    assert_eq!(a_join.declared_clusters, 3);
    assert_eq!(a_join.optimal_clusters, 2);
    assert_close(a_join.mojofm, 50.0);

    // Augmenting path: A_0 = {0,1} ties {B_0, B_1}; A_1 = {2,3,4} has unique majority tag B_0.
    // Greedy A_0->B_0 gives g = 1 (0.0); Kuhn augments A_0->B_1, A_1->B_0 giving g = 2 (100/3).
    let g_aug = make_graph(
        &["a/0", "a/3", "b/1", "b/2", "b/4"],
        &[("a/0", "b/1", 1), ("b/1", "b/2", 1), ("a/3", "b/4", 1)],
    );
    let input_aug = ClusteringInput::from_view(&g_aug);
    let m_aug = build_signal_matrix(&input_aug, &ClusteringConfig::default()).unwrap();
    let a_aug =
        compute_modularity_alignment(&input_aug, &m_aug, &[vec![0, 2, 3], vec![1, 4]], 0.5, 1.0)
            .expect("augmenting-path alignment");
    assert_eq!(a_aug.declared_clusters, 2);
    assert_eq!(a_aug.optimal_clusters, 2);
    assert_eq!(a_aug.assigned_nodes, 5);
    assert_close(a_aug.mojofm, 100.0 / 3.0);
}

#[test]
fn singleton_optimal_clusters_edge_case_when_max_mno_is_zero() {
    // SPEC: R4
    let optimal = [vec![0], vec![1], vec![2]];

    // max_mno = 3 - 3 = 0, mno = 0 -> 100.0.
    let g_exact = make_graph(
        &["a/0", "b/1", "c/2"],
        &[("a/0", "b/1", 1), ("b/1", "c/2", 1)],
    );
    let input_exact = ClusteringInput::from_view(&g_exact);
    let m_exact = build_signal_matrix(&input_exact, &ClusteringConfig::default()).unwrap();
    let a_exact = compute_modularity_alignment(&input_exact, &m_exact, &optimal, 0.0, 1.0)
        .expect("singleton exact alignment");
    assert_close(a_exact.mojofm, 100.0);

    // max_mno = 3 - 3 = 0, mno = 1 > 0 -> 0.0.
    let g_diff = make_graph(
        &["a/0", "a/1", "c/2"],
        &[("a/0", "a/1", 1), ("a/1", "c/2", 1)],
    );
    let input_diff = ClusteringInput::from_view(&g_diff);
    let m_diff = build_signal_matrix(&input_diff, &ClusteringConfig::default()).unwrap();
    let a_diff = compute_modularity_alignment(&input_diff, &m_diff, &optimal, 0.0, 1.0)
        .expect("singleton mismatched alignment");
    assert_close(a_diff.mojofm, 0.0);
}

#[test]
fn declared_layers_assign_unlayered_fallback_and_override_module_prefix() {
    // SPEC: R4
    let g = make_graph(
        &["x/a1", "x/a2", "y/b1", "y/b2", "z/u1", "z/u2"],
        &[
            ("x/a1", "x/a2", 1),
            ("y/b1", "y/b2", 1),
            ("z/u1", "z/u2", 1),
        ],
    );
    let cut = Cut::new(g.nodes.iter().map(|n| n.id));
    let optimal = [vec![0, 1], vec![2, 3], vec![4, 5]];
    let cfg = ClusteringConfig::default();

    // Declared layers + Derived layer: z/* matches no Declared layer -> "<unlayered>".
    let layers_mixed = vec![
        layer("domain", &["x/**"], LayerOrigin::Declared),
        layer("infra", &["y/**"], LayerOrigin::Declared),
        layer("derived_z", &["z/**"], LayerOrigin::Derived),
    ];
    let input_mixed = ClusteringInput {
        view: &g,
        co_change: None,
        shared_tables: None,
        ownership: None,
        simulation: Some(SimulationContext {
            full_graph: &g,
            cut: &cut,
            layers: &layers_mixed,
        }),
    };
    let matrix = build_signal_matrix(&input_mixed, &cfg).unwrap();
    let out = run_louvain(matrix.node_names.len(), &matrix.combined_adj, &cfg);
    let a_mixed =
        compute_modularity_alignment(&input_mixed, &matrix, &optimal, out.modularity_q, 1.0)
            .expect("declared_layers alignment");
    assert_eq!(a_mixed.partition_source, "declared_layers");
    assert_eq!(a_mixed.declared_clusters, 3);
    assert_close(a_mixed.mojofm, 100.0);
    assert_close(a_mixed.modularity_gap, 0.0);

    // Cross-cutting Declared layers prove layer_assignment drives the partition, not module_prefix.
    let layers_cross = vec![
        layer("cross1", &["x/a1", "y/b1"], LayerOrigin::Declared),
        layer("cross2", &["x/a2", "y/b2"], LayerOrigin::Declared),
    ];
    let input_cross = ClusteringInput {
        simulation: Some(SimulationContext {
            full_graph: &g,
            cut: &cut,
            layers: &layers_cross,
        }),
        ..input_mixed
    };
    let a_cross =
        compute_modularity_alignment(&input_cross, &matrix, &optimal, out.modularity_q, 1.0)
            .expect("cross-cutting declared_layers alignment");
    assert_eq!(a_cross.partition_source, "declared_layers");
    assert_eq!(a_cross.declared_clusters, 3);
    assert_close(a_cross.mojofm, 100.0 / 3.0);
    assert!(a_cross.modularity_gap > 0.0);
}

#[test]
fn derived_only_layers_fall_back_to_module_prefix() {
    // SPEC: R4
    let g = make_graph(
        &["x/a1", "x/a2", "y/b1", "y/b2", "z/u1", "z/u2"],
        &[
            ("x/a1", "x/a2", 1),
            ("y/b1", "y/b2", 1),
            ("z/u1", "z/u2", 1),
        ],
    );
    let cut = Cut::new(g.nodes.iter().map(|n| n.id));
    let optimal = [vec![0, 1], vec![2, 3], vec![4, 5]];
    let cfg = ClusteringConfig::default();

    // Derived-only layers must fall back to module_prefix (3 clusters, not 1 from "**").
    let layers_derived_only = vec![layer("everything", &["**"], LayerOrigin::Derived)];
    let input_derived = ClusteringInput {
        view: &g,
        co_change: None,
        shared_tables: None,
        ownership: None,
        simulation: Some(SimulationContext {
            full_graph: &g,
            cut: &cut,
            layers: &layers_derived_only,
        }),
    };
    let matrix = build_signal_matrix(&input_derived, &cfg).unwrap();
    let out = run_louvain(matrix.node_names.len(), &matrix.combined_adj, &cfg);
    let a_derived =
        compute_modularity_alignment(&input_derived, &matrix, &optimal, out.modularity_q, 1.0)
            .expect("derived-only fallback alignment");
    assert_eq!(a_derived.partition_source, "module_prefix");
    assert_eq!(a_derived.declared_clusters, 3);
    assert_close(a_derived.mojofm, 100.0);
}

#[test]
fn unassigned_isolated_nodes_are_excluded_consistently() {
    // SPEC: R4
    let g = make_graph(
        &["a/0", "a/1", "b/0", "b/1", "orphan/0", "orphan/1", "z_solo"],
        &[("a/0", "a/1", 1), ("b/0", "b/1", 1)],
    );
    let cut = Cut::new(g.nodes.iter().map(|n| n.id));
    let cfg = ClusteringConfig::default();

    let input_prefix = ClusteringInput::from_view(&g);
    let matrix = build_signal_matrix(&input_prefix, &cfg).unwrap();
    let out = run_louvain(matrix.node_names.len(), &matrix.combined_adj, &cfg);
    assert_eq!(out.unassigned.len(), 3);

    let a_prefix =
        compute_modularity_alignment(&input_prefix, &matrix, &out.clusters, out.modularity_q, 1.0)
            .expect("prefix alignment with orphans");
    assert_eq!(a_prefix.assigned_nodes, 4);
    assert_eq!(a_prefix.declared_clusters, 2);
    assert_eq!(a_prefix.optimal_clusters, 2);
    assert_close(a_prefix.mojofm, 100.0);
    assert_close(a_prefix.modularity_gap, 0.0);

    // With declared layers covering only coupled nodes, isolated orphans must not create "<unlayered>".
    let layers = vec![
        layer("alpha", &["a/**"], LayerOrigin::Declared),
        layer("beta", &["b/**"], LayerOrigin::Declared),
    ];
    let input_layers = ClusteringInput {
        simulation: Some(SimulationContext {
            full_graph: &g,
            cut: &cut,
            layers: &layers,
        }),
        ..input_prefix
    };
    let a_layers =
        compute_modularity_alignment(&input_layers, &matrix, &out.clusters, out.modularity_q, 1.0)
            .expect("declared alignment with orphans");
    assert_eq!(a_layers.partition_source, "declared_layers");
    assert_eq!(a_layers.assigned_nodes, 4);
    assert_eq!(a_layers.declared_clusters, 2);
    assert_close(a_layers.mojofm, 100.0);
}

#[test]
fn fewer_than_two_coupled_nodes_or_empty_clusters_returns_none() {
    // SPEC: R4
    let cfg = ClusteringConfig::default();

    let empty = make_graph(&[], &[]);
    let input_empty = ClusteringInput::from_view(&empty);
    let m_empty = build_signal_matrix(&input_empty, &cfg).unwrap();
    assert!(compute_modularity_alignment(&input_empty, &m_empty, &[], 0.0, 1.0).is_none());

    let isolated = make_graph(&["a/0", "b/1", "c/2"], &[]);
    let input_iso = ClusteringInput::from_view(&isolated);
    let m_iso = build_signal_matrix(&input_iso, &cfg).unwrap();
    let out_iso = run_louvain(m_iso.node_names.len(), &m_iso.combined_adj, &cfg);
    assert!(out_iso.clusters.is_empty());
    assert!(
        compute_modularity_alignment(&input_iso, &m_iso, &out_iso.clusters, 0.0, 1.0).is_none()
    );

    let pair = make_graph(&["a/0", "b/1"], &[("a/0", "b/1", 1)]);
    let input_pair = ClusteringInput::from_view(&pair);
    let m_pair = build_signal_matrix(&input_pair, &cfg).unwrap();
    assert!(compute_modularity_alignment(&input_pair, &m_pair, &[vec![0]], 0.0, 1.0).is_none());
    assert!(compute_modularity_alignment(&input_pair, &m_pair, &[], 0.0, 1.0).is_none());
}

#[test]
fn many_clusters_scale_linearly_and_remain_deterministic_without_nan() {
    // SPEC: R4
    let (g_small, m_small, opt_small, q_small) = build_block_alignment_fixture(100);
    let (g_large, m_large, opt_large, q_large) = build_block_alignment_fixture(200);
    let in_small = ClusteringInput::from_view(&g_small);
    let in_large = ClusteringInput::from_view(&g_large);

    let first = compute_modularity_alignment(&in_large, &m_large, &opt_large, q_large, 1.0)
        .expect("large fixture alignment");
    let second = compute_modularity_alignment(&in_large, &m_large, &opt_large, q_large, 1.0)
        .expect("deterministic repeat");
    assert_eq!(first, second);
    assert_eq!(first.assigned_nodes, 800);
    assert_eq!(first.declared_clusters, 400);
    assert_eq!(first.optimal_clusters, 400);
    assert!(first.declared_modularity_q.is_finite());
    assert!(first.optimal_modularity_q.is_finite());
    assert!(first.modularity_gap.is_finite());
    assert!((0.0..=100.0).contains(&first.mojofm));
    assert_close(first.mojofm, 50.0);

    let (small_secs, large_secs) = fastest_pair(
        3,
        || {
            black_box(compute_modularity_alignment(
                &in_small, &m_small, &opt_small, q_small, 1.0,
            ));
        },
        || {
            black_box(compute_modularity_alignment(
                &in_large, &m_large, &opt_large, q_large, 1.0,
            ));
        },
    );
    assert!(small_secs >= MIN_SMALL_SECS, "small_secs={small_secs}");
    let ratio = large_secs / small_secs;
    assert!(
        ratio < 3.5,
        "alignment scaling must stay near-linear (2x nodes/clusters): ratio={ratio:.2} (small={small_secs:.4}s, large={large_secs:.4}s)"
    );
}

fn build_comb_chain_alignment_fixture(k: usize) -> (Graph, SignalMatrix, Vec<Vec<usize>>, f64) {
    // Adversarial comb-chain majority graph:
    // - A_j = [j, j+1] for 0 <= j < k-1 (2 nodes each)
    // - A_{k-1} = [k-1] (2 nodes so max_mno = 2k, mojofm = 50.0 / k > 0)
    // - A_{k+t} = [0] for 0 <= t < k (1 node each)
    let n = 3 * k;
    let mut nodes = Vec::with_capacity(n);
    let mut edges = Vec::with_capacity(n.saturating_sub(1));
    let mut optimal: Vec<Vec<usize>> = vec![Vec::new(); k];

    let mut push_node = |name: String, opt_cluster: usize| {
        let idx = nodes.len();
        nodes.push(Node {
            id: NodeId(idx as u32),
            name,
            kind: NodeKind::Module,
            parent: None,
            lang: None,
        });
        optimal[opt_cluster].push(idx);
    };

    for j in 0..(k - 1) {
        push_node(format!("a{j:05}/0"), j);
        push_node(format!("a{j:05}/1"), j + 1);
    }
    push_node(format!("a{:05}/0", k - 1), k - 1);
    push_node(format!("a{:05}/1", k - 1), k - 1);
    for t in 0..k {
        push_node(format!("a{:05}/0", k + t), 0);
    }
    for i in 0..n.saturating_sub(1) {
        edges.push(Edge {
            from: NodeId(i as u32),
            to: NodeId((i + 1) as u32),
            refs: Vec::new(),
            count: Some(1),
        });
    }

    let g = Graph {
        schema_version: 1,
        root: "/test".into(),
        semantic: None,
        review_kpis: None,
        nodes,
        edges,
    };
    let input = ClusteringInput::from_view(&g);
    let matrix = build_signal_matrix(&input, &ClusteringConfig::default()).unwrap();
    (g, matrix, optimal, 0.5)
}

fn assert_multi_hop_backtracking_augmentation() {
    // Backtracking + unmatchable extra left cluster: A_0=[0,1], A_1=[1,2], A_2=[2,2],
    // A_3=[3,4], A_4=[4,5], A_5=[0,3], A_6=[0] -> g = 6 (A_6 cannot match), mojofm = 100/7.
    let g1 = make_graph(
        &[
            "a0/0", "a0/1", "a1/0", "a1/1", "a2/0", "a2/1", "a3/0", "a3/1", "a4/0", "a4/1", "a5/0",
            "a5/1", "a6/0",
        ],
        &[("a0/0", "a0/1", 1), ("a3/0", "a3/1", 1)],
    );
    let in1 = ClusteringInput::from_view(&g1);
    let m1 = build_signal_matrix(&in1, &ClusteringConfig::default()).unwrap();
    let opt1 = [
        vec![0, 10, 12],
        vec![1, 2],
        vec![3, 4, 5],
        vec![6, 11],
        vec![7, 8],
        vec![9],
    ];
    let a1 = compute_modularity_alignment(&in1, &m1, &opt1, 0.5, 1.0)
        .expect("multi-hop augmenting alignment");
    assert_eq!(a1.declared_clusters, 7);
    assert_eq!(a1.optimal_clusters, 6);
    assert_close(a1.mojofm, 100.0 / 7.0);

    // Dual-branch augmentation guard: A_0=[0,1], A_1=[2,3], A_2=[0,2] (2 nodes/tag -> g = 3,
    // mojofm = 25.0). Only the free left vertex A_2 may start DFS, preventing g > |A|.
    let g2 = make_graph(
        &[
            "a0/0", "a0/1", "a0/2", "a0/3", "a1/0", "a1/1", "a1/2", "a1/3", "a2/0", "a2/1", "a2/2",
            "a2/3",
        ],
        &[("a0/0", "a0/1", 1), ("a1/0", "a1/1", 1)],
    );
    let in2 = ClusteringInput::from_view(&g2);
    let m2 = build_signal_matrix(&in2, &ClusteringConfig::default()).unwrap();
    let opt2 = [vec![0, 1, 8, 9], vec![2, 3], vec![4, 5, 10, 11], vec![6, 7]];
    let a2 = compute_modularity_alignment(&in2, &m2, &opt2, 0.5, 1.0)
        .expect("dual-branch augmenting alignment");
    assert_eq!(a2.declared_clusters, 3);
    assert_eq!(a2.optimal_clusters, 4);
    assert_close(a2.mojofm, 25.0);
}

#[test]
fn comb_chain_bipartite_matching_scales_subquadratically() {
    // SPEC: R4
    assert_multi_hop_backtracking_augmentation();
    let (k_small, k_large) = (800, 1600);
    let (g_small, m_small, opt_small, q_small) = build_comb_chain_alignment_fixture(k_small);
    let (g_large, m_large, opt_large, q_large) = build_comb_chain_alignment_fixture(k_large);
    let in_small = ClusteringInput::from_view(&g_small);
    let in_large = ClusteringInput::from_view(&g_large);

    let first = compute_modularity_alignment(&in_small, &m_small, &opt_small, q_small, 1.0)
        .expect("comb-chain alignment");
    let second = compute_modularity_alignment(&in_small, &m_small, &opt_small, q_small, 1.0)
        .expect("deterministic repeat");
    assert_eq!(first, second);
    assert_eq!(first.assigned_nodes, 3 * k_small);
    assert_eq!(first.declared_clusters, 2 * k_small);
    assert_eq!(first.optimal_clusters, k_small);
    assert_close(first.mojofm, 50.0 / k_small as f64);

    let (small_secs, large_secs) = fastest_pair(
        3,
        || {
            black_box(compute_modularity_alignment(
                &in_small, &m_small, &opt_small, q_small, 1.0,
            ));
        },
        || {
            black_box(compute_modularity_alignment(
                &in_large, &m_large, &opt_large, q_large, 1.0,
            ));
        },
    );
    assert!(small_secs >= MIN_SMALL_SECS, "small_secs={small_secs}");
    let ratio = large_secs / small_secs;
    assert!(
        ratio < 3.0,
        "comb-chain bipartite matching must scale sub-quadratically (2x comb size): ratio={ratio:.2} (small={small_secs:.4}s, large={large_secs:.4}s)"
    );
}
