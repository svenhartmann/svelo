use std::collections::{BTreeMap, BTreeSet, VecDeque};

use svelo_core::{Edge, Graph, Node, NodeId, NodeKind, SveloError};

use crate::clustering::louvain::{LevelGraph, refine_connected, run_louvain};
use crate::clustering::signals::build_signal_matrix;
use crate::clustering::{
    CLUSTERING_DEFINITION, CLUSTERING_KIND, CLUSTERING_SCHEMA_VERSION, ClusteringConfig,
    ClusteringInput, CoChangePairWeight, CoChangeSignalInput, NodeOwnership, NodeTableUse,
    OwnershipSignalInput, SharedTablesSignalInput, SignalAvailability, SignalKind, TableTouchKind,
    cluster_bounded_contexts,
};

fn weighted_graph(nodes: &[&str], edges: &[(&str, &str, u64)]) -> Graph {
    let id_of = |name: &str| -> NodeId {
        NodeId(
            nodes
                .iter()
                .position(|n| *n == name)
                .expect("test: node must exist") as u32,
        )
    };
    Graph {
        schema_version: 1,
        root: "/abs".to_string(),
        semantic: None,
        review_kpis: None,
        nodes: nodes
            .iter()
            .enumerate()
            .map(|(i, n)| Node {
                id: NodeId(i as u32),
                name: (*n).to_string(),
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

fn ring_of_cliques(num_cliques: usize, clique_size: usize) -> Graph {
    let total = num_cliques * clique_size;
    let mut nodes = Vec::with_capacity(total);
    for c in 0..num_cliques {
        for m in 0..clique_size {
            nodes.push(Node {
                id: NodeId((c * clique_size + m) as u32),
                name: format!("ctx_{c:03}/mod_{m:02}"),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            });
        }
    }
    let mut edges = Vec::new();
    for c in 0..num_cliques {
        let base = c * clique_size;
        for i in 0..clique_size {
            for j in (i + 1)..clique_size {
                edges.push(Edge {
                    from: NodeId((base + i) as u32),
                    to: NodeId((base + j) as u32),
                    refs: Vec::new(),
                    count: Some(10),
                });
            }
        }
        let next_base = ((c + 1) % num_cliques) * clique_size;
        edges.push(Edge {
            from: NodeId(base as u32),
            to: NodeId(next_base as u32),
            refs: Vec::new(),
            count: Some(1),
        });
    }
    Graph {
        schema_version: 1,
        root: "/abs".to_string(),
        semantic: None,
        review_kpis: None,
        nodes,
        edges,
    }
}

fn assert_cluster_connected(g: &Graph, members: &[String]) {
    let set: BTreeSet<&str> = members.iter().map(String::as_str).collect();
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for e in &g.edges {
        let f = g.node_name(e.from).unwrap();
        let t = g.node_name(e.to).unwrap();
        if set.contains(f) && set.contains(t) {
            adj.entry(f).or_default().push(t);
            adj.entry(t).or_default().push(f);
        }
    }
    let mut visited = BTreeSet::new();
    let mut q = VecDeque::new();
    visited.insert(members[0].as_str());
    q.push_back(members[0].as_str());
    while let Some(cur) = q.pop_front() {
        for &nbr in adj.get(cur).into_iter().flatten() {
            if visited.insert(nbr) {
                q.push_back(nbr);
            }
        }
    }
    assert_eq!(visited.len(), members.len(), "cluster must be connected");
}

#[test]
fn rejects_invalid_resolution_and_weights() {
    let g = weighted_graph(&["a", "b"], &[("a", "b", 1)]);
    let input = ClusteringInput::from_view(&g);
    let bad_configs = [
        ClusteringConfig {
            resolution: 0.24,
            ..Default::default()
        },
        ClusteringConfig {
            resolution: 4.01,
            ..Default::default()
        },
        ClusteringConfig {
            resolution: f64::NAN,
            ..Default::default()
        },
        ClusteringConfig {
            resolution: f64::INFINITY,
            ..Default::default()
        },
        ClusteringConfig {
            weight_static: -0.1,
            ..Default::default()
        },
        ClusteringConfig {
            weight_co_change: f64::NAN,
            ..Default::default()
        },
        ClusteringConfig {
            weight_shared_tables: f64::INFINITY,
            ..Default::default()
        },
        ClusteringConfig {
            weight_ownership: -1.0,
            ..Default::default()
        },
        ClusteringConfig {
            weight_static: 0.0,
            weight_co_change: 0.0,
            weight_shared_tables: 0.0,
            weight_ownership: 0.0,
            ..Default::default()
        },
        ClusteringConfig {
            max_local_sweeps: 0,
            ..Default::default()
        },
        ClusteringConfig {
            max_levels: 0,
            ..Default::default()
        },
    ];
    for cfg in bad_configs {
        let err = cluster_bounded_contexts(&input, &cfg).unwrap_err();
        assert!(matches!(err, SveloError::Analysis(_)), "{err:?}");
    }
}

#[test]
fn honest_renormalization_matches_explicitly_disabled_optional_signals() {
    let g = weighted_graph(
        &[
            "billing/a",
            "billing/b",
            "billing/c",
            "shipping/a",
            "shipping/b",
            "shipping/c",
        ],
        &[
            ("billing/a", "billing/b", 8),
            ("billing/b", "billing/c", 8),
            ("billing/c", "billing/a", 8),
            ("shipping/a", "shipping/b", 8),
            ("shipping/b", "shipping/c", 8),
            ("shipping/c", "shipping/a", 8),
            ("billing/a", "shipping/a", 1),
        ],
    );
    let missing_report = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig::default(),
    )
    .unwrap();

    let populated_input = ClusteringInput {
        view: &g,
        co_change: Some(CoChangeSignalInput {
            status: SignalAvailability::Available,
            reason: "git ok".into(),
            pairs: vec![CoChangePairWeight {
                left: "billing/a".into(),
                right: "shipping/a".into(),
                jaccard: 0.9,
                shared_commits: 5,
            }],
        }),
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Available,
            reason: "sql ok".into(),
            uses: vec![
                NodeTableUse {
                    node: "billing/a".into(),
                    table: "orders".into(),
                    schema: None,
                    mode: TableTouchKind::Write,
                },
                NodeTableUse {
                    node: "shipping/a".into(),
                    table: "orders".into(),
                    schema: None,
                    mode: TableTouchKind::Read,
                },
            ],
        }),
        ownership: Some(OwnershipSignalInput {
            status: SignalAvailability::Available,
            reason: "codeowners ok".into(),
            nodes: vec![],
        }),
        simulation: None,
    };
    let disabled_cfg = ClusteringConfig {
        weight_static: 0.5,
        weight_co_change: 0.0,
        weight_shared_tables: 0.0,
        weight_ownership: 0.0,
        ..Default::default()
    };
    let disabled_report = cluster_bounded_contexts(&populated_input, &disabled_cfg).unwrap();

    let missing_members: Vec<&[String]> = missing_report
        .clusters
        .iter()
        .map(|c| c.members.as_slice())
        .collect();
    let disabled_members: Vec<&[String]> = disabled_report
        .clusters
        .iter()
        .map(|c| c.members.as_slice())
        .collect();
    assert_eq!(missing_members, disabled_members);
    assert_eq!(
        missing_report.unassigned_nodes,
        disabled_report.unassigned_nodes
    );
    assert_eq!(missing_report.modularity_q, disabled_report.modularity_q);
    assert_eq!(missing_report.signals[0].effective_weight, 1.0);
    assert_eq!(disabled_report.signals[0].effective_weight, 1.0);
    for idx in 1..4 {
        assert_eq!(
            missing_report.signals[idx].status,
            SignalAvailability::Unavailable
        );
        assert_eq!(missing_report.signals[idx].effective_weight, 0.0);
        assert_eq!(
            disabled_report.signals[idx].status,
            SignalAvailability::Disabled
        );
        assert_eq!(disabled_report.signals[idx].effective_weight, 0.0);
    }
}

#[test]
fn two_cliques_with_weak_bridge_cluster_cleanly_and_assign_stable_ids() {
    let g = weighted_graph(
        &[
            "shipping/x",
            "shipping/y",
            "shipping/z",
            "billing/a",
            "billing/b",
            "billing/c",
            "billing/d",
            "orphan/two",
            "orphan/one",
        ],
        &[
            ("billing/a", "billing/b", 12),
            ("billing/b", "billing/c", 12),
            ("billing/c", "billing/d", 12),
            ("billing/d", "billing/a", 12),
            ("billing/a", "billing/c", 12),
            ("billing/b", "billing/d", 12),
            ("shipping/x", "shipping/y", 10),
            ("shipping/y", "shipping/z", 10),
            ("shipping/z", "shipping/x", 10),
            ("billing/a", "shipping/x", 1),
        ],
    );
    let report = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert_eq!(report.schema_version, CLUSTERING_SCHEMA_VERSION);
    assert_eq!(report.definition, CLUSTERING_DEFINITION);
    assert_eq!(report.kind, CLUSTERING_KIND);
    assert!(!report.epistemic_note.is_empty());
    assert!(report.converged);
    assert!(report.modularity_q > 0.3, "q = {}", report.modularity_q);
    assert_eq!(report.clusters.len(), 2);
    assert_eq!(report.clusters[0].id, "bc-1");
    assert_eq!(
        report.clusters[0].members,
        vec!["billing/a", "billing/b", "billing/c", "billing/d"]
    );
    assert_eq!(report.clusters[1].id, "bc-2");
    assert_eq!(
        report.clusters[1].members,
        vec!["shipping/x", "shipping/y", "shipping/z"]
    );
    assert_eq!(report.unassigned_nodes, vec!["orphan/one", "orphan/two"]);
    for c in &report.clusters {
        assert_cluster_connected(&g, &c.members);
    }
}

#[test]
fn permutation_invariance_produces_byte_identical_json() {
    let nodes_a = ["a/1", "a/2", "a/3", "b/1", "b/2", "b/3", "iso"];
    let edges_a = [
        ("a/1", "a/2", 5),
        ("a/2", "a/3", 5),
        ("a/3", "a/1", 5),
        ("b/1", "b/2", 5),
        ("b/2", "b/3", 5),
        ("b/3", "b/1", 5),
        ("a/1", "b/1", 1),
    ];
    let nodes_b = ["iso", "b/3", "a/2", "b/1", "a/3", "b/2", "a/1"];
    let edges_b = [
        ("a/1", "b/1", 1),
        ("b/3", "b/1", 5),
        ("a/2", "a/3", 5),
        ("b/1", "b/2", 5),
        ("a/1", "a/2", 5),
        ("b/2", "b/3", 5),
        ("a/3", "a/1", 5),
    ];
    let r1 = cluster_bounded_contexts(
        &ClusteringInput::from_view(&weighted_graph(&nodes_a, &edges_a)),
        &ClusteringConfig::default(),
    )
    .unwrap();
    let r2 = cluster_bounded_contexts(
        &ClusteringInput::from_view(&weighted_graph(&nodes_b, &edges_b)),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&r1).unwrap(),
        serde_json::to_string(&r2).unwrap()
    );
}

