//! Shared graph fixtures for the renderer tests (dsm, gexf, graphml, dot,
//! mermaid).

use std::collections::HashSet;
use svelo_core::{Edge, Graph, Node, NodeId, NodeKind, Ref};

pub(crate) fn file(id: u32, name: &str) -> Node {
    Node {
        id: NodeId(id),
        name: name.to_string(),
        kind: NodeKind::File,
        parent: None,
        lang: Some("ts".to_string()),
    }
}

/// Edge with `n` distinct import sites — its weight / `ref_count`.
pub(crate) fn edge_with(from: u32, to: u32, n: usize) -> Edge {
    Edge {
        from: NodeId(from),
        to: NodeId(to),
        refs: (0..n)
            .map(|k| Ref {
                file: format!("{from}.ts"),
                line: k as u32 + 1,
                raw: "import …".to_string(),
            })
            .collect(),
        // Builder-shaped: the total equals the (complete) sample.
        count: Some(n as u64),
    }
}

pub(crate) fn edge(from: u32, to: u32) -> Edge {
    edge_with(from, to, 1)
}

/// The shared 5-node fixture of dsm/gexf/graphml: one 2-cycle `a ↔ b`
/// plus one-way tails `a → c`, `c → d`, `b → e`, `d → e`; `a → b` carries
/// 2 refs, `c → d` 3. Ids: a=0 … e=4.
pub(crate) fn sample_graph() -> Graph {
    Graph {
        review_kpis: None,
        semantic: None,
        schema_version: 1,
        root: "/abs/projekt".to_string(),
        nodes: vec![
            file(0, "a"),
            file(1, "b"),
            file(2, "c"),
            file(3, "d"),
            file(4, "e"),
        ],
        edges: vec![
            edge_with(0, 1, 2),
            edge(1, 0),
            edge(0, 2),
            edge_with(2, 3, 3),
            edge(1, 4),
            edge(3, 4),
        ],
    }
}

/// The SCC pairs of [`sample_graph`].
pub(crate) fn cyclic_edges() -> HashSet<(NodeId, NodeId)> {
    [(NodeId(0), NodeId(1)), (NodeId(1), NodeId(0))]
        .into_iter()
        .collect()
}

/// The golden shape of T20 (dot/mermaid): five file nodes with exactly
/// one cycle `a.ts → b.ts → c.ts → a.ts` plus the tail `c.ts → d.ts →
/// e.ts`. Edges are in canonical `(from, to)` order.
pub(crate) fn cycle_graph() -> Graph {
    Graph {
        review_kpis: None,
        semantic: None,
        schema_version: 1,
        root: "/abs/projekt".to_string(),
        nodes: vec![
            file(0, "a.ts"),
            file(1, "b.ts"),
            file(2, "c.ts"),
            file(3, "d.ts"),
            file(4, "e.ts"),
        ],
        edges: vec![edge(0, 1), edge(1, 2), edge(2, 0), edge(2, 3), edge(3, 4)],
    }
}

/// The SCC pairs of [`cycle_graph`].
pub(crate) fn cycle_graph_edges() -> HashSet<(NodeId, NodeId)> {
    [
        (NodeId(0), NodeId(1)),
        (NodeId(1), NodeId(2)),
        (NodeId(2), NodeId(0)),
    ]
    .into_iter()
    .collect()
}
