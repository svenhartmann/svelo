//! Single-pass indexed impact graph builder (ADR 0028).
//!
//! Edge convention (`from -> to`): "`from` depends on `to`".
//! - `downstream` (blast radius) traverses `reverse` (`to -> from`).
//! - `upstream` (dependencies) traverses `forward` (`from -> to`).
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::{
    EdgeProvenance, ImpactEdge, ImpactEdgeRelation, ImpactEvidence, ImpactGap, ImpactLayer,
    ImpactNodeKind, MAX_EVIDENCE_PER_EDGE, ServiceEvidence,
};

/// Node specification stored inside [`ImpactGraph`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphNode {
    pub id: String,
    pub kind: ImpactNodeKind,
    pub layer: ImpactLayer,
    pub label: String,
    pub project: Option<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub metadata: BTreeMap<String, String>,
}

/// Edge stored inside [`ImpactGraph`] using interned node indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphEdge {
    pub from: usize,
    pub to: usize,
    pub relation: ImpactEdgeRelation,
    pub provenance: EdgeProvenance,
    pub evidence: BTreeSet<ImpactEvidence>,
}

impl GraphEdge {
    /// Materializes a bounded, sorted [`ImpactEdge`] (at most 3 evidence samples
    /// plus exact `evidence_total`).
    pub fn to_impact_edge(&self, nodes: &[GraphNode]) -> ImpactEdge {
        let total = self.evidence.len();
        let sample: Vec<ImpactEvidence> = self
            .evidence
            .iter()
            .take(MAX_EVIDENCE_PER_EDGE)
            .cloned()
            .collect();
        ImpactEdge {
            from: nodes[self.from].id.clone(),
            to: nodes[self.to].id.clone(),
            relation: self.relation,
            provenance: self.provenance,
            evidence: sample,
            evidence_total: total,
        }
    }
}

type EdgeKey = (usize, usize, ImpactEdgeRelation, EdgeProvenance);

/// Indexed cross-layer graph built in a single pass before BFS traversal.
#[derive(Debug, Clone, Default)]
pub struct ImpactGraph {
    pub project: Option<String>,
    pub nodes: Vec<GraphNode>,
    pub id_to_idx: BTreeMap<String, usize>,
    pub edges: Vec<GraphEdge>,
    edge_index: BTreeMap<EdgeKey, usize>,
    /// `forward[u]` holds edge indices `e` with `edges[e].from == u` (upstream).
    pub forward: Vec<Vec<usize>>,
    /// `reverse[v]` holds edge indices `e` with `edges[e].to == v` (downstream).
    pub reverse: Vec<Vec<usize>>,
    pub gaps: Vec<ImpactGap>,
}

impl ImpactGraph {
    pub fn new(project: Option<String>) -> Self {
        Self {
            project,
            ..Default::default()
        }
    }

    /// Formats a local or project-qualified node ID (`<project>::<raw>` in sets).
    pub fn qualify(&self, raw_id: &str) -> String {
        match &self.project {
            Some(p) if !raw_id.starts_with(&format!("{p}::")) => format!("{p}::{raw_id}"),
            _ => raw_id.to_string(),
        }
    }

    /// Interns a node by canonical ID; fills missing file/line/metadata on re-insert.
    pub fn ensure_node(
        &mut self,
        raw_id: &str,
        kind: ImpactNodeKind,
        label: impl Into<String>,
        file: Option<String>,
        line: Option<u32>,
    ) -> usize {
        let id = self.qualify(raw_id);
        if let Some(&idx) = self.id_to_idx.get(&id) {
            let node = &mut self.nodes[idx];
            if node.file.is_none() {
                node.file = file;
            }
            if node.line.is_none() {
                node.line = line;
            }
            return idx;
        }
        let idx = self.nodes.len();
        self.nodes.push(GraphNode {
            id: id.clone(),
            kind,
            layer: kind.default_layer(),
            label: label.into(),
            project: self.project.clone(),
            file,
            line,
            metadata: BTreeMap::new(),
        });
        self.id_to_idx.insert(id, idx);
        self.forward.push(Vec::new());
        self.reverse.push(Vec::new());
        idx
    }

    /// Adds a metadata key/value pair on an existing node.
    pub fn set_metadata(&mut self, idx: usize, key: impl Into<String>, val: impl Into<String>) {
        if let Some(node) = self.nodes.get_mut(idx) {
            node.metadata.insert(key.into(), val.into());
        }
    }