#[test]
fn resolution_parameter_controls_granularity() {
    let g = ring_of_cliques(6, 4);
    let coarse = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig {
            resolution: 0.3,
            ..Default::default()
        },
    )
    .unwrap();
    let fine = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig {
            resolution: 2.5,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        fine.clusters.len() >= coarse.clusters.len(),
        "fine={} coarse={}",
        fine.clusters.len(),
        coarse.clusters.len()
    );
    assert!(fine.clusters.len() >= 6);
}

#[test]
fn multi_signal_co_change_tables_and_ownership_renormalize_and_respect_schema_rule() {
    let g = weighted_graph(&["a", "b", "c", "d"], &[("a", "b", 2), ("c", "d", 2)]);
    let input = ClusteringInput {
        view: &g,
        co_change: Some(CoChangeSignalInput {
            status: SignalAvailability::Available,
            reason: "git ok".into(),
            pairs: vec![CoChangePairWeight {
                left: "b".into(),
                right: "c".into(),
                jaccard: 0.8,
                shared_commits: 4,
            }],
        }),
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Available,
            reason: "sql ok".into(),
            uses: vec![
                // Schema E11 match: sales.orders <-> orders (unnamed)
                NodeTableUse {
                    node: "a".into(),
                    table: "orders".into(),
                    schema: Some("sales".into()),
                    mode: TableTouchKind::Write,
                },
                NodeTableUse {
                    node: "c".into(),
                    table: "orders".into(),
                    schema: None,
                    mode: TableTouchKind::Read,
                },
                // Lookalike non-match: billing.events vs audit.events
                NodeTableUse {
                    node: "b".into(),
                    table: "events".into(),
                    schema: Some("billing".into()),
                    mode: TableTouchKind::Write,
                },
                NodeTableUse {
                    node: "d".into(),
                    table: "events".into(),
                    schema: Some("audit".into()),
                    mode: TableTouchKind::Write,
                },
            ],
        }),
        ownership: Some(OwnershipSignalInput {
            status: SignalAvailability::Available,
            reason: "codeowners ok".into(),
            nodes: vec![
                NodeOwnership {
                    node: "a".into(),
                    owned_files: 2,
                    unowned_files: 0,
                    owner_file_counts: BTreeMap::from([("@team-a".into(), 2)]),
                },
                NodeOwnership {
                    node: "b".into(),
                    owned_files: 2,
                    unowned_files: 0,
                    owner_file_counts: BTreeMap::from([("@team-a".into(), 2)]),
                },
            ],
        }),
        simulation: None,
    };
    let cfg = ClusteringConfig {
        weight_static: 0.4,
        weight_co_change: 0.2,
        weight_shared_tables: 0.2,
        weight_ownership: 0.2,
        ..Default::default()
    };
    let report = cluster_bounded_contexts(&input, &cfg).unwrap();
    let total_eff: f64 = report.signals.iter().map(|s| s.effective_weight).sum();
    assert!((total_eff - 1.0).abs() < 1e-12);
    let tables = report
        .signals
        .iter()
        .find(|s| s.signal == SignalKind::SharedTables)
        .unwrap();
    // Only (a, c) matched; (b, d) had distinct explicit schemas so must NOT contribute.
    assert_eq!(tables.pairs_contributed, 1);
    let owner = report
        .signals
        .iter()
        .find(|s| s.signal == SignalKind::Ownership)
        .unwrap();
    assert_eq!(owner.status, SignalAvailability::Available);
    assert_eq!(owner.pairs_contributed, 1);
}

