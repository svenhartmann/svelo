use std::collections::BTreeMap;

use svelo_core::{Edge, Graph, Node, NodeId, NodeKind, Ref};

use crate::clustering::{
    ClusteringConfig, ClusteringInput, CoChangePairWeight, CoChangeSignalInput, ConwayAlignment,
    NodeOwnership, NodeTableUse, OwnershipSignalInput, SharedTableSeverity,
    SharedTablesSignalInput, SignalAvailability, TableTouchKind, cluster_bounded_contexts,
};

fn build_graph(nodes: &[&str], edges: &[(&str, &str, Option<u64>, usize)]) -> Graph {
    let id_of = |name: &str| -> NodeId {
        NodeId(
            nodes
                .iter()
                .position(|n| *n == name)
                .expect("test: node exists") as u32,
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
            .map(|(i, name)| Node {
                id: NodeId(i as u32),
                name: (*name).to_string(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            })
            .collect(),
        edges: edges
            .iter()
            .map(|(from, to, count, sample_len)| Edge {
                from: id_of(from),
                to: id_of(to),
                refs: (0..*sample_len)
                    .map(|k| Ref {
                        file: (*from).to_string(),
                        line: (k + 1) as u32,
                        raw: format!("import {to}"),
                    })
                    .collect(),
                count: *count,
            })
            .collect(),
    }
}

fn two_cluster_graph() -> Graph {
    build_graph(
        &[
            "billing/api",
            "billing/core",
            "billing/ledger",
            "shipping/api",
            "shipping/pack",
            "shipping/track",
        ],
        &[
            ("billing/api", "billing/core", Some(10), 1),
            ("billing/core", "billing/ledger", Some(10), 1),
            ("billing/ledger", "billing/api", Some(10), 1),
            ("shipping/api", "shipping/pack", Some(10), 1),
            ("shipping/pack", "shipping/track", Some(10), 1),
            ("shipping/track", "shipping/api", Some(10), 1),
            ("billing/api", "shipping/api", Some(5), 1),
            // Legacy edge without `count`: count_is_lower_bound == true, weight == 2
            ("shipping/track", "billing/ledger", None, 2),
        ],
    )
}

#[test]
fn cohesion_coupling_signal_breakdown_and_cut_edges_are_exact() {
    let g = two_cluster_graph();
    let input = ClusteringInput {
        view: &g,
        co_change: Some(CoChangeSignalInput {
            status: SignalAvailability::Available,
            reason: "git ok".into(),
            pairs: vec![CoChangePairWeight {
                left: "billing/api".into(),
                right: "billing/core".into(),
                jaccard: 0.6,
                shared_commits: 4,
            }],
        }),
        shared_tables: None,
        ownership: None,
        simulation: None,
    };
    let report = cluster_bounded_contexts(&input, &ClusteringConfig::default()).unwrap();
    assert_eq!(report.clusters.len(), 2);
    let billing = report
        .clusters
        .iter()
        .find(|c| c.members.contains(&"billing/api".to_string()))
        .unwrap();
    assert_eq!(billing.label, "billing");
    assert_eq!(billing.internal_static_edges, 3);
    assert!(billing.internal_weight > 0.0);
    assert!(billing.external_weight > 0.0);
    let expected_ratio =
        billing.internal_weight / (billing.internal_weight + billing.external_weight);
    assert!((billing.cohesion_ratio - expected_ratio).abs() < 1e-12);
    let sum_breakdown = billing.signal_breakdown.static_dep
        + billing.signal_breakdown.co_change
        + billing.signal_breakdown.shared_tables
        + billing.signal_breakdown.ownership;
    assert!((sum_breakdown - billing.internal_weight).abs() < 1e-12);
    assert!(billing.signal_breakdown.co_change > 0.0);

    assert_eq!(billing.cut_edges.len(), 2);
    assert_eq!(billing.cut_edges[0].from, "billing/api");
    assert_eq!(billing.cut_edges[0].to, "shipping/api");
    assert_eq!(billing.cut_edges[0].ref_count, 5);
    assert!(!billing.cut_edges[0].count_is_lower_bound);
    assert!(billing.cut_edges[0].other_cluster.is_some());

    assert_eq!(billing.cut_edges[1].from, "shipping/track");
    assert_eq!(billing.cut_edges[1].to, "billing/ledger");
    assert_eq!(billing.cut_edges[1].ref_count, 2);
    assert!(billing.cut_edges[1].count_is_lower_bound);
}

#[test]
fn labels_use_common_prefix_or_hub_mixed_fallback() {
    let g = build_graph(
        &[
            "orders/hub",
            "payments/charge",
            "shipping/label",
            "app/billing/a",
            "app/billing/b",
        ],
        &[
            ("orders/hub", "payments/charge", Some(20), 1),
            ("orders/hub", "shipping/label", Some(20), 1),
            ("payments/charge", "shipping/label", Some(5), 1),
            ("app/billing/a", "app/billing/b", Some(20), 1),
        ],
    );
    let report = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert_eq!(report.clusters.len(), 2);
    assert_eq!(report.clusters[0].label, "orders (mixed)");
    assert_eq!(report.clusters[1].label, "app/billing");
}

#[test]
fn shared_tables_classify_write_read_high_read_read_medium_and_exclusive_owned() {
    let g = two_cluster_graph();
    let input = ClusteringInput {
        view: &g,
        co_change: None,
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Available,
            reason: "sql ok".into(),
            uses: vec![
                NodeTableUse {
                    node: "billing/core".into(),
                    table: "orders".into(),
                    schema: None,
                    mode: TableTouchKind::Write,
                },
                NodeTableUse {
                    node: "shipping/api".into(),
                    table: "orders".into(),
                    schema: None,
                    mode: TableTouchKind::Read,
                },
                NodeTableUse {
                    node: "billing/api".into(),
                    table: "catalog".into(),
                    schema: None,
                    mode: TableTouchKind::Read,
                },
                NodeTableUse {
                    node: "shipping/pack".into(),
                    table: "catalog".into(),
                    schema: None,
                    mode: TableTouchKind::Read,
                },
                NodeTableUse {
                    node: "billing/ledger".into(),
                    table: "invoices".into(),
                    schema: None,
                    mode: TableTouchKind::Write,
                },
            ],
        }),
        ownership: None,
        simulation: None,
    };
    let report = cluster_bounded_contexts(
        &input,
        &ClusteringConfig {
            weight_shared_tables: 0.05,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report.clusters.len(), 2);
    assert_eq!(report.shared_tables.len(), 2);

    let orders = &report.shared_tables[0];
    assert_eq!(orders.table, "orders");
    assert_eq!(orders.severity, SharedTableSeverity::High);
    assert_eq!(orders.writers, vec!["bc-1"]);
    assert_eq!(orders.readers, vec!["bc-2"]);
    assert!(orders.warning.contains("orders"));

    let catalog = &report.shared_tables[1];
    assert_eq!(catalog.table, "catalog");
    assert_eq!(catalog.severity, SharedTableSeverity::Medium);
    assert!(catalog.writers.is_empty());
    assert_eq!(catalog.readers, vec!["bc-1", "bc-2"]);

    assert_eq!(report.clusters[0].owned_tables.len(), 1);
    assert_eq!(report.clusters[0].owned_tables[0].table, "invoices");
    assert!(report.clusters[1].owned_tables.is_empty());
    assert_eq!(report.clusters[0].shared_tables.len(), 2);
    assert_eq!(report.clusters[1].shared_tables.len(), 2);
}

#[test]
fn shared_tables_lookalike_schemas_stay_distinct_while_unnamed_matches_named() {
    let g = two_cluster_graph();
    let input = ClusteringInput {
        view: &g,
        co_change: None,
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Available,
            reason: "sql ok".into(),
            uses: vec![
                // Lookalike: billing.events vs audit.events -> MUST NOT be shared
                NodeTableUse {
                    node: "billing/api".into(),
                    table: "events".into(),
                    schema: Some("billing".into()),
                    mode: TableTouchKind::Write,
                },
                NodeTableUse {
                    node: "shipping/api".into(),
                    table: "events".into(),
                    schema: Some("audit".into()),
                    mode: TableTouchKind::Write,
                },
                // ADR 0012 E11: sales.orders + unnamed orders -> MUST be shared
                NodeTableUse {
                    node: "billing/core".into(),
                    table: "orders".into(),
                    schema: Some("sales".into()),
                    mode: TableTouchKind::Write,
                },
                NodeTableUse {
                    node: "shipping/pack".into(),
                    table: "orders".into(),
                    schema: None,
                    mode: TableTouchKind::Read,
                },
            ],
        }),
        ownership: None,
        simulation: None,
    };
    let report = cluster_bounded_contexts(
        &input,
        &ClusteringConfig {
            weight_shared_tables: 0.05,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report.shared_tables.len(), 1);
    assert_eq!(report.shared_tables[0].table, "orders");
    assert_eq!(report.shared_tables[0].schema.as_deref(), Some("sales"));
    assert_eq!(report.shared_tables[0].severity, SharedTableSeverity::High);

    // Both clusters exclusively own their own schema-qualified `events` table.
    assert_eq!(report.clusters[0].owned_tables.len(), 1);
    assert_eq!(report.clusters[0].owned_tables[0].table, "events");
    assert_eq!(
        report.clusters[0].owned_tables[0].schema.as_deref(),
        Some("billing")
    );
    assert_eq!(report.clusters[1].owned_tables.len(), 1);
    assert_eq!(report.clusters[1].owned_tables[0].table, "events");
    assert_eq!(
        report.clusters[1].owned_tables[0].schema.as_deref(),
        Some("audit")
    );
}