    /// Adds or merges a directed dependency edge (`from` depends on `to`).
    /// Self-loops are ignored; duplicate evidence entries are deduplicated.
    pub fn add_edge(
        &mut self,
        from: usize,
        to: usize,
        relation: ImpactEdgeRelation,
        provenance: EdgeProvenance,
        evidence: Option<ImpactEvidence>,
    ) {
        if from == to {
            return;
        }
        let key = (from, to, relation, provenance);
        let edge_idx = if let Some(&idx) = self.edge_index.get(&key) {
            idx
        } else {
            let idx = self.edges.len();
            self.edges.push(GraphEdge {
                from,
                to,
                relation,
                provenance,
                evidence: BTreeSet::new(),
            });
            self.edge_index.insert(key, idx);
            self.forward[from].push(idx);
            self.reverse[to].push(idx);
            idx
        };
        if let Some(mut ev) = evidence {
            if ev.project.is_none() {
                ev.project = self.project.clone();
            }
            self.edges[edge_idx].evidence.insert(ev);
        }
    }

    /// Records an honest evidence gap, attaching `self.project` if unset.
    pub fn add_gap(&mut self, mut gap: ImpactGap) {
        if gap.project.is_none() {
            gap.project = self.project.clone();
        }
        if let Some(nid) = gap.node_id.take() {
            gap.node_id = Some(self.qualify(&nid));
        }
        self.gaps.push(gap);
    }

    /// Looks up a node index by raw or already-qualified ID.
    pub fn node_index(&self, id: &str) -> Option<usize> {
        self.id_to_idx
            .get(id)
            .copied()
            .or_else(|| self.id_to_idx.get(&self.qualify(id)).copied())
    }

    /// Returns all outgoing (forward/upstream) edges from `from_id`.
    pub fn edges_from(&self, from_id: &str) -> Vec<ImpactEdge> {
        let Some(idx) = self.node_index(from_id) else {
            return Vec::new();
        };
        self.forward[idx]
            .iter()
            .map(|&e| self.edges[e].to_impact_edge(&self.nodes))
            .collect()
    }

    /// Returns all incoming (reverse/downstream) edges pointing to `to_id`.
    pub fn edges_to(&self, to_id: &str) -> Vec<ImpactEdge> {
        let Some(idx) = self.node_index(to_id) else {
            return Vec::new();
        };
        self.reverse[idx]
            .iter()
            .map(|&e| self.edges[e].to_impact_edge(&self.nodes))
            .collect()
    }

    /// Sorts every adjacency list deterministically by target node ID, relation and provenance.
    pub fn sort_adjacency(&mut self) {
        let nodes = &self.nodes;
        let edges = &self.edges;
        for adj in &mut self.forward {
            adj.sort_by(|&a, &b| {
                let (ea, eb) = (&edges[a], &edges[b]);
                (&nodes[ea.to].id, ea.relation, ea.provenance).cmp(&(
                    &nodes[eb.to].id,
                    eb.relation,
                    eb.provenance,
                ))
            });
        }
        for adj in &mut self.reverse {
            adj.sort_by(|&a, &b| {
                let (ea, eb) = (&edges[a], &edges[b]);
                (&nodes[ea.from].id, ea.relation, ea.provenance).cmp(&(
                    &nodes[eb.from].id,
                    eb.relation,
                    eb.provenance,
                ))
            });
        }
    }
}

/// Converts a [`ServiceEvidence`] record into an [`ImpactEvidence`].
pub fn evidence_from_service(ev: &ServiceEvidence) -> ImpactEvidence {
    let detail = if ev.description.is_empty() {
        ev.pointer.clone()
    } else {
        ev.description.clone()
    };
    ImpactEvidence {
        file: ev.file.clone(),
        line: ev.line,
        detail,
        project: None,
    }
}

/// Canonical table key (`schema.table` or `table`), lowercased.
pub fn table_key(schema: Option<&str>, table: &str) -> String {
    let t = table.trim().to_ascii_lowercase();
    match schema.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => format!("{}.{t}", s.to_ascii_lowercase()),
        None => t,
    }
}

/// Canonical file node ID (`file:<path>`).
pub fn file_id(path: &str) -> String {
    format!("file:{path}")
}
