//! Tests for Core-Periphery classification and Hub-Like Dependency detection (R3).

use std::hint::black_box;

use svelo_core::{CorePeriphery, Edge, Graph, HubLikeDependency, Node, NodeId, NodeKind};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::scc::{Scc, find_sccs};
use crate::structural_smells::{
    MAX_HUB_LIKE, core_periphery, core_periphery_with_sccs, hub_like_dependencies,
};
use crate::tests_helpers::graph;

fn assert_cp_invariants(cp: &CorePeriphery) {
    let sum = cp.core + cp.shared + cp.control + cp.periphery + cp.isolated;
    assert_eq!(sum, cp.total, "disjoint category counts must equal total");
    if cp.total == 0 {
        assert_eq!(cp.core_share, 0.0);
        assert_eq!(cp.shared_share, 0.0);
        assert_eq!(cp.control_share, 0.0);
        assert_eq!(cp.periphery_share, 0.0);
        assert_eq!(cp.isolated_share, 0.0);
        return;
    }
    let total_f = cp.total as f64;
    assert!((cp.core_share - cp.core as f64 / total_f).abs() < 1e-12);
    assert!((cp.shared_share - cp.shared as f64 / total_f).abs() < 1e-12);
    assert!((cp.control_share - cp.control as f64 / total_f).abs() < 1e-12);
    assert!((cp.periphery_share - cp.periphery as f64 / total_f).abs() < 1e-12);
    assert!((cp.isolated_share - cp.isolated as f64 / total_f).abs() < 1e-12);
    let share_sum =
        cp.core_share + cp.shared_share + cp.control_share + cp.periphery_share + cp.isolated_share;
    assert!(
        (share_sum - 1.0).abs() < 1e-9,
        "share sum must equal 1.0, got {share_sum}"
    );
}

fn build_scaling_graph(n: u32, with_hub: bool) -> Graph {
    let edge = |from: u32, to: u32| Edge {
        from: NodeId(from),
        to: NodeId(to),
        refs: Vec::new(),
        count: None,
    };
    let mut edges = Vec::new();
    if with_hub {
        for i in 1..=4 {
            edges.push(edge(i, 0));
        }
        for i in 5..=8 {
            edges.push(edge(0, i));
        }
        for i in 9..(n - 1) {
            edges.push(edge(i, i + 1));
        }
    } else {
        for i in 0..(n - 1) {
            edges.push(edge(i, i + 1));
            if i % 5 == 0 && i + 1 < n - 1 {
                edges.push(edge(i, n - 1));
            }
        }
        edges.push(edge(n - 1, n - 2));
    }
    Graph {
        schema_version: 1,
        root: "/abs".to_string(),
        nodes: (0..n)
            .map(|i| Node {
                id: NodeId(i),
                name: format!("n{i:04}"),
                kind: NodeKind::File,
                parent: None,
                lang: None,
            })
            .collect(),
        edges,
        semantic: None,
        review_kpis: None,
    }
}

#[test]
fn core_periphery_empty_and_isolated_graphs() {
    // SPEC: R3
    let empty = graph(&[], &[]);
    let cp_empty = core_periphery(&empty);
    assert_eq!(cp_empty, CorePeriphery::default());
    assert_cp_invariants(&cp_empty);
    assert_eq!(
        core_periphery_with_sccs(&empty, &find_sccs(&empty)),
        cp_empty
    );

    let single = graph(&["solo"], &[]);
    let cp_single = core_periphery(&single);
    assert_eq!(
        (
            cp_single.core,
            cp_single.shared,
            cp_single.control,
            cp_single.periphery,
            cp_single.isolated,
            cp_single.total
        ),
        (0, 0, 0, 0, 1, 1)
    );
    assert!((cp_single.isolated_share - 1.0).abs() < 1e-12);
    assert_cp_invariants(&cp_single);

    let three_iso = graph(&["a", "b", "c"], &[]);
    let cp_iso = core_periphery(&three_iso);
    assert_eq!((cp_iso.isolated, cp_iso.total), (3, 3));
    assert!((cp_iso.isolated_share - 1.0).abs() < 1e-12);
    assert_cp_invariants(&cp_iso);
}

