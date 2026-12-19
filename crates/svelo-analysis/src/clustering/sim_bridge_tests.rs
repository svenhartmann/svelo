use svelo_core::{Cut, Graph, GraphBuilder, Ref, aggregate};

use crate::clustering::{
    ClusteringConfig, ClusteringInput, SimulationContext, cluster_bounded_contexts,
};
use crate::simulate::{SimOp, apply_ops, simulate};

fn hierarchical_graph(files: &[&str], edges: &[(&str, &str, u32)]) -> Graph {
    let mut b = GraphBuilder::new();
    let mut ids = std::collections::BTreeMap::new();
    for &f in files {
        ids.insert(f, b.ensure_path(f, Some("ts")));
    }
    for &(from, to, weight) in edges {
        for line in 1..=weight {
            b.edge(
                ids[from],
                ids[to],
                Ref {
                    file: from.to_string(),
                    line,
                    raw: format!("import {to}"),
                },
            )
            .unwrap();
        }
    }
    b.build("/abs".to_string())
}

#[test]
fn frozen_sim_op_json_contract_round_trips_through_simulate() {
    let full = hierarchical_graph(
        &[
            "billing/a/f.ts",
            "billing/b/f.ts",
            "legacy/c/f.ts",
            "shipping/x/f.ts",
            "shipping/y/f.ts",
        ],
        &[
            ("billing/a/f.ts", "billing/b/f.ts", 10),
            ("billing/b/f.ts", "billing/a/f.ts", 10),
            ("billing/a/f.ts", "legacy/c/f.ts", 10),
            ("legacy/c/f.ts", "billing/b/f.ts", 10),
            ("shipping/x/f.ts", "shipping/y/f.ts", 10),
            ("shipping/y/f.ts", "shipping/x/f.ts", 10),
            ("billing/a/f.ts", "shipping/x/f.ts", 1),
        ],
    );
    let cut = Cut::at_depth(&full, 1);
    let view = aggregate(&full, &cut);
    let input = ClusteringInput {
        view: &view,
        co_change: None,
        shared_tables: None,
        ownership: None,
        simulation: Some(SimulationContext {
            full_graph: &full,
            cut: &cut,
            layers: &[],
        }),
    };
    let report = cluster_bounded_contexts(&input, &ClusteringConfig::default()).unwrap();
    assert_eq!(report.clusters.len(), 2);

    // Extraction cut ops match frozen JSON wire format and round-trip into simulate().
    let billing = &report.clusters[0];
    let cut_json = serde_json::to_string(&billing.extraction_sim.ops).unwrap();
    assert_eq!(
        cut_json,
        r#"[{"cut_edge":{"from":"billing/a","to":"shipping/x"}}]"#
    );
    let cut_back: Vec<SimOp> = serde_json::from_str(&cut_json).unwrap();
    let replayed = simulate(&full, &cut, &cut_back, &[]).unwrap();
    assert_eq!(replayed, billing.extraction_sim.delta);

    // Re-homing move ops match frozen JSON wire format and round-trip into simulate().
    assert_eq!(billing.rehome_sim.target_parent.as_deref(), Some("billing"));
    let move_json = serde_json::to_string(&billing.rehome_sim.ops).unwrap();
    assert_eq!(
        move_json,
        r#"[{"move_node":{"node":"legacy/c","new_parent":"billing"}}]"#
    );
    let move_back: Vec<SimOp> = serde_json::from_str(&move_json).unwrap();
    let move_replayed = simulate(&full, &cut, &move_back, &[]).unwrap();
    assert_eq!(Some(move_replayed), billing.rehome_sim.delta);
}

#[test]
fn cycle_reduction_cuts_decrease_scc_count_and_acd() {
    // Two internal DAGs coupled by a cross-cluster bidirectional cycle (one 2-cluster SCC).
    let full = hierarchical_graph(
        &[
            "billing/a/f.ts",
            "billing/b/f.ts",
            "billing/c/f.ts",
            "shipping/x/f.ts",
            "shipping/y/f.ts",
            "shipping/z/f.ts",
        ],
        &[
            ("billing/a/f.ts", "billing/b/f.ts", 12),
            ("billing/b/f.ts", "billing/c/f.ts", 12),
            ("billing/a/f.ts", "billing/c/f.ts", 12),
            ("shipping/x/f.ts", "shipping/y/f.ts", 12),
            ("shipping/y/f.ts", "shipping/z/f.ts", 12),
            ("shipping/x/f.ts", "shipping/z/f.ts", 12),
            // Cross-cluster cycle: billing/c -> shipping/x and shipping/z -> billing/a
            ("billing/c/f.ts", "shipping/x/f.ts", 1),
            ("shipping/z/f.ts", "billing/a/f.ts", 1),
        ],
    );
    let cut = Cut::at_depth(&full, 1);
    let view = aggregate(&full, &cut);
    let input = ClusteringInput {
        view: &view,
        co_change: None,
        shared_tables: None,
        ownership: None,
        simulation: Some(SimulationContext {
            full_graph: &full,
            cut: &cut,
            layers: &[],
        }),
    };
    let report = cluster_bounded_contexts(&input, &ClusteringConfig::default()).unwrap();
    assert_eq!(report.clusters.len(), 2);
    let decomp = &report.decomposition_sim;
    assert_eq!(decomp.ops.len(), 2);
    assert!(
        decomp.delta.scc_count_after < decomp.delta.scc_count_before,
        "before={} after={}",
        decomp.delta.scc_count_before,
        decomp.delta.scc_count_after
    );
    assert!(
        decomp.delta.acd_after < decomp.delta.acd_before,
        "acd before={} after={}",
        decomp.delta.acd_before,
        decomp.delta.acd_after
    );
    assert_eq!(decomp.delta.scc_count_after, 0);
}

