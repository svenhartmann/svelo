//! Tangledness quote and hub concentration (R07, ADR 0036).
//!
//! * Tangledness: share of nodes inside a cyclic SCC (> 1 member).
//! * Fan-in Gini (`hub_gini`): Gini coefficient of the module-edge fan-in
//!   distribution (Vasa et al., ICSM 2009) plus the edge share of the five
//!   biggest hubs. Layered codebases typically sit around 0.45–0.75; values
//!   above 0.75 or a rising trend signal hub concentration.
//!
//! Fan-in counts distinct directed edges (`(from, to)` with `from != to`,
//! matching `compute_metrics` and `sdp_violations`), not raw import
//! reference counts — import verbosity does not skew structural hub
//! concentration (ADR 0036).

use std::collections::{HashMap, HashSet};

use svelo_core::{Graph, HubGini, NodeId, Tangledness};

use crate::scc::{Scc, find_sccs};

/// Number of hubs whose incoming edge share is reported in `top_share`.
const TOP_HUBS: usize = 5;

/// Share of nodes that live inside a cyclic SCC.
pub fn tangledness(graph: &Graph) -> Tangledness {
    tangledness_with_sccs(graph, &find_sccs(graph))
}

/// Share of nodes that live inside a cyclic SCC, reusing precomputed `sccs`.
pub fn tangledness_with_sccs(graph: &Graph, sccs: &[Scc]) -> Tangledness {
    let tangled_nodes: usize = sccs.iter().map(|scc| scc.node_ids.len()).sum();
    let total = graph.nodes.len();
    Tangledness {
        tangled_nodes,
        total,
        quote: if total == 0 {
            0.0
        } else {
            tangled_nodes as f64 / total as f64
        },
    }
}

/// Fan-in inequality (Gini) and the share of all incoming module edges
/// ending in the five biggest hubs.
pub fn hub_gini(graph: &Graph) -> HubGini {
    let fan_in = incoming_degree(graph);
    let mut sorted: Vec<f64> = graph
        .nodes
        .iter()
        .map(|node| fan_in.get(&node.id).copied().unwrap_or(0.0))
        .collect();
    let total: f64 = sorted.iter().sum();
    if sorted.is_empty() || total == 0.0 {
        return HubGini {
            gini: 0.0,
            top_share: 0.0,
        };
    }
    // Gini over ascending values: Σ (2i − n − 1) · v_i / (n · Σv), i = 1..=n.
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    let gini = sorted
        .iter()
        .enumerate()
        .map(|(index, value)| (2.0 * (index + 1) as f64 - n as f64 - 1.0) * value)
        .sum::<f64>()
        / (n as f64 * total);
    let top_share = sorted.iter().rev().take(TOP_HUBS).sum::<f64>() / total;
    HubGini { gini, top_share }
}