#[test]
fn core_periphery_full_cycles_are_all_core() {
    // SPEC: R3
    let f1: fn(&Graph) -> CorePeriphery = core_periphery;
    let f2: fn(&Graph, &[Scc]) -> CorePeriphery = core_periphery_with_sccs;

    let pair = graph(&["a", "b"], &[("a", "b"), ("b", "a")]);
    let cp_pair = f1(&pair);
    assert_eq!((cp_pair.core, cp_pair.total), (2, 2));
    assert!((cp_pair.core_share - 1.0).abs() < 1e-12);
    assert_cp_invariants(&cp_pair);
    assert_eq!(f2(&pair, &find_sccs(&pair)), cp_pair);

    let quad = graph(
        &["a", "b", "c", "d"],
        &[("a", "b"), ("b", "c"), ("c", "d"), ("d", "a")],
    );
    let cp_quad = f1(&quad);
    assert_eq!(
        (
            cp_quad.core,
            cp_quad.shared,
            cp_quad.control,
            cp_quad.periphery,
            cp_quad.isolated,
            cp_quad.total
        ),
        (4, 0, 0, 0, 0, 4)
    );
    assert!((cp_quad.core_share - 1.0).abs() < 1e-12);
    assert_cp_invariants(&cp_quad);
    assert_eq!(f2(&quad, &find_sccs(&quad)), cp_quad);
}

#[test]
fn core_periphery_star_classifies_sink_shared_and_callers_periphery() {
    // SPEC: R3
    let sink_star = graph(
        &["u1", "u2", "u3", "u4", "sink"],
        &[
            ("u1", "sink"),
            ("u2", "sink"),
            ("u3", "sink"),
            ("u4", "sink"),
        ],
    );
    let cp = core_periphery(&sink_star);
    assert_eq!(
        (
            cp.core,
            cp.shared,
            cp.control,
            cp.periphery,
            cp.isolated,
            cp.total
        ),
        (0, 1, 0, 4, 0, 5)
    );
    assert!((cp.shared_share - 0.2).abs() < 1e-12);
    assert!((cp.periphery_share - 0.8).abs() < 1e-12);
    assert_cp_invariants(&cp);

    let ctrl_star = graph(
        &["ctrl", "l1", "l2", "l3", "l4"],
        &[
            ("ctrl", "l1"),
            ("ctrl", "l2"),
            ("ctrl", "l3"),
            ("ctrl", "l4"),
        ],
    );
    let cp_ctrl = core_periphery(&ctrl_star);
    assert_eq!(
        (
            cp_ctrl.core,
            cp_ctrl.shared,
            cp_ctrl.control,
            cp_ctrl.periphery,
            cp_ctrl.isolated,
            cp_ctrl.total
        ),
        (0, 0, 1, 4, 0, 5)
    );
    assert_cp_invariants(&cp_ctrl);
}

#[test]
fn core_periphery_isolated_nodes_excluded_from_medians() {
    // SPEC: R3
    // Non-isolated chain a -> b -> c has in_reach [0, 1, 2] and out_reach [0, 1, 2],
    // so median_in = 1.0, median_out = 1.0 (b stays periphery). If the 4 isolated nodes
    // were wrongly included in the medians, median_in and median_out would drop to 0.0
    // and b would be misclassified as core.
    let g = graph(
        &["a", "b", "c", "iso1", "iso2", "iso3", "iso4"],
        &[("a", "b"), ("b", "c")],
    );
    let cp = core_periphery(&g);
    assert_eq!(
        (
            cp.core,
            cp.shared,
            cp.control,
            cp.periphery,
            cp.isolated,
            cp.total
        ),
        (0, 1, 1, 1, 4, 7)
    );
    assert_cp_invariants(&cp);
}