#[test]
fn conway_alignment_classifies_teams_splits_and_missing_codeowners() {
    // 4 disconnected cliques so each clique is deterministically its own cluster.
    let g = build_graph(
        &["a/1", "a/2", "b/1", "b/2", "c/1", "c/2", "d/1", "d/2"],
        &[
            ("a/1", "a/2", Some(5), 1),
            ("b/1", "b/2", Some(5), 1),
            ("c/1", "c/2", Some(5), 1),
            ("d/1", "d/2", Some(5), 1),
        ],
    );
    let ownership = OwnershipSignalInput {
        status: SignalAvailability::Available,
        reason: "CODEOWNERS parsed".into(),
        nodes: vec![
            // Cluster a: 1 team -> Aligned
            NodeOwnership {
                node: "a/1".into(),
                owned_files: 4,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([("@team-a".into(), 4)]),
            },
            NodeOwnership {
                node: "a/2".into(),
                owned_files: 1,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([("@team-b".into(), 1)]),
            },
            // Cluster b: 2 teams (60/40) -> Shared
            NodeOwnership {
                node: "b/1".into(),
                owned_files: 3,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([("@team-b".into(), 3)]),
            },
            NodeOwnership {
                node: "b/2".into(),
                owned_files: 2,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([("@team-c".into(), 2)]),
            },
            // Cluster c: 3 teams (40/30/30) -> Fragmented
            NodeOwnership {
                node: "c/1".into(),
                owned_files: 7,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([("@team-x".into(), 4), ("@team-y".into(), 3)]),
            },
            NodeOwnership {
                node: "c/2".into(),
                owned_files: 3,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([("@team-z".into(), 3)]),
            },
            // Cluster d: no owned files -> Unknown
            NodeOwnership {
                node: "d/1".into(),
                owned_files: 0,
                unowned_files: 3,
                owner_file_counts: BTreeMap::new(),
            },
        ],
    };
    let input = ClusteringInput {
        view: &g,
        co_change: None,
        shared_tables: None,
        ownership: Some(ownership),
        simulation: None,
    };
    // Default weight_ownership == 0.0 still runs Conway evaluation!
    let report = cluster_bounded_contexts(&input, &ClusteringConfig::default()).unwrap();
    assert_eq!(report.conway_summary.status, SignalAvailability::Available);
    assert_eq!(report.conway_summary.aligned_clusters, 1);
    assert_eq!(report.conway_summary.shared_clusters, 1);
    assert_eq!(report.conway_summary.fragmented_clusters, 1);
    assert_eq!(report.conway_summary.unknown_clusters, 1);
    assert_eq!(
        report.clusters[0].ownership.alignment,
        ConwayAlignment::Aligned
    );
    assert_eq!(
        report.clusters[1].ownership.alignment,
        ConwayAlignment::Shared
    );
    assert_eq!(
        report.clusters[2].ownership.alignment,
        ConwayAlignment::Fragmented
    );
    assert_eq!(
        report.clusters[3].ownership.alignment,
        ConwayAlignment::Unknown
    );

    // @team-b spans cluster bc-1 (a) and bc-2 (b)
    assert_eq!(report.conway_summary.cross_cluster_owner_splits.len(), 1);
    assert_eq!(
        report.conway_summary.cross_cluster_owner_splits[0].owner,
        "@team-b"
    );
    assert_eq!(
        report.conway_summary.cross_cluster_owner_splits[0].clusters,
        vec!["bc-1", "bc-2"]
    );

    // Without CODEOWNERS: status Unavailable, all clusters Unknown.
    let no_owner = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert_eq!(
        no_owner.conway_summary.status,
        SignalAvailability::Unavailable
    );
    assert_eq!(no_owner.conway_summary.unknown_clusters, 4);
    assert!(
        no_owner
            .conway_summary
            .cross_cluster_owner_splits
            .is_empty()
    );
}