/// Distinct incoming module-edge degree per node; self-loops and edges
/// to unknown target ids are skipped (ADR 0036).
fn incoming_degree(graph: &Graph) -> HashMap<NodeId, f64> {
    let mut seen: HashSet<(NodeId, NodeId)> = HashSet::with_capacity(graph.edges.len());
    let mut fan_in: HashMap<NodeId, f64> = HashMap::with_capacity(graph.nodes.len());
    for edge in &graph.edges {
        if edge.from != edge.to
            && graph.node_name(edge.to).is_some()
            && seen.insert((edge.from, edge.to))
        {
            *fan_in.entry(edge.to).or_insert(0.0) += 1.0;
        }
    }
    fan_in
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_helpers::graph;

    #[test]
    fn tangledness_is_zero_for_a_dag_and_positive_for_cycles() {
        let dag = graph(&["a", "b", "c", "d"], &[("a", "b"), ("b", "c"), ("a", "c")]);
        let t = tangledness(&dag);
        assert_eq!((t.tangled_nodes, t.total, t.quote), (0, 4, 0.0));

        // a ↔ b cycle, c/d outside.
        let cyclic = graph(&["a", "b", "c", "d"], &[("a", "b"), ("b", "a")]);
        let t = tangledness(&cyclic);
        assert_eq!((t.tangled_nodes, t.total), (2, 4));
        assert!((t.quote - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn gini_is_zero_for_equal_fan_in() {
        // Every node receives exactly one edge: a→b, b→c, c→a over 3
        // nodes plus a disconnected self-balanced pair would break
        // equality, so keep the ring alone.
        let ring = graph(&["a", "b", "c"], &[("a", "b"), ("b", "c"), ("c", "a")]);
        let g = hub_gini(&ring);
        assert!(g.gini.abs() < 1e-9, "gini {}", g.gini);
        assert!((g.top_share - 1.0).abs() < 1e-9); // 3 hubs ≤ top-5
    }

    #[test]
    fn gini_is_high_and_top_share_captures_the_single_hub() {
        // Twelve sources → one hub, nothing else incoming.
        let mut nodes: Vec<String> = (0..12).map(|i| format!("s{i}")).collect();
        nodes.push("hub".to_string());
        let names: Vec<&str> = nodes.iter().map(String::as_str).collect();
        let edges: Vec<(&str, &str)> = names
            .iter()
            .take(12)
            .map(|source| (*source, "hub"))
            .collect();
        let g = graph(&names, &edges);
        let h = hub_gini(&g);
        // Single hub over n nodes: Gini = (n−1)/n.
        assert!((h.gini - 12.0 / 13.0).abs() < 1e-9, "gini {}", h.gini);
        assert!((h.top_share - 1.0).abs() < 1e-9);
    }

    #[test]
    fn empty_graph_is_neutral() {
        let g = graph(&[], &[]);
        let h = hub_gini(&g);
        assert_eq!((h.gini, h.top_share), (0.0, 0.0));
        let t = tangledness(&g);
        assert_eq!((t.tangled_nodes, t.total, t.quote), (0, 0, 0.0));
    }

    #[test]
    fn gini_counts_distinct_module_edges_not_raw_reference_counts() {
        // Two identical 4-node graphs where one edge carries 500 raw references
        // and another carries 1 reference must yield the same hub_gini (ADR 0036).
        let base = graph(&["a", "b", "c", "d"], &[("a", "b"), ("c", "d")]);
        let mut verbose = graph(&["a", "b", "c", "d"], &[("a", "b"), ("c", "d")]);
        verbose.edges[0].count = Some(500);
        verbose.edges[1].count = Some(1);
        let h_base = hub_gini(&base);
        let h_verbose = hub_gini(&verbose);
        assert!(
            (h_base.gini - h_verbose.gini).abs() < 1e-9,
            "reference verbosity must not skew hub_gini: base={} verbose={}",
            h_base.gini,
            h_verbose.gini
        );
        assert!(
            (h_base.top_share - h_verbose.top_share).abs() < 1e-9,
            "top_share must follow distinct module edges"
        );
    }

    #[test]
    fn gini_deduplicates_parallel_and_self_edges() {
        // Two equal sinks (`b` and `d`): a self-loop and duplicate edge into `b`
        // must not break symmetry or inflate `b`'s fan-in degree.
        let mut g = graph(&["a", "b", "c", "d"], &[("a", "b"), ("c", "d")]);
        let clean = hub_gini(&g);
        g.edges.push(svelo_core::Edge {
            from: svelo_core::NodeId(0),
            to: svelo_core::NodeId(1),
            refs: Vec::new(),
            count: Some(99),
        });
        g.edges.push(svelo_core::Edge {
            from: svelo_core::NodeId(1),
            to: svelo_core::NodeId(1),
            refs: Vec::new(),
            count: Some(50),
        });
        let noisy = hub_gini(&g);
        assert!((clean.gini - noisy.gini).abs() < 1e-9);
        assert!((clean.top_share - noisy.top_share).abs() < 1e-9);
    }

    #[test]
    fn signature_is_stable() {
        let f: fn(&Graph) -> Tangledness = tangledness;
        let g: fn(&Graph) -> HubGini = hub_gini;
        let _ = (f, g);
    }
}
