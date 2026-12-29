//! Propagation Cost (R04): how far a cyclic SCC propagates change.
//!
//! Per SCC of the condensation DAG: the SCC members plus every node
//! reachable from them, divided by the total node count. Reachability is
//! computed over the original edges — a BFS from all SCC members at once
//! yields exactly the SCC plus its transitive successors, because nodes
//! inside the SCC reach each other by definition.

use std::collections::{HashMap, VecDeque};

use svelo_core::{Graph, NodeId, PropagationCost, SystemPropagationCost};

use crate::scc::{Scc, find_sccs};

/// Propagation cost per cyclic SCC of `graph` (empty when acyclic).
///
/// Deterministic: entries follow the stable `scc-N` order of
/// [`find_sccs`]. Edges to unknown node ids are skipped, mirroring the
/// SCC detection.
pub fn propagation_cost(graph: &Graph) -> Vec<PropagationCost> {
    propagation_cost_with_sccs(graph, &find_sccs(graph))
}

/// Propagation cost per cyclic SCC, reusing precomputed `sccs`.
pub fn propagation_cost_with_sccs(graph: &Graph, sccs: &[Scc]) -> Vec<PropagationCost> {
    if sccs.is_empty() {
        return Vec::new();
    }
    let n = graph.nodes.len();
    let idx_of: HashMap<NodeId, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id, i))
        .collect();
    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); n];
    for edge in &graph.edges {
        if let (Some(&from), Some(&to)) = (idx_of.get(&edge.from), idx_of.get(&edge.to)) {
            successors[from].push(to);
        }
    }
    let mut seen = vec![0u32; n];
    let mut queue = VecDeque::new();
    sccs.iter()
        .enumerate()
        .map(|(idx, scc)| {
            let affected = count_affected(
                &scc.node_ids,
                &idx_of,
                &successors,
                &mut seen,
                idx as u32 + 1,
                &mut queue,
            );
            PropagationCost {
                scc_id: scc.id.clone(),
                size: scc.node_ids.len(),
                affected,
                total: n,
                pc: if n == 0 {
                    0.0
                } else {
                    affected as f64 / n as f64
                },
            }
        })
        .collect()
}

/// Global MacCormack System Propagation Cost over all nodes of `graph` (R1).
///
/// Computes `ccd` via [`crate::lakos::lakos_metrics_with_sccs`] and divides by
/// `nodes * nodes` (`0.0` for an empty graph). Unlike [`propagation_cost`],
/// this measures global reachability even for acyclic graphs.
pub fn system_propagation_cost(graph: &Graph) -> SystemPropagationCost {
    system_propagation_cost_with_sccs(graph, &find_sccs(graph))
}

/// Global MacCormack System Propagation Cost, reusing precomputed `sccs`.
pub fn system_propagation_cost_with_sccs(graph: &Graph, sccs: &[Scc]) -> SystemPropagationCost {
    let nodes = graph.nodes.len();
    let (ccd, _, _) = crate::lakos::lakos_metrics_with_sccs(graph, sccs);
    let pc = if nodes == 0 {
        0.0
    } else {
        let nf = nodes as f64;
        ccd as f64 / (nf * nf)
    };
    SystemPropagationCost { ccd, nodes, pc }
}