#[test]
fn core_periphery_mixed_graph_covers_all_five_categories() {
    // SPEC: R3
    // Non-isolated m = 7 (odd):
    //   c1 <-> c2 -> sh (cyclic SCC -> core = 2)
    //   ctrl -> c1, p1, p2 (in=0, out=5 > 1.0 -> control = 1)
    //   sh reached by 6 nodes (in=6 > 1.0, out=0 -> shared = 1)
    //   p1, p2 (in=1, out=1), p3 (in=0, out=1) -> periphery = 3
    //   iso -> isolated = 1
    let g = graph(
        &["c1", "c2", "ctrl", "sh", "p1", "p2", "p3", "iso"],
        &[
            ("c1", "c2"),
            ("c2", "c1"),
            ("c2", "sh"),
            ("p1", "sh"),
            ("p2", "sh"),
            ("p3", "sh"),
            ("ctrl", "c1"),
            ("ctrl", "p1"),
            ("ctrl", "p2"),
        ],
    );
    let cp = core_periphery(&g);
    assert_eq!(
        (
            cp.core,
            cp.shared,
            cp.control,
            cp.periphery,
            cp.isolated,
            cp.total
        ),
        (2, 1, 1, 3, 1, 8)
    );
    assert_cp_invariants(&cp);
    assert_eq!(core_periphery_with_sccs(&g, &find_sccs(&g)), cp);
}

#[test]
fn core_periphery_even_median_and_acyclic_core() {
    // SPEC: R3
    // Acyclic 6-node graph (even m = 6):
    //   in_reach  sorted = [0, 0, 1, 2, 3, 5] -> median_in  = 1.5
    //   out_reach sorted = [0, 1, 1, 2, 3, 4] -> median_out = 1.5
    //   mid (in=2, out=2) -> acyclic core (1); bot1/bot2 -> shared (2);
    //   top1/top2 -> control (2); side (in=1, out=1) -> periphery (1).
    let dag = graph(
        &["top1", "top2", "mid", "side", "bot1", "bot2"],
        &[
            ("top1", "mid"),
            ("top2", "mid"),
            ("top1", "side"),
            ("mid", "bot1"),
            ("mid", "bot2"),
            ("bot1", "bot2"),
            ("side", "bot2"),
        ],
    );
    let cp_dag = core_periphery(&dag);
    assert_eq!(
        (
            cp_dag.core,
            cp_dag.shared,
            cp_dag.control,
            cp_dag.periphery,
            cp_dag.isolated,
            cp_dag.total
        ),
        (1, 2, 2, 1, 0, 6)
    );
    assert_cp_invariants(&cp_dag);

    // Even m = 2: a -> b has in/out = [0, 1] -> median = 0.5 -> a=control, b=shared.
    let pair = graph(&["a", "b"], &[("a", "b")]);
    let cp_pair = core_periphery(&pair);
    assert_eq!(
        (
            cp_pair.core,
            cp_pair.shared,
            cp_pair.control,
            cp_pair.periphery,
            cp_pair.isolated,
            cp_pair.total
        ),
        (0, 1, 1, 0, 0, 2)
    );
    assert_cp_invariants(&cp_pair);
}

