//! Additive simulation operations (`add_node`, `add_edge`) and cut
//! integration for newly created nodes.
//!
//! Kept in a sibling module of `simulate` with a one-way dependency
//! (`simulate` → `simulate_add`) so `simulate.rs` stays compact and no
//! file-level dependency cycle is introduced.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use svelo_core::{Cut, Edge, Graph, Node, NodeId, NodeKind, SveloError};

/// Explicit kind override for [`crate::SimOp::AddNode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimNodeKind {
    File,
    Module,
}

impl SimNodeKind {
    /// Canonical lowercase label matching the wire format.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Module => "module",
        }
    }

    /// Convert to the core graph's [`NodeKind`].
    pub fn to_node_kind(self) -> NodeKind {
        match self {
            Self::File => NodeKind::File,
            Self::Module => NodeKind::Module,
        }
    }
}

/// Reject empty paths, backslashes, NUL bytes, leading/trailing/double
/// slashes and `.` / `..` path traversal segments.
pub(crate) fn validate_node_path(path: &str) -> Result<(), SveloError> {
    if path.is_empty() || path.contains('\\') || path.contains('\0') {
        return Err(SveloError::Analysis(format!(
            "simulate: invalid node path \"{path}\""
        )));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SveloError::Analysis(format!(
                "simulate: invalid node path \"{path}\""
            )));
        }
    }
    Ok(())
}

/// Resolve the [`NodeKind`] for an added node: explicit override wins;
/// otherwise a last path segment with a non-empty stem (not all dots) and
/// non-empty extension is a [`NodeKind::File`], else a [`NodeKind::Module`].
pub(crate) fn resolve_node_kind(path: &str, explicit: Option<SimNodeKind>) -> NodeKind {
    if let Some(kind) = explicit {
        return kind.to_node_kind();
    }
    let last = path.rsplit('/').next().unwrap_or(path);
    match last.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty() && !ext.is_empty() && stem.chars().any(|c| c != '.') =>
        {
            NodeKind::File
        }
        _ => NodeKind::Module,
    }
}

fn parent_prefixes(path: &str) -> Vec<&str> {
    path.match_indices('/')
        .map(|(idx, _)| &path[..idx])
        .collect()
}

pub(crate) fn initial_next_node_id(g: &Graph) -> Option<u32> {
    g.nodes
        .iter()
        .map(|n| n.id.0)
        .max()
        .map_or(Some(0), |max_id| max_id.checked_add(1))
}

fn alloc_node_id(next_id: &mut Option<u32>) -> Result<NodeId, SveloError> {
    let id = next_id.ok_or_else(|| SveloError::Analysis("simulate: node id overflow".into()))?;
    *next_id = id.checked_add(1);
    Ok(NodeId(id))
}

/// Add a planned node to `work`, implicitly creating missing intermediate
/// [`NodeKind::Module`] parents along its path prefixes.
pub(crate) fn add_node(
    work: &mut Graph,
    node: &str,
    kind: Option<SimNodeKind>,
    next_id: &mut Option<u32>,
) -> Result<(), SveloError> {
    validate_node_path(node)?;
    if work.nodes.iter().any(|n| n.name == node) {
        return Err(SveloError::Analysis(format!(
            "simulate: node \"{node}\" already exists"
        )));
    }
    let prefixes = parent_prefixes(node);
    let mut deepest_existing: Option<(usize, NodeId)> = None;
    for (idx, prefix) in prefixes.iter().enumerate() {
        if let Some(existing) = work.nodes.iter().find(|n| n.name == *prefix) {
            if existing.kind != NodeKind::Module {
                return Err(SveloError::Analysis(format!(
                    "simulate: parent \"{prefix}\" is a file, not a module"
                )));
            }
            deepest_existing = Some((idx, existing.id));
        }
    }
    let (start_idx, mut parent_id) =
        deepest_existing.map_or((0, None), |(idx, id)| (idx + 1, Some(id)));
    for prefix in &prefixes[start_idx..] {
        let id = alloc_node_id(next_id)?;
        work.nodes.push(Node {
            id,
            name: (*prefix).to_string(),
            kind: NodeKind::Module,
            parent: parent_id,
            lang: None,
        });
        parent_id = Some(id);
    }
    let id = alloc_node_id(next_id)?;
    work.nodes.push(Node {
        id,
        name: node.to_string(),
        kind: resolve_node_kind(node, kind),
        parent: parent_id,
        lang: None,
    });
    Ok(())
}

