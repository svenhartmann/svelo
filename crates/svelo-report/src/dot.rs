//! Graphviz DOT rendering of [`Graph`] (T20).
//!
//! The sibling of [`crate::to_mermaid`]: a `digraph` without a focus
//! shows every node and every dependency edge (the containment tree is
//! not a dependency and is not drawn); with a focus only the nodes an
//! undirected BFS from the focus node reaches within `depth` hops are
//! shown, together with the edges between them — see
//! [`crate::render::focus_subset`] for the exact selection, including the
//! empty-diagram behaviour for an unknown focus name.
//!
//! Node names are sanitized into valid DOT ids (`a/b/c.ts` → `a_b_c_ts`,
//! collisions disambiguated with `_2`, …) while the real name stays the
//! quoted `label` attribute. Edges listed in `cyclic_edges` — the pairs
//! inside any SCC, keyed by internal [`NodeId`]s — are drawn red and bold.

use std::collections::HashSet;
use std::fmt::Write as _;

use svelo_core::{Graph, NodeId};

use crate::render::{unique_ids, visible_nodes};

/// DOT attribute suffix that makes an edge inside an SCC stand out.
const CYCLE_ATTRS: &str = " [color=red, penwidth=2.0]";

/// Render `g` as a Graphviz `digraph` document.
///
/// `focus`/`depth` select the subgraph as described in the module docs
/// (`focus` matches a node by *name*); `cyclic_edges` holds the
/// `(from, to)` [`NodeId`] pairs of the edges inside SCCs and styles them
/// red and bold. The output ends with a trailing newline and is
/// deterministic for equal inputs.
#[tracing::instrument(skip_all)]
pub fn to_dot(
    g: &Graph,
    focus: Option<&str>,
    depth: u32,
    cyclic_edges: &HashSet<(NodeId, NodeId)>,
) -> String {
    let visible = visible_nodes(g, focus, depth);
    let ids = unique_ids(visible.iter().copied());

    let mut out = String::with_capacity(visible.len() * 32 + g.edges.len() * 24 + 16);
    out.push_str("digraph {\n");
    for node in &visible {
        let _ = writeln!(
            out,
            "  {} [label=\"{}\"];",
            ids[&node.id],
            escape_label(&node.name)
        );
    }
    for edge in &g.edges {
        let (Some(from_id), Some(to_id)) = (ids.get(&edge.from), ids.get(&edge.to)) else {
            continue;
        };
        let style = if cyclic_edges.contains(&(edge.from, edge.to)) {
            CYCLE_ATTRS
        } else {
            ""
        };
        let _ = writeln!(out, "  {from_id} -> {to_id}{style};");
    }
    out.push_str("}\n");
    out
}

/// Escape a node name for the quoted DOT label: backslashes and double
/// quotes are escaped with a backslash.
fn escape_label(name: &str) -> String {
    name.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::{CYCLE_ATTRS, to_dot};
    use crate::test_graphs::{
        cycle_graph as sample_graph, cycle_graph_edges as cyclic_edges, file,
    };
    use svelo_core::Graph;

    #[test]
    fn to_dot_full_graph_matches_golden() {
        assert_eq!(
            to_dot(&sample_graph(), None, 0, &cyclic_edges()),
            "digraph {\n  \
             a_ts [label=\"a.ts\"];\n  \
             b_ts [label=\"b.ts\"];\n  \
             c_ts [label=\"c.ts\"];\n  \
             d_ts [label=\"d.ts\"];\n  \
             e_ts [label=\"e.ts\"];\n  \
             a_ts -> b_ts [color=red, penwidth=2.0];\n  \
             b_ts -> c_ts [color=red, penwidth=2.0];\n  \
             c_ts -> a_ts [color=red, penwidth=2.0];\n  \
             c_ts -> d_ts;\n  \
             d_ts -> e_ts;\n}\n"
        );
    }

    #[test]
    fn to_dot_marks_only_the_scc_edges_red_and_bold() {
        let output = to_dot(&sample_graph(), None, 0, &cyclic_edges());
        // The three SCC edges carry the style, the two tail edges do not.
        assert_eq!(output.matches(CYCLE_ATTRS.trim_start()).count(), 3);
        assert!(!output.contains("c_ts -> d_ts ["));
        assert!(!output.contains("d_ts -> e_ts ["));
        // An empty SCC set styles nothing: the edges stay bare.
        let plain = to_dot(&sample_graph(), None, 0, &Default::default());
        assert_eq!(plain.matches(CYCLE_ATTRS.trim_start()).count(), 0);
        assert!(plain.contains("a_ts -> b_ts;\n"));
    }

    #[test]
    fn to_dot_focus_renders_bfs_subgraph_in_both_directions() {
        // From b.ts, one hop reaches a.ts and c.ts along either direction.
        assert_eq!(
            to_dot(&sample_graph(), Some("b.ts"), 1, &cyclic_edges()),
            "digraph {\n  \
             a_ts [label=\"a.ts\"];\n  \
             b_ts [label=\"b.ts\"];\n  \
             c_ts [label=\"c.ts\"];\n  \
             a_ts -> b_ts [color=red, penwidth=2.0];\n  \
             b_ts -> c_ts [color=red, penwidth=2.0];\n  \
             c_ts -> a_ts [color=red, penwidth=2.0];\n}\n"
        );
    }

    #[test]
    fn to_dot_focus_depth_limits_hops_and_zero_yields_the_focus_alone() {
        let depth2 = to_dot(&sample_graph(), Some("a.ts"), 2, &cyclic_edges());
        assert!(depth2.contains("d_ts [label=\"d.ts\"];"));
        assert!(!depth2.contains("e_ts"));
        assert_eq!(
            to_dot(&sample_graph(), Some("a.ts"), 0, &cyclic_edges()),
            "digraph {\n  a_ts [label=\"a.ts\"];\n}\n"
        );
    }

    #[test]
    fn to_dot_unknown_focus_renders_empty_digraph() {
        assert_eq!(
            to_dot(&sample_graph(), Some("nope.ts"), 3, &cyclic_edges()),
            "digraph {\n}\n"
        );
    }

    #[test]
    fn to_dot_sanitizes_names_into_unique_ids_and_keeps_labels() {
        let graph = Graph {
            semantic: None,
            review_kpis: None,
            schema_version: 1,
            root: "/abs".to_string(),
            nodes: vec![
                file(0, "a/b"),
                file(1, "a_b"),
                file(2, "1.ts"),
                file(3, "we\"ird\\path.ts"),
            ],
            edges: Vec::new(),
        };
        assert_eq!(
            to_dot(&graph, None, 0, &Default::default()),
            "digraph {\n  \
             a_b [label=\"a/b\"];\n  \
             a_b_2 [label=\"a_b\"];\n  \
             n1_ts [label=\"1.ts\"];\n  \
             we_ird_path_ts [label=\"we\\\"ird\\\\path.ts\"];\n}\n"
        );
    }

    #[test]
    fn to_dot_is_deterministic_and_newline_terminated() {
        let a = to_dot(&sample_graph(), None, 0, &cyclic_edges());
        assert_eq!(a, to_dot(&sample_graph(), None, 0, &cyclic_edges()));
        assert!(a.ends_with('\n'));
    }
}