#[test]
fn structural_smells_ignore_duplicates_self_loops_and_unknown_endpoints() {
    // SPEC: R3
    let raw_edge = |from: u32, to: u32| Edge {
        from: NodeId(from),
        to: NodeId(to),
        refs: Vec::new(),
        count: None,
    };
    let mut cp_graph = graph(&["a", "b", "c"], &[("a", "b"), ("a", "b"), ("a", "b")]);
    cp_graph.edges.extend([
        raw_edge(0, 0),
        raw_edge(1, 1),
        raw_edge(2, 2),
        raw_edge(2, 99),
        raw_edge(99, 2),
        raw_edge(88, 99),
    ]);
    let cp = core_periphery(&cp_graph);
    assert_eq!(
        (
            cp.core,
            cp.shared,
            cp.control,
            cp.periphery,
            cp.isolated,
            cp.total
        ),
        (0, 1, 1, 0, 1, 3)
    );
    assert_cp_invariants(&cp);

    // Hub with 3 distinct inputs + 3 distinct outputs, plus duplicate edges, self-loops,
    // and edges to unknown NodeIds must still report exact fan_in=3, fan_out=3.
    let mut hub_graph = graph(
        &["hub", "i1", "i2", "i3", "o1", "o2", "o3"],
        &[
            ("i1", "hub"),
            ("i1", "hub"),
            ("i2", "hub"),
            ("i3", "hub"),
            ("hub", "o1"),
            ("hub", "o1"),
            ("hub", "o2"),
            ("hub", "o3"),
        ],
    );
    hub_graph.edges.extend([
        raw_edge(0, 0),
        raw_edge(0, 99),
        raw_edge(99, 0),
        raw_edge(100, 0),
    ]);
    let hubs = hub_like_dependencies(&hub_graph);
    assert_eq!(hubs.len(), 1);
    assert_eq!(hubs[0].module, "hub");
    assert_eq!(
        (hubs[0].fan_in, hubs[0].fan_out, hubs[0].total_degree),
        (3, 3, 6)
    );
    assert!((hubs[0].balance_ratio - 1.0).abs() < 1e-12);
}

#[test]
fn hub_like_empty_below_threshold_and_exact_boundaries() {
    // SPEC: R3
    let f: fn(&Graph) -> Vec<HubLikeDependency> = hub_like_dependencies;
    assert!(f(&graph(&[], &[])).is_empty());

    // fan_in = 2, fan_out = 2 is below the >= 3 threshold.
    let below = graph(
        &["i1", "i2", "mid", "o1", "o2"],
        &[("i1", "mid"), ("i2", "mid"), ("mid", "o1"), ("mid", "o2")],
    );
    assert!(f(&below).is_empty());

    // Exact boundary balance_ratio = 3 / 12 = 0.25 must match.
    let mut names: Vec<String> = (0..12).map(|i| format!("i{i:02}")).collect();
    names.push("hub".to_string());
    names.extend((0..3).map(|i| format!("o{i:02}")));
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut edges: Vec<(&str, &str)> = (0..12).map(|i| (refs[i], "hub")).collect();
    edges.extend((13..16).map(|i| ("hub", refs[i])));
    let exact_ratio = graph(&refs, &edges);
    let hubs = f(&exact_ratio);
    assert_eq!(hubs.len(), 1);
    assert_eq!(hubs[0].module, "hub");
    assert_eq!(
        (hubs[0].fan_in, hubs[0].fan_out, hubs[0].total_degree),
        (12, 3, 15)
    );
    assert!((hubs[0].balance_ratio - 0.25).abs() < 1e-12);

    // Uniform K_6: every node has fan_in = 5 == median_fan_in (strict `>` excludes all).
    let k6_names = ["n0", "n1", "n2", "n3", "n4", "n5"];
    let mut k6_edges = Vec::new();
    for (i, &u) in k6_names.iter().enumerate() {
        for (j, &v) in k6_names.iter().enumerate() {
            if i != j {
                k6_edges.push((u, v));
            }
        }
    }
    assert!(f(&graph(&k6_names, &k6_edges)).is_empty());
}

#[test]
fn hub_like_even_median_includes_isolated_nodes() {
    // SPEC: R3
    // K_4 (a0..a3: fan_in=3, fan_out=3) + 4 isolated nodes -> N = 8 (even).
    // Sorted degrees = [0, 0, 0, 0, 3, 3, 3, 3] -> median_in = 1.5, median_out = 1.5.
    // All 4 clique nodes exceed 1.5 and return sorted ascending by module name.
    let nodes = ["a3", "a1", "a2", "a0", "iso0", "iso1", "iso2", "iso3"];
    let mut edges = Vec::new();
    for &u in &nodes[..4] {
        for &v in &nodes[..4] {
            if u != v {
                edges.push((u, v));
            }
        }
    }
    let hubs = hub_like_dependencies(&graph(&nodes, &edges));
    let names: Vec<&str> = hubs.iter().map(|h| h.module.as_str()).collect();
    assert_eq!(names, vec!["a0", "a1", "a2", "a3"]);
    for h in &hubs {
        assert_eq!((h.fan_in, h.fan_out, h.total_degree), (3, 3, 6));
        assert!((h.balance_ratio - 1.0).abs() < 1e-12);
    }
}