#[test]
fn rehome_skips_name_collisions_cleanly_while_applying_valid_moves() {
    // Complete K5 clique: billing/a, billing/b, billing/d (dominant parent `billing`),
    // plus legacy/c (valid move -> billing/c) and legacy/a (collides with billing/a!).
    let files = [
        "billing/a/f.ts",
        "billing/b/f.ts",
        "billing/d/f.ts",
        "legacy/a/f.ts",
        "legacy/c/f.ts",
    ];
    let mut edges = Vec::new();
    for i in 0..files.len() {
        for j in (i + 1)..files.len() {
            edges.push((files[i], files[j], 10));
        }
    }
    let full = hierarchical_graph(&files, &edges);
    let cut = Cut::at_depth(&full, 1);
    let view = aggregate(&full, &cut);
    let input = ClusteringInput {
        view: &view,
        co_change: None,
        shared_tables: None,
        ownership: None,
        simulation: Some(SimulationContext {
            full_graph: &full,
            cut: &cut,
            layers: &[],
        }),
    };
    let report = cluster_bounded_contexts(&input, &ClusteringConfig::default()).unwrap();
    assert_eq!(report.clusters.len(), 1);
    let rehome = &report.clusters[0].rehome_sim;
    assert_eq!(rehome.target_parent.as_deref(), Some("billing"));
    assert_eq!(
        rehome.ops,
        vec![SimOp::MoveNode {
            node: "legacy/c".into(),
            new_parent: "billing".into(),
        }]
    );
    assert_eq!(rehome.skipped_moves.len(), 1);
    assert_eq!(rehome.skipped_moves[0].node, "legacy/a");
    assert!(
        rehome.skipped_moves[0].reason.contains("collide"),
        "{}",
        rehome.skipped_moves[0].reason
    );
    assert!(rehome.note.is_some());
    assert!(apply_ops(&full, &rehome.ops).is_ok());
}

#[test]
fn edge_cases_empty_graph_single_cluster_and_no_dominant_parent() {
    // 1. Empty graph
    let empty = GraphBuilder::new().build("/abs".into());
    let r_empty = cluster_bounded_contexts(
        &ClusteringInput::from_view(&empty),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert!(r_empty.decomposition_sim.ops.is_empty());
    assert_eq!(r_empty.decomposition_sim.delta.scc_count_before, 0);
    assert_eq!(r_empty.decomposition_sim.delta.scc_count_after, 0);

    // 2. Single cluster spanning 3 unrelated roots -> no dominant parent >= 50%
    let mixed = hierarchical_graph(
        &["alpha/x/f.ts", "beta/y/f.ts", "gamma/z/f.ts"],
        &[
            ("alpha/x/f.ts", "beta/y/f.ts", 10),
            ("beta/y/f.ts", "gamma/z/f.ts", 10),
            ("gamma/z/f.ts", "alpha/x/f.ts", 10),
        ],
    );
    let cut = Cut::at_depth(&mixed, 1);
    let view = aggregate(&mixed, &cut);
    let input = ClusteringInput {
        view: &view,
        co_change: None,
        shared_tables: None,
        ownership: None,
        simulation: Some(SimulationContext {
            full_graph: &mixed,
            cut: &cut,
            layers: &[],
        }),
    };
    let r_mixed = cluster_bounded_contexts(&input, &ClusteringConfig::default()).unwrap();
    assert_eq!(r_mixed.clusters.len(), 1);
    assert!(r_mixed.clusters[0].extraction_sim.ops.is_empty());
    assert!(r_mixed.decomposition_sim.ops.is_empty());
    assert_eq!(
        r_mixed.decomposition_sim.delta.acd_before,
        r_mixed.decomposition_sim.delta.acd_after
    );
    assert_eq!(r_mixed.clusters[0].rehome_sim.target_parent, None);
    assert!(r_mixed.clusters[0].rehome_sim.ops.is_empty());
    assert!(r_mixed.clusters[0].rehome_sim.note.is_some());
}