/// Add a planned directed dependency `from → to` between existing nodes.
/// Duplicate edges `(from, to)` are idempotent.
pub(crate) fn add_edge(work: &mut Graph, from: &str, to: &str) -> Result<(), SveloError> {
    let from_id = work
        .nodes
        .iter()
        .find(|n| n.name == from)
        .map(|n| n.id)
        .ok_or_else(|| SveloError::Analysis(format!("simulate: no node named \"{from}\"")))?;
    let to_id = work
        .nodes
        .iter()
        .find(|n| n.name == to)
        .map(|n| n.id)
        .ok_or_else(|| SveloError::Analysis(format!("simulate: no node named \"{to}\"")))?;
    if from_id == to_id {
        return Err(SveloError::Analysis(format!(
            "simulate: cannot add self-edge on \"{from}\""
        )));
    }
    if work
        .edges
        .iter()
        .any(|e| e.from == from_id && e.to == to_id)
    {
        return Ok(());
    }
    work.edges.push(Edge {
        from: from_id,
        to: to_id,
        refs: Vec::new(),
        count: Some(1),
    });
    Ok(())
}

/// Deterministically integrate nodes added after `before` into `visible` so
/// the translated cut preserves the zoom level and covers every new node.
pub(crate) fn integrate_added_nodes(
    before: &Graph,
    after: &Graph,
    cut: &Cut,
    visible: &mut BTreeSet<NodeId>,
) {
    let before_ids: BTreeSet<NodeId> = before.nodes.iter().map(|n| n.id).collect();
    if after.nodes.iter().all(|n| before_ids.contains(&n.id)) {
        return;
    }
    let has_children: BTreeSet<NodeId> = after.nodes.iter().filter_map(|n| n.parent).collect();
    let mut leaves: Vec<&Node> = after
        .nodes
        .iter()
        .filter(|n| !has_children.contains(&n.id))
        .collect();
    leaves.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    let cut_depth = cut
        .nodes()
        .iter()
        .filter(|id| before.node_name(**id).is_some())
        .map(|id| before.ancestors_of(*id).len())
        .max()
        .unwrap_or(0);
    let mut ancestors_of_visible: BTreeSet<NodeId> = visible
        .iter()
        .flat_map(|id| after.ancestors_of(*id))
        .collect();
    for leaf in leaves {
        let mut chain = after.ancestors_of(leaf.id);
        chain.reverse();
        chain.push(leaf.id);
        if chain.iter().all(|id| before_ids.contains(id))
            || chain.iter().any(|id| visible.contains(id))
        {
            continue;
        }
        let chosen_idx = chain
            .iter()
            .enumerate()
            .filter(|(_, id)| !ancestors_of_visible.contains(id))
            .find(|(depth, _)| *depth >= cut_depth)
            .map(|(depth, _)| depth)
            .unwrap_or(chain.len() - 1);
        visible.insert(chain[chosen_idx]);
        ancestors_of_visible.extend(chain[..chosen_idx].iter().copied());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_graph() -> Graph {
        Graph {
            schema_version: 1,
            root: "/abs".to_string(),
            nodes: Vec::new(),
            edges: Vec::new(),
            semantic: None,
            review_kpis: None,
        }
    }

    #[test]
    fn sim_node_kind_serde_and_conversion() {
        assert_eq!(
            serde_json::to_string(&SimNodeKind::File).unwrap(),
            "\"file\""
        );
        assert_eq!(
            serde_json::to_string(&SimNodeKind::Module).unwrap(),
            "\"module\""
        );
        assert_eq!(
            serde_json::from_str::<SimNodeKind>("\"file\"").unwrap(),
            SimNodeKind::File
        );
        assert_eq!(
            serde_json::from_str::<SimNodeKind>("\"module\"").unwrap(),
            SimNodeKind::Module
        );
        assert_eq!(SimNodeKind::File.as_str(), "file");
        assert_eq!(SimNodeKind::Module.as_str(), "module");
        assert_eq!(SimNodeKind::File.to_node_kind(), NodeKind::File);
        assert_eq!(SimNodeKind::Module.to_node_kind(), NodeKind::Module);
    }

    #[test]
    fn validate_node_path_rejects_invalid_forms() {
        let invalid = [
            "",
            "/app",
            "app/",
            "app//file.rs",
            ".",
            "..",
            "app/./file.rs",
            "app/../file.rs",
            r"app\file.rs",
            "app/file\0.rs",
        ];
        for path in invalid {
            let err = validate_node_path(path).expect_err(path);
            assert!(matches!(err, SveloError::Analysis(_)), "{path}: {err}");
        }
        for valid in ["app", "foo.rs", "app/.hidden", "a/b/c.spec.ts"] {
            assert!(validate_node_path(valid).is_ok(), "{valid}");
        }
    }

    #[test]
    fn resolve_node_kind_infers_extension_and_respects_override() {
        assert_eq!(resolve_node_kind("foo.rs", None), NodeKind::File);
        assert_eq!(resolve_node_kind("app/a.spec.ts", None), NodeKind::File);
        assert_eq!(resolve_node_kind(".hidden", None), NodeKind::Module);
        assert_eq!(resolve_node_kind("app/.hidden", None), NodeKind::Module);
        assert_eq!(resolve_node_kind("app/payments", None), NodeKind::Module);
        assert_eq!(resolve_node_kind("foo.", None), NodeKind::Module);
        assert_eq!(resolve_node_kind("..dots", None), NodeKind::Module);
        assert_eq!(
            resolve_node_kind("app/.hidden", Some(SimNodeKind::File)),
            NodeKind::File
        );
        assert_eq!(
            resolve_node_kind("v1.2", Some(SimNodeKind::Module)),
            NodeKind::Module
        );
    }

    #[test]
    fn add_node_creates_implicit_parents_and_rejects_collisions_and_file_parents() {
        let mut g = empty_graph();
        let mut next_id = initial_next_node_id(&g);
        add_node(&mut g, "infra/db/repo.ts", None, &mut next_id).unwrap();
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(g.nodes[0].name, "infra");
        assert_eq!(g.nodes[0].kind, NodeKind::Module);
        assert_eq!(g.nodes[0].parent, None);
        assert_eq!(g.nodes[1].name, "infra/db");
        assert_eq!(g.nodes[1].kind, NodeKind::Module);
        assert_eq!(g.nodes[1].parent, Some(g.nodes[0].id));
        assert_eq!(g.nodes[2].name, "infra/db/repo.ts");
        assert_eq!(g.nodes[2].kind, NodeKind::File);
        assert_eq!(g.nodes[2].parent, Some(g.nodes[1].id));

        // Collision with existing node fails.
        let err = add_node(&mut g, "infra/db/repo.ts", None, &mut next_id).unwrap_err();
        assert!(matches!(err, SveloError::Analysis(_)), "{err}");
        let err =
            add_node(&mut g, "infra/db", Some(SimNodeKind::Module), &mut next_id).unwrap_err();
        assert!(matches!(err, SveloError::Analysis(_)), "{err}");

        // Adding a child under a file node fails without mutating the graph.
        let count_before = g.nodes.len();
        let err = add_node(&mut g, "infra/db/repo.ts/child.ts", None, &mut next_id).unwrap_err();
        assert!(matches!(err, SveloError::Analysis(_)), "{err}");
        assert_eq!(g.nodes.len(), count_before);
    }

    #[test]
    fn add_edge_validates_endpoints_self_edge_and_idempotency() {
        let mut g = empty_graph();
        let mut next_id = initial_next_node_id(&g);
        add_node(&mut g, "app/a.rs", None, &mut next_id).unwrap();
        add_node(&mut g, "domain/b.rs", None, &mut next_id).unwrap();

        let err = add_edge(&mut g, "missing", "domain/b.rs").unwrap_err();
        assert!(matches!(err, SveloError::Analysis(_)), "{err}");
        let err = add_edge(&mut g, "app/a.rs", "missing").unwrap_err();
        assert!(matches!(err, SveloError::Analysis(_)), "{err}");
        let err = add_edge(&mut g, "app/a.rs", "app/a.rs").unwrap_err();
        assert!(matches!(err, SveloError::Analysis(_)), "{err}");

        add_edge(&mut g, "app/a.rs", "domain/b.rs").unwrap();
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].count, Some(1));
        assert!(g.edges[0].refs.is_empty());

        // Duplicate edge is idempotent.
        add_edge(&mut g, "app/a.rs", "domain/b.rs").unwrap();
        assert_eq!(g.edges.len(), 1);
    }
}
