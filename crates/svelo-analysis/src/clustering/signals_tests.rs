// SPEC: R7
//! Unit tests for multi-signal affinity normalization and weight
//! renormalization in `clustering/signals.rs`.
use std::collections::BTreeMap;
use svelo_core::{Edge, Graph, Node, NodeId, NodeKind, Ref};

use super::signals::{
    ClusteringConfig, ClusteringInput, CoChangePairWeight, CoChangeSignalInput, MAX_RESOLUTION,
    MIN_RESOLUTION, NodeOwnership, NodeTableUse, OwnershipSignalInput, SharedTablesSignalInput,
    SignalAvailability, SignalKind, SignalStatus, TableTouchKind, build_signal_matrix,
};

fn make_graph(nodes: &[&str], edges: &[(&str, &str, Option<u64>, usize)]) -> Graph {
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
            .map(|(from, to, count, refs)| Edge {
                from: id_of(from),
                to: id_of(to),
                refs: (0..*refs)
                    .map(|k| Ref {
                        file: (*from).into(),
                        line: (k + 1) as u32,
                        raw: format!("use {to}"),
                    })
                    .collect(),
                count: *count,
            })
            .collect(),
    }
}

fn signal_status(signals: &[SignalStatus], kind: SignalKind) -> &SignalStatus {
    signals
        .iter()
        .find(|s| s.signal == kind)
        .expect("signal status present")
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn config_validation_enforces_resolution_weight_and_iteration_bounds() {
    // SPEC: R7
    assert!(ClusteringConfig::default().validate().is_ok());

    let min_res = ClusteringConfig {
        resolution: MIN_RESOLUTION,
        ..Default::default()
    };
    assert!(min_res.validate().is_ok());

    let max_res = ClusteringConfig {
        resolution: MAX_RESOLUTION,
        ..Default::default()
    };
    assert!(max_res.validate().is_ok());

    for bad_res in [0.24, 4.01, f64::NAN, f64::INFINITY] {
        let cfg = ClusteringConfig {
            resolution: bad_res,
            ..Default::default()
        };
        assert!(cfg.validate().is_err(), "resolution {bad_res} should fail");
    }

    for bad_w in [-0.1, f64::NAN, f64::INFINITY] {
        let cfg = ClusteringConfig {
            weight_co_change: bad_w,
            ..Default::default()
        };
        assert!(cfg.validate().is_err(), "weight {bad_w} should fail");
    }

    let zero_weights = ClusteringConfig {
        weight_static: 0.0,
        weight_co_change: 0.0,
        weight_shared_tables: 0.0,
        weight_ownership: 0.0,
        ..Default::default()
    };
    assert!(zero_weights.validate().is_err());

    let zero_sweeps = ClusteringConfig {
        max_local_sweeps: 0,
        ..Default::default()
    };
    assert!(zero_sweeps.validate().is_err());

    let zero_levels = ClusteringConfig {
        max_levels: 0,
        ..Default::default()
    };
    assert!(zero_levels.validate().is_err());
}

#[test]
fn empty_and_single_node_graphs_produce_empty_adjacency_and_available_static() {
    // SPEC: R7
    let empty = make_graph(&[], &[]);
    let m0 = build_signal_matrix(
        &ClusteringInput::from_view(&empty),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert!(m0.node_names.is_empty());
    assert!(m0.combined_adj.is_empty());
    assert!(m0.static_pairs.is_empty());
    let s0 = signal_status(&m0.signals, SignalKind::StaticDep);
    assert_eq!(s0.status, SignalAvailability::Available);
    assert_close(s0.effective_weight, 1.0);
    assert!(s0.reason.contains("no inter-node edges"));

    let single = make_graph(&["solo"], &[("solo", "solo", Some(7), 1)]);
    let m1 = build_signal_matrix(
        &ClusteringInput::from_view(&single),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert_eq!(m1.node_names, vec!["solo"]);
    assert_eq!(m1.combined_adj, vec![Vec::<(usize, f64)>::new()]);
    assert!(m1.static_pairs.is_empty());
}

#[test]
fn canonical_nodes_sort_deterministically_and_skip_self_and_zero_edges() {
    // SPEC: R7
    let mut g = make_graph(
        &["zeta", "alpha", "mid"],
        &[
            ("zeta", "zeta", Some(5), 1),
            ("alpha", "mid", Some(0), 0),
            ("zeta", "alpha", Some(4), 1),
        ],
    );
    // Add an edge pointing to an out-of-graph NodeId to verify it is ignored.
    g.edges.push(Edge {
        from: NodeId(0),
        to: NodeId(99),
        refs: vec![],
        count: Some(10),
    });

    let m = build_signal_matrix(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert_eq!(m.node_names, vec!["alpha", "mid", "zeta"]);
    assert_eq!(m.name_to_idx["alpha"], 0);
    assert_eq!(m.name_to_idx["mid"], 1);
    assert_eq!(m.name_to_idx["zeta"], 2);
    assert_eq!(m.static_pairs.len(), 1);
    assert_close(m.static_pairs[&(0, 2)], 1.0);
}

#[test]
fn static_signal_merges_bidirectional_edges_with_log_damping() {
    // SPEC: R7
    let g = make_graph(
        &["a", "b", "c"],
        &[
            ("a", "b", Some(3), 1),
            ("b", "a", Some(5), 1), // combined raw = 8
            ("b", "c", Some(2), 1), // combined raw = 2
        ],
    );
    let m = build_signal_matrix(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig::default(),
    )
    .unwrap();
    let expected_weak = (1.0_f64 + 2.0).ln() / (1.0_f64 + 8.0).ln();
    assert_close(m.static_pairs[&(0, 1)], 1.0);
    assert_close(m.static_pairs[&(1, 2)], expected_weak);
    assert_eq!(
        signal_status(&m.signals, SignalKind::StaticDep).pairs_contributed,
        2
    );
}

#[test]
fn co_change_signal_clamps_dedups_and_filters_invalid_pairs() {
    // SPEC: R7
    let g = make_graph(&["a", "b", "c"], &[]);
    let input = ClusteringInput {
        view: &g,
        co_change: Some(CoChangeSignalInput {
            status: SignalAvailability::Partial,
            reason: "shallow git history".into(),
            pairs: vec![
                CoChangePairWeight {
                    left: "b".into(),
                    right: "a".into(),
                    jaccard: 0.3,
                    shared_commits: 2,
                },
                CoChangePairWeight {
                    left: "a".into(),
                    right: "b".into(),
                    jaccard: 0.8,
                    shared_commits: 5,
                },
                CoChangePairWeight {
                    left: "b".into(),
                    right: "c".into(),
                    jaccard: 1.5,
                    shared_commits: 9,
                },
                CoChangePairWeight {
                    left: "a".into(),
                    right: "a".into(),
                    jaccard: 0.9,
                    shared_commits: 4,
                },
                CoChangePairWeight {
                    left: "a".into(),
                    right: "c".into(),
                    jaccard: 0.0,
                    shared_commits: 1,
                },
                CoChangePairWeight {
                    left: "a".into(),
                    right: "c".into(),
                    jaccard: f64::NAN,
                    shared_commits: 1,
                },
                CoChangePairWeight {
                    left: "ghost".into(),
                    right: "a".into(),
                    jaccard: 0.5,
                    shared_commits: 1,
                },
            ],
        }),
        shared_tables: None,
        ownership: None,
        simulation: None,
    };
    let m = build_signal_matrix(&input, &ClusteringConfig::default()).unwrap();
    assert_eq!(m.co_change_pairs.len(), 2);
    assert_close(m.co_change_pairs[&(0, 1)], 0.8);
    assert_close(m.co_change_pairs[&(1, 2)], 1.0);
    let st = signal_status(&m.signals, SignalKind::CoChange);
    assert_eq!(st.status, SignalAvailability::Partial);
    assert_eq!(st.pairs_contributed, 2);
}

#[test]
fn shared_tables_scores_case_insensitively_with_schema_and_write_weights() {
    // SPEC: R7
    let g = make_graph(&["a", "b", "c"], &[]);
    let uses = vec![
        NodeTableUse {
            node: "a".into(),
            table: "Orders".into(),
            schema: Some("PUBLIC".into()),
            mode: TableTouchKind::Read,
        },
        NodeTableUse {
            node: "b".into(),
            table: "orders".into(),
            schema: Some("public".into()),
            mode: TableTouchKind::Write,
        },
        NodeTableUse {
            node: "b".into(),
            table: "invoices".into(),
            schema: None,
            mode: TableTouchKind::Declaration,
        },
        NodeTableUse {
            node: "c".into(),
            table: "invoices".into(),
            schema: Some("billing".into()),
            mode: TableTouchKind::Read,
        },
        // Disjoint named schemas on same table name must not match a <-> c.
        NodeTableUse {
            node: "c".into(),
            table: "orders".into(),
            schema: Some("archive".into()),
            mode: TableTouchKind::Write,
        },
        NodeTableUse {
            node: "unknown_node".into(),
            table: "orders".into(),
            schema: None,
            mode: TableTouchKind::Write,
        },
    ];
    let input = ClusteringInput {
        view: &g,
        co_change: None,
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Available,
            reason: "sql ok".into(),
            uses,
        }),
        ownership: None,
        simulation: None,
    };
    let m = build_signal_matrix(&input, &ClusteringConfig::default()).unwrap();
    // a(1 table: public.orders) & b(2 tables: public.orders, invoices) share 1 write -> 1.0 / (1+2-1) = 0.5
    assert_close(m.table_pairs[&(0, 1)], 0.5);
    // b(2) & c(2: billing.invoices, archive.orders) share 1 read/decl (None matches Some("billing")) -> 0.5 / (2+2-1) = 1/6
    assert_close(m.table_pairs[&(1, 2)], 0.5 / 3.0);
    // a(public.orders) & c(archive.orders) do NOT match schemas
    assert!(!m.table_pairs.contains_key(&(0, 2)));
}

#[test]
fn ownership_signal_defaults_disabled_and_scores_jaccard_when_opted_in() {
    // SPEC: R7
    let g = make_graph(&["a", "b", "c"], &[]);
    let ownership = OwnershipSignalInput {
        status: SignalAvailability::Available,
        reason: "codeowners loaded".into(),
        nodes: vec![
            NodeOwnership {
                node: "a".into(),
                owned_files: 3,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([
                    ("@team-core".into(), 2),
                    ("@team-zero".into(), 0),
                ]),
            },
            NodeOwnership {
                node: "b".into(),
                owned_files: 4,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([
                    ("@team-core".into(), 1),
                    ("@team-pay".into(), 3),
                ]),
            },
            NodeOwnership {
                node: "c".into(),
                owned_files: 1,
                unowned_files: 0,
                owner_file_counts: BTreeMap::from([("@team-zero".into(), 1)]),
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

    let m_default = build_signal_matrix(&input, &ClusteringConfig::default()).unwrap();
    let st_def = signal_status(&m_default.signals, SignalKind::Ownership);
    assert_eq!(st_def.status, SignalAvailability::Disabled);
    assert_close(st_def.effective_weight, 0.0);
    assert!(m_default.ownership_pairs.is_empty());

    let cfg_opt_in = ClusteringConfig {
        weight_ownership: 0.25,
        ..Default::default()
    };
    let m_opt = build_signal_matrix(&input, &cfg_opt_in).unwrap();
    // a: {@team-core}, b: {@team-core, @team-pay} -> Jaccard = 1 / 2 = 0.5; @team-zero count=0 ignored
    assert_eq!(m_opt.ownership_pairs.len(), 1);
    assert_close(m_opt.ownership_pairs[&(0, 1)], 0.5);
    assert!(!m_opt.ownership_pairs.contains_key(&(0, 2)));
}

#[test]
fn renormalize_weights_redistributes_across_active_signals_only() {
    // SPEC: R7
    let g = make_graph(&["a", "b"], &[("a", "b", Some(1), 1)]);
    let input = ClusteringInput {
        view: &g,
        co_change: Some(CoChangeSignalInput {
            status: SignalAvailability::Partial,
            reason: "partial git".into(),
            pairs: vec![],
        }),
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Unavailable,
            reason: "no sql".into(),
            uses: vec![],
        }),
        ownership: None,
        simulation: None,
    };
    let m = build_signal_matrix(&input, &ClusteringConfig::default()).unwrap();
    // static=0.50 (Available) + co_change=0.25 (Partial) => 2/3 and 1/3
    assert_close(
        signal_status(&m.signals, SignalKind::StaticDep).effective_weight,
        2.0 / 3.0,
    );
    assert_close(
        signal_status(&m.signals, SignalKind::CoChange).effective_weight,
        1.0 / 3.0,
    );
    assert_close(
        signal_status(&m.signals, SignalKind::SharedTables).effective_weight,
        0.0,
    );
    assert_close(
        signal_status(&m.signals, SignalKind::Ownership).effective_weight,
        0.0,
    );
    let total: f64 = m.signals.iter().map(|s| s.effective_weight).sum();
    assert_close(total, 1.0);
}

#[test]
fn renormalize_weights_errors_when_no_active_signal_has_positive_weight() {
    // SPEC: R7
    let g = make_graph(&["a", "b"], &[]);
    let cfg = ClusteringConfig {
        weight_static: 0.0,
        weight_co_change: 0.5,
        weight_shared_tables: 0.5,
        weight_ownership: 0.0,
        ..Default::default()
    };
    let err = build_signal_matrix(&ClusteringInput::from_view(&g), &cfg)
        .err()
        .expect("should fail when all weighted signals are unavailable");
    assert!(
        err.to_string().contains("no active clustering signals"),
        "unexpected error: {err}"
    );
}

#[test]
fn combined_adjacency_sums_weighted_active_signals_symmetrically() {
    // SPEC: R7
    let g = make_graph(&["a", "b", "c"], &[("a", "b", Some(4), 1)]);
    let input = ClusteringInput {
        view: &g,
        co_change: Some(CoChangeSignalInput {
            status: SignalAvailability::Available,
            reason: "ok".into(),
            pairs: vec![CoChangePairWeight {
                left: "a".into(),
                right: "b".into(),
                jaccard: 0.5,
                shared_commits: 3,
            }],
        }),
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Available,
            reason: "ok".into(),
            uses: vec![
                NodeTableUse {
                    node: "b".into(),
                    table: "t".into(),
                    schema: None,
                    mode: TableTouchKind::Write,
                },
                NodeTableUse {
                    node: "c".into(),
                    table: "t".into(),
                    schema: None,
                    mode: TableTouchKind::Write,
                },
            ],
        }),
        ownership: None,
        simulation: None,
    };
    let m = build_signal_matrix(&input, &ClusteringConfig::default()).unwrap();
    // weights: static 0.50, co_change 0.25, shared_tables 0.25 (sum = 1.0)
    // (a,b): 0.50*1.0 + 0.25*0.5 = 0.625; (b,c): 0.25*1.0 = 0.25
    assert_eq!(m.combined_adj[0].len(), 1);
    assert_eq!(m.combined_adj[0][0].0, 1);
    assert_close(m.combined_adj[0][0].1, 0.625);

    assert_eq!(m.combined_adj[1].len(), 2);
    assert_eq!(m.combined_adj[1][0].0, 0);
    assert_close(m.combined_adj[1][0].1, 0.625);
    assert_eq!(m.combined_adj[1][1].0, 2);
    assert_close(m.combined_adj[1][1].1, 0.25);

    assert_eq!(m.combined_adj[2].len(), 1);
    assert_eq!(m.combined_adj[2][0].0, 1);
    assert_close(m.combined_adj[2][0].1, 0.25);
}

#[test]
fn unavailable_and_disabled_signals_always_have_zero_effective_weight() {
    // SPEC: R7
    let g = make_graph(&["a", "b"], &[("a", "b", Some(1), 1)]);
    let input = ClusteringInput {
        view: &g,
        co_change: Some(CoChangeSignalInput {
            status: SignalAvailability::Disabled,
            reason: "disabled by user".into(),
            pairs: vec![CoChangePairWeight {
                left: "a".into(),
                right: "b".into(),
                jaccard: 0.9,
                shared_commits: 5,
            }],
        }),
        shared_tables: Some(SharedTablesSignalInput {
            status: SignalAvailability::Disabled,
            reason: "sql skipped".into(),
            uses: vec![],
        }),
        ownership: Some(OwnershipSignalInput {
            status: SignalAvailability::Unavailable,
            reason: "no CODEOWNERS".into(),
            nodes: vec![],
        }),
        simulation: None,
    };
    let cfg = ClusteringConfig {
        weight_ownership: 0.2,
        ..Default::default()
    };
    let m = build_signal_matrix(&input, &cfg).unwrap();
    assert!(m.co_change_pairs.is_empty());
    assert_eq!(
        signal_status(&m.signals, SignalKind::CoChange).status,
        SignalAvailability::Disabled
    );
    assert_close(
        signal_status(&m.signals, SignalKind::CoChange).effective_weight,
        0.0,
    );
    assert_eq!(
        signal_status(&m.signals, SignalKind::SharedTables).status,
        SignalAvailability::Disabled
    );
    assert_eq!(
        signal_status(&m.signals, SignalKind::Ownership).status,
        SignalAvailability::Unavailable
    );
    assert_close(
        signal_status(&m.signals, SignalKind::StaticDep).effective_weight,
        1.0,
    );
}