fn count_affected(
    members: &[NodeId],
    idx_of: &HashMap<NodeId, usize>,
    successors: &[Vec<usize>],
    seen: &mut [u32],
    stamp: u32,
    queue: &mut VecDeque<usize>,
) -> usize {
    queue.clear();
    let mut affected = 0usize;
    for &id in members {
        if let Some(&idx) = idx_of.get(&id)
            && seen[idx] != stamp
        {
            seen[idx] = stamp;
            affected += 1;
            queue.push_back(idx);
        }
    }
    while let Some(u) = queue.pop_front() {
        for &v in &successors[u] {
            if seen[v] != stamp {
                seen[v] = stamp;
                affected += 1;
                queue.push_back(v);
            }
        }
    }
    affected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_helpers::graph;

    #[test]
    fn three_node_scc_in_ten_node_dag_propagates_over_reachable() {
        // a ↔ b ↔ c form the SCC; c → d → e and a → f pull in five
        // more; g/h/i/j stay disconnected.
        let g = graph(
            &["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"],
            &[
                ("a", "b"),
                ("b", "c"),
                ("c", "a"),
                ("c", "d"),
                ("d", "e"),
                ("a", "f"),
                ("g", "h"),
            ],
        );
        let costs = propagation_cost(&g);
        assert_eq!(costs.len(), 1);
        let pc = &costs[0];
        assert_eq!(pc.scc_id, "scc-1");
        assert_eq!(pc.size, 3);
        // SCC (a,b,c) + d,e,f = 6 of 10 nodes.
        assert_eq!(pc.affected, 6);
        assert_eq!(pc.total, 10);
        assert!((pc.pc - 0.6).abs() < f64::EPSILON, "pc {}", pc.pc);
    }

    #[test]
    fn empty_graph_yields_no_costs() {
        assert!(propagation_cost(&graph(&[], &[])).is_empty());
    }

    #[test]
    fn acyclic_graph_yields_no_costs() {
        let g = graph(&["a", "b", "c"], &[("a", "b"), ("b", "c")]);
        assert!(propagation_cost(&g).is_empty());
    }

    #[test]
    fn two_sccs_each_measure_their_own_reach() {
        // SCC1 = {a,b} → x; SCC2 = {c,d} → nothing further.
        let g = graph(
            &["a", "b", "c", "d", "x"],
            &[("a", "b"), ("b", "a"), ("b", "x"), ("c", "d"), ("d", "c")],
        );
        let costs = propagation_cost(&g);
        assert_eq!(costs.len(), 2);
        // scc-1 is the {a,b} component (smallest member "a").
        assert_eq!(costs[0].scc_id, "scc-1");
        assert_eq!((costs[0].affected, costs[0].total), (3, 5));
        assert_eq!(costs[1].scc_id, "scc-2");
        assert_eq!((costs[1].affected, costs[1].total), (2, 5));
    }

    #[test]
    fn signature_is_stable() {
        let f: fn(&Graph) -> Vec<PropagationCost> = propagation_cost;
        let _ = f;
    }

    #[test]
    fn system_pc_empty_and_isolated_nodes() {
        // SPEC: R1
        let empty = system_propagation_cost(&graph(&[], &[]));
        assert_eq!(empty.ccd, 0);
        assert_eq!(empty.nodes, 0);
        assert_eq!(empty.pc, 0.0);

        let single = system_propagation_cost(&graph(&["a"], &[]));
        assert_eq!(single.ccd, 1);
        assert_eq!(single.nodes, 1);
        assert!((single.pc - 1.0).abs() < 1e-12, "pc {}", single.pc);

        let isolated = graph(&["a", "b", "c", "d", "e"], &[]);
        let spc = system_propagation_cost(&isolated);
        assert_eq!(spc.ccd, 5);
        assert_eq!(spc.nodes, 5);
        assert!((spc.pc - 1.0 / 5.0).abs() < 1e-12, "pc {}", spc.pc);
        assert!(propagation_cost(&isolated).is_empty());
    }

    #[test]
    fn system_pc_chain_of_four() {
        // SPEC: R1
        // a -> b -> c -> d: CCD = 4 + 3 + 2 + 1 = 10, N = 4 => PC = 10 / 16 = 0.625.
        let g = graph(&["a", "b", "c", "d"], &[("a", "b"), ("b", "c"), ("c", "d")]);
        let spc = system_propagation_cost(&g);
        assert_eq!(spc.ccd, 10);
        assert_eq!(spc.nodes, 4);
        assert!((spc.pc - 0.625).abs() < 1e-12, "pc {}", spc.pc);
        assert!(propagation_cost(&g).is_empty());
    }

    #[test]
    fn system_pc_full_cycle_of_four() {
        // SPEC: R1
        // a -> b -> c -> d -> a: every node reaches all 4 => CCD = 16, PC = 1.0.
        let g = graph(
            &["a", "b", "c", "d"],
            &[("a", "b"), ("b", "c"), ("c", "d"), ("d", "a")],
        );
        let spc = system_propagation_cost(&g);
        assert_eq!(spc.ccd, 16);
        assert_eq!(spc.nodes, 4);
        assert!((spc.pc - 1.0).abs() < 1e-12, "pc {}", spc.pc);

        let sccs = find_sccs(&g);
        assert_eq!(system_propagation_cost_with_sccs(&g, &sccs), spc);
        let cyclic = propagation_cost(&g);
        assert_eq!(cyclic.len(), 1);
        assert_eq!((cyclic[0].affected, cyclic[0].total), (4, 4));
    }

    #[test]
    fn system_pc_twenty_five_nodes_ccd_129() {
        // SPEC: R1
        // 25-node acyclic DAG with CCD = 129:
        // chain n04->n03->n02->n01->n00 (15), 18 leaves n05..=n22 -> n04 (108),
        // n23 -> n03 (5), isolated n24 (1) => CCD = 129, PC = 129 / 625 = 0.2064.
        let names: Vec<String> = (0..25).map(|i| format!("n{i:02}")).collect();
        let node_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut edges: Vec<(&str, &str)> = vec![
            ("n01", "n00"),
            ("n02", "n01"),
            ("n03", "n02"),
            ("n04", "n03"),
            ("n23", "n03"),
        ];
        for name in &node_refs[5..23] {
            edges.push((*name, "n04"));
        }
        let g = graph(&node_refs, &edges);
        let spc = system_propagation_cost(&g);
        assert_eq!(spc.ccd, 129);
        assert_eq!(spc.nodes, 25);
        assert!((spc.pc - 129.0 / 625.0).abs() < 1e-12, "pc {}", spc.pc);
        assert!((spc.pc - 0.2064).abs() < 1e-12, "pc {}", spc.pc);
        assert!(propagation_cost(&g).is_empty());
    }

    #[test]
    fn system_pc_signatures_and_with_sccs_parity() {
        // SPEC: R1
        let f1: fn(&Graph) -> svelo_core::SystemPropagationCost = system_propagation_cost;
        let f2: fn(&Graph, &[Scc]) -> svelo_core::SystemPropagationCost =
            system_propagation_cost_with_sccs;
        let g = graph(&["a", "b", "c"], &[("a", "b"), ("b", "a"), ("b", "c")]);
        let sccs = find_sccs(&g);
        let direct = f1(&g);
        let cached = f2(&g, &sccs);
        assert_eq!(direct, cached);
        // {a,b} reach {a,b,c} (3 each), c reaches {c} (1) => CCD = 7, N = 3.
        assert_eq!(direct.ccd, 7);
        assert_eq!(direct.nodes, 3);
        assert!((direct.pc - 7.0 / 9.0).abs() < 1e-12, "pc {}", direct.pc);
    }
}