#[test]
fn hub_like_lookalikes_are_not_reported() {
    // SPEC: R3
    // 1. Pure sink: fan_in = 10, fan_out = 0.
    let mut sink_names: Vec<String> = (0..10).map(|i| format!("c{i:02}")).collect();
    sink_names.push("sink".to_string());
    let sink_refs: Vec<&str> = sink_names.iter().map(String::as_str).collect();
    let sink_edges: Vec<(&str, &str)> = (0..10).map(|i| (sink_refs[i], "sink")).collect();
    assert!(hub_like_dependencies(&graph(&sink_refs, &sink_edges)).is_empty());

    // 2. Pure source: fan_in = 0, fan_out = 10.
    let mut src_names: Vec<String> = vec!["source".to_string()];
    src_names.extend((0..10).map(|i| format!("t{i:02}")));
    let src_refs: Vec<&str> = src_names.iter().map(String::as_str).collect();
    let src_edges: Vec<(&str, &str)> = (1..11).map(|i| ("source", src_refs[i])).collect();
    assert!(hub_like_dependencies(&graph(&src_refs, &src_edges)).is_empty());

    // 3. Unbalanced fan_in = 20, fan_out = 3 (ratio = 0.15 < 0.25) and its mirror (3, 20).
    let mut unbal_names: Vec<String> = (0..20).map(|i| format!("c{i:02}")).collect();
    unbal_names.push("unbal".to_string());
    unbal_names.extend((0..3).map(|i| format!("t{i:02}")));
    let unbal_refs: Vec<&str> = unbal_names.iter().map(String::as_str).collect();
    let mut in_heavy: Vec<(&str, &str)> = (0..20).map(|i| (unbal_refs[i], "unbal")).collect();
    in_heavy.extend((21..24).map(|i| ("unbal", unbal_refs[i])));
    assert!(hub_like_dependencies(&graph(&unbal_refs, &in_heavy)).is_empty());

    let out_heavy: Vec<(&str, &str)> = in_heavy.iter().map(|&(u, v)| (v, u)).collect();
    assert!(hub_like_dependencies(&graph(&unbal_refs, &out_heavy)).is_empty());
}

#[test]
fn hub_like_sorts_by_total_degree_desc_then_module_asc() {
    // SPEC: R3
    let nodes = [
        "hub_z", "hub_b", "hub_a", "i0", "i1", "i2", "i3", "i4", "o0", "o1", "o2", "o3", "o4",
        "pad0", "pad1", "pad2", "pad3", "pad4", "pad5",
    ];
    let mut edges = Vec::new();
    for i in ["i0", "i1", "i2", "i3", "i4"] {
        edges.push((i, "hub_a"));
    }
    for o in ["o0", "o1", "o2", "o3", "o4"] {
        edges.push(("hub_a", o));
    }
    for i in ["i0", "i1", "i2", "i3"] {
        edges.push((i, "hub_z"));
    }
    for o in ["o0", "o1", "o2", "o3"] {
        edges.push(("hub_z", o));
    }
    for i in ["i0", "i1", "i2"] {
        edges.push((i, "hub_b"));
    }
    for o in ["o0", "o1", "o2", "o3", "o4"] {
        edges.push(("hub_b", o));
    }

    let hubs = hub_like_dependencies(&graph(&nodes, &edges));
    let summary: Vec<(&str, u32, u32, u32)> = hubs
        .iter()
        .map(|h| (h.module.as_str(), h.fan_in, h.fan_out, h.total_degree))
        .collect();
    assert_eq!(
        summary,
        vec![("hub_a", 5, 5, 10), ("hub_b", 3, 5, 8), ("hub_z", 4, 4, 8)]
    );
    assert!((hubs[1].balance_ratio - 0.6).abs() < 1e-12);
    assert!((hubs[2].balance_ratio - 1.0).abs() < 1e-12);
}

