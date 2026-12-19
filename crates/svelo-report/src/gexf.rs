//! GEXF 1.3 rendering of [`Graph`] (T34).
//!
//! The document declares three node attributes (`name`, `lang`,
//! `in_cycle`) and one edge attribute (`ref_count`) in the `<attributes>`
//! sections and carries them as `<attvalue>` entries. `focus`/`depth`
//! select the subgraph exactly like [`crate::to_mermaid`] (see
//! [`crate::render::focus_subset`]); `in_cycle` marks every node that is
//! an endpoint of one of the `cyclic_edges` pairs (the nodes inside an
//! SCC). A node without a `lang` omits the `lang` attvalue.
//!
//! Node ids are `n<internal NodeId>` (unique by construction); GEXF
//! requires edge ids, so they are `e<counter>` numbered in edge
//! *emission* order (rendered edges only, graph edge order) — a plain
//! deterministic counter, no random ids. All interpolated values are
//! XML-escaped.

use std::collections::HashSet;
use std::fmt::Write as _;

use svelo_core::{Graph, NodeId};

use crate::render::{escape_xml, nodes_in_cycles, visible_nodes};

/// Render `g` as a GEXF 1.3 document.
///
/// `focus`/`depth` select the subgraph as described in the module docs
/// (`focus` matches a node by *name*); `cyclic_edges` holds the
/// `(from, to)` [`NodeId`] pairs of the edges inside SCCs, which mark the
/// `in_cycle` node attribute. The output ends with a trailing newline and
/// is deterministic for equal inputs.
#[tracing::instrument(skip_all)]
pub fn to_gexf(
    g: &Graph,
    focus: Option<&str>,
    depth: u32,
    cyclic_edges: &HashSet<(NodeId, NodeId)>,
) -> String {
    let visible = visible_nodes(g, focus, depth);
    let visible_ids: HashSet<NodeId> = visible.iter().map(|n| n.id).collect();
    let in_cycle = nodes_in_cycles(cyclic_edges);

    let mut out = String::with_capacity(visible.len() * 192 + g.edges.len() * 128 + 512);
    out.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gexf \
         xmlns=\"http://gexf.net/1.3\" version=\"1.3\">\n  <graph \
         mode=\"static\" defaultedgetype=\"directed\">\n",
    );
    out.push_str("    <attributes class=\"node\">\n");
    out.push_str("      <attribute id=\"name\" title=\"name\" type=\"string\"/>\n");
    out.push_str("      <attribute id=\"lang\" title=\"lang\" type=\"string\"/>\n");
    out.push_str("      <attribute id=\"in_cycle\" title=\"in_cycle\" type=\"boolean\"/>\n");
    out.push_str("    </attributes>\n");
    out.push_str("    <attributes class=\"edge\">\n");
    out.push_str("      <attribute id=\"ref_count\" title=\"ref_count\" type=\"integer\"/>\n");
    out.push_str("    </attributes>\n");
    out.push_str("    <nodes>\n");
    for node in &visible {
        let escaped_name = escape_xml(&node.name);
        let _ = writeln!(
            out,
            "      <node id=\"n{}\" label=\"{escaped_name}\">\n        <attvalues>\n          \
             <attvalue for=\"name\" value=\"{escaped_name}\"/>",
            node.id.0
        );
        if let Some(lang) = &node.lang {
            let _ = writeln!(
                out,
                "          <attvalue for=\"lang\" value=\"{}\"/>",
                escape_xml(lang)
            );
        }
        let _ = writeln!(
            out,
            "          <attvalue for=\"in_cycle\" value=\"{}\"/>\n        </attvalues>\n      </node>",
            in_cycle.contains(&node.id)
        );
    }
    out.push_str("    </nodes>\n    <edges>\n");
    // Edge ids are a deterministic counter over *rendered* edges (both
    // endpoints visible), in graph edge order — GEXF ids must be unique
    // and stable, so no random generation.
    let mut edge_id = 0usize;
    for edge in &g.edges {
        if !visible_ids.contains(&edge.from) || !visible_ids.contains(&edge.to) {
            continue;
        }
        let _ = writeln!(
            out,
            "      <edge id=\"e{edge_id}\" source=\"n{}\" target=\"n{}\">\n        \
             <attvalues>\n          <attvalue for=\"ref_count\" value=\"{}\"/>\n        \
             </attvalues>\n      </edge>",
            edge.from.0,
            edge.to.0,
            edge.weight()
        );
        edge_id += 1;
    }
    out.push_str("    </edges>\n  </graph>\n</gexf>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::to_gexf;
    use crate::test_graphs::{cyclic_edges, sample_graph};

    #[test]
    fn to_gexf_full_graph_matches_golden() {
        assert_eq!(
            to_gexf(&sample_graph(), None, 0, &cyclic_edges()),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <gexf xmlns=\"http://gexf.net/1.3\" version=\"1.3\">\n\
             \x20\x20<graph mode=\"static\" defaultedgetype=\"directed\">\n\
             \x20\x20\x20\x20<attributes class=\"node\">\n\
             \x20\x20\x20\x20\x20\x20<attribute id=\"name\" title=\"name\" type=\"string\"/>\n\
             \x20\x20\x20\x20\x20\x20<attribute id=\"lang\" title=\"lang\" type=\"string\"/>\n\
             \x20\x20\x20\x20\x20\x20<attribute id=\"in_cycle\" title=\"in_cycle\" type=\"boolean\"/>\n\
             \x20\x20\x20\x20</attributes>\n\
             \x20\x20\x20\x20<attributes class=\"edge\">\n\
             \x20\x20\x20\x20\x20\x20<attribute id=\"ref_count\" title=\"ref_count\" type=\"integer\"/>\n\
             \x20\x20\x20\x20</attributes>\n\
             \x20\x20\x20\x20<nodes>\n\
             \x20\x20\x20\x20\x20\x20<node id=\"n0\" label=\"a\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"name\" value=\"a\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"lang\" value=\"ts\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"in_cycle\" value=\"true\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</node>\n\
             \x20\x20\x20\x20\x20\x20<node id=\"n1\" label=\"b\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"name\" value=\"b\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"lang\" value=\"ts\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"in_cycle\" value=\"true\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</node>\n\
             \x20\x20\x20\x20\x20\x20<node id=\"n2\" label=\"c\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"name\" value=\"c\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"lang\" value=\"ts\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"in_cycle\" value=\"false\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</node>\n\
             \x20\x20\x20\x20\x20\x20<node id=\"n3\" label=\"d\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"name\" value=\"d\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"lang\" value=\"ts\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"in_cycle\" value=\"false\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</node>\n\
             \x20\x20\x20\x20\x20\x20<node id=\"n4\" label=\"e\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"name\" value=\"e\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"lang\" value=\"ts\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"in_cycle\" value=\"false\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</node>\n\
             \x20\x20\x20\x20</nodes>\n\
             \x20\x20\x20\x20<edges>\n\
             \x20\x20\x20\x20\x20\x20<edge id=\"e0\" source=\"n0\" target=\"n1\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"ref_count\" value=\"2\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</edge>\n\
             \x20\x20\x20\x20\x20\x20<edge id=\"e1\" source=\"n1\" target=\"n0\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"ref_count\" value=\"1\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</edge>\n\
             \x20\x20\x20\x20\x20\x20<edge id=\"e2\" source=\"n0\" target=\"n2\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"ref_count\" value=\"1\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</edge>\n\
             \x20\x20\x20\x20\x20\x20<edge id=\"e3\" source=\"n2\" target=\"n3\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"ref_count\" value=\"3\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</edge>\n\
             \x20\x20\x20\x20\x20\x20<edge id=\"e4\" source=\"n1\" target=\"n4\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"ref_count\" value=\"1\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</edge>\n\
             \x20\x20\x20\x20\x20\x20<edge id=\"e5\" source=\"n3\" target=\"n4\">\n\
             \x20\x20\x20\x20\x20\x20\x20\x20<attvalues>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20<attvalue for=\"ref_count\" value=\"1\"/>\n\
             \x20\x20\x20\x20\x20\x20\x20\x20</attvalues>\n\
             \x20\x20\x20\x20\x20\x20</edge>\n\
             \x20\x20\x20\x20</edges>\n\
             \x20\x20</graph>\n\
             </gexf>\n"
        );
    }

    #[test]
    fn to_gexf_focus_selects_bfs_subgraph() {
        let output = to_gexf(&sample_graph(), Some("a"), 1, &cyclic_edges());
        assert!(output.contains("<node id=\"n0\" label=\"a\">"));
        assert!(output.contains("<node id=\"n2\" label=\"c\">"));
        assert!(!output.contains("<node id=\"n3\""));
        // Only edges between kept nodes survive, renumbered from 0.
        assert!(output.contains("id=\"e0\" source=\"n0\" target=\"n1\""));
        assert!(output.contains("id=\"e2\" source=\"n0\" target=\"n2\""));
        assert!(!output.contains("e3"));
    }

    #[test]
    fn to_gexf_escapes_values_and_omits_missing_lang() {
        let mut graph = sample_graph();
        graph.nodes[0].name = "a&b<c>d\"e'f".to_string();
        graph.nodes[1].lang = None;
        let output = to_gexf(&graph, None, 0, &cyclic_edges());
        assert!(output.contains("label=\"a&amp;b&lt;c&gt;d&quot;e&apos;f\""));
        assert!(
            output.contains("<attvalue for=\"name\" value=\"a&amp;b&lt;c&gt;d&quot;e&apos;f\"/>")
        );
        assert!(
            !output.contains("label=\"b\">\n        <attvalues>\n          <attvalue for=\"lang\""),
            "missing lang must be omitted: {output}"
        );
        // The other nodes still carry their lang.
        assert!(output.contains(
            "<attvalue for=\"name\" value=\"c\"/>\n          <attvalue for=\"lang\" value=\"ts\"/>"
        ));
    }
}