#[test]
fn leiden_refinement_splits_disconnected_communities_deterministically() {
    // Nodes 0-1 and 2-3 are disconnected pairs both assigned to community 0.
    let level = LevelGraph {
        adj: vec![
            vec![(1, 1.0)],
            vec![(0, 1.0)],
            vec![(3, 1.0)],
            vec![(2, 1.0)],
        ],
        self_weight: vec![0.0; 4],
        degree: vec![1.0; 4],
        min_orig: vec![0, 1, 2, 3],
    };
    let (refined, count) = refine_connected(&level, &[0, 0, 0, 0]);
    assert_eq!(count, 2);
    assert_eq!(refined, vec![0, 0, 1, 1]);
}

#[test]
fn caps_record_non_convergence_without_stalling() {
    let g = ring_of_cliques(8, 4);
    let report = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig {
            max_levels: 1,
            max_local_sweeps: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!report.converged);
    assert_eq!(report.levels, 1);
    assert_eq!(report.total_sweeps, 1);
    assert!(!report.diagnostics.is_empty());
}

#[test]
fn empty_and_all_isolated_graphs_produce_empty_clusters() {
    let empty = weighted_graph(&[], &[]);
    let r_empty = cluster_bounded_contexts(
        &ClusteringInput::from_view(&empty),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert!(r_empty.clusters.is_empty());
    assert!(r_empty.unassigned_nodes.is_empty());
    assert!(r_empty.converged);
    assert_eq!(r_empty.modularity_q, 0.0);

    let iso = weighted_graph(&["z", "a", "m"], &[]);
    let r_iso = cluster_bounded_contexts(
        &ClusteringInput::from_view(&iso),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert!(r_iso.clusters.is_empty());
    assert_eq!(r_iso.unassigned_nodes, vec!["a", "m", "z"]);
}

#[test]
fn cpu_time_grows_near_linearly_with_graph_size() {
    let small_graph = ring_of_cliques(30, 5);
    let large_graph = ring_of_cliques(120, 5);
    let small_input = ClusteringInput::from_view(&small_graph);
    let large_input = ClusteringInput::from_view(&large_graph);
    let cfg = ClusteringConfig::default();

    let (small_s, large_s) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            let m = build_signal_matrix(&small_input, &cfg).unwrap();
            let r = run_louvain(m.node_names.len(), &m.combined_adj, &cfg);
            assert!(r.converged && !r.clusters.is_empty());
        },
        || {
            let m = build_signal_matrix(&large_input, &cfg).unwrap();
            let r = run_louvain(m.node_names.len(), &m.combined_adj, &cfg);
            assert!(r.converged && !r.clusters.is_empty());
        },
    );
    assert!(
        small_s >= svelo_test_support::test_clock::MIN_SMALL_SECS,
        "small run too short: {small_s}s"
    );
    let ratio = large_s / small_s;
    assert!(
        ratio < 10.0,
        "4x graph size took {ratio:.2}x CPU (small={small_s:.4}s, large={large_s:.4}s)"
    );
}