#[test]
fn hub_like_caps_results_at_max_hub_like_after_sorting() {
    // SPEC: R3
    assert_eq!(MAX_HUB_LIKE, 100);
    // Insert 120 hubs in reverse name order so truncation before sorting would fail.
    let mut names: Vec<String> = (0..120).rev().map(|i| format!("h{i:03}")).collect();
    names.extend((0..4).map(|i| format!("in{i}")));
    names.extend((0..4).map(|i| format!("out{i}")));
    names.extend((0..150).map(|i| format!("pad{i:03}")));
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();

    let mut edges: Vec<(&str, &str)> = Vec::new();
    for idx in 0..120 {
        let hub = refs[idx];
        let deg = if hub < "h020" { 4 } else { 3 };
        for k in 0..deg {
            edges.push((refs[120 + k], hub));
            edges.push((hub, refs[124 + k]));
        }
    }

    let hubs = hub_like_dependencies(&graph(&refs, &edges));
    assert_eq!(hubs.len(), MAX_HUB_LIKE);
    assert_eq!(hubs[0].module, "h000");
    assert_eq!(hubs[0].total_degree, 8);
    assert_eq!(hubs[19].module, "h019");
    assert_eq!(hubs[19].total_degree, 8);
    assert_eq!(hubs[20].module, "h020");
    assert_eq!(hubs[20].total_degree, 6);
    assert_eq!(hubs[99].module, "h099");
    assert_eq!(hubs[99].total_degree, 6);
}

#[test]
fn core_periphery_and_hub_like_scale_within_bounds() {
    // SPEC: R3
    let cp_small = build_scaling_graph(60, false);
    let cp_large = build_scaling_graph(240, false);
    let (mut res_s, mut res_l) = (CorePeriphery::default(), CorePeriphery::default());
    let (t_small, t_large) = fastest_pair(
        3,
        || {
            res_s = black_box(core_periphery(&cp_small));
        },
        || {
            res_l = black_box(core_periphery(&cp_large));
        },
    );
    assert_cp_invariants(&res_s);
    assert_cp_invariants(&res_l);
    assert_eq!((res_s.total, res_l.total), (60, 240));
    assert!(res_s.core >= 2 && res_l.core >= 2);
    assert!(
        t_small >= MIN_SMALL_SECS,
        "small cp run too short: {t_small}s"
    );
    let cp_ratio = t_large / t_small;
    assert!(
        cp_ratio < 32.0,
        "core_periphery 4x nodes took {cp_ratio:.1}x CPU ({t_small}s -> {t_large}s)"
    );

    let hub_small = build_scaling_graph(200, true);
    let hub_large = build_scaling_graph(800, true);
    let (mut hubs_s, mut hubs_l) = (Vec::new(), Vec::new());
    let (h_small, h_large) = fastest_pair(
        3,
        || {
            hubs_s = black_box(hub_like_dependencies(&hub_small));
        },
        || {
            hubs_l = black_box(hub_like_dependencies(&hub_large));
        },
    );
    assert_eq!((hubs_s.len(), hubs_l.len()), (1, 1));
    assert_eq!(
        (hubs_s[0].module.as_str(), hubs_l[0].module.as_str()),
        ("n0000", "n0000")
    );
    assert!(
        h_small >= MIN_SMALL_SECS,
        "small hub run too short: {h_small}s"
    );
    let hub_ratio = h_large / h_small;
    assert!(
        hub_ratio < 14.0,
        "hub_like_dependencies 4x nodes took {hub_ratio:.1}x CPU ({h_small}s -> {h_large}s)"
    );
}
