//! Which layer-violating view edges a plan introduces, judged by the graph
//! edges underneath: moves and merges shift file edges between view modules
//! without adding a violation.

use std::collections::{BTreeMap, HashMap, HashSet};

use svelo_core::{Graph, NodeId, NodeKind};

use crate::layers::Violation;

/// `(source layer, target layer)` -> violating view edges.
type Violations = BTreeMap<(usize, usize), Violation>;
type ViewPair<'a> = (&'a str, &'a str);

/// One side of the plan: the full graph, its view and that view's violations.
pub(crate) struct Side<'a> {
    pub graph: &'a Graph,
    pub view: &'a Graph,
    pub violations: &'a Violations,
}

/// A graph edge lying under a violating view edge, identified by source ids.
struct Under<'a> {
    pair: ViewPair<'a>,
    layers: (usize, usize),
    ends: (NodeId, NodeId),
    /// False for a module -> module edge, which only a plan or a coarse
    /// graph carries.
    concrete: bool,
}

/// View edges of `after` that are new. With file edges underneath: at least one
/// of them did not violate that layer pair before. With none (module edges
/// only): the view edge did not violate it before, and neither did at least one
/// module edge underneath. `merged` maps absorbed node ids to their survivor.
pub(crate) fn new_view_edges<'a>(
    before: &Side<'_>,
    after: &Side<'a>,
    merged: &HashMap<NodeId, NodeId>,
) -> HashSet<ViewPair<'a>> {
    let now = |id: NodeId| merged.get(&id).copied().unwrap_or(id);
    let known: HashSet<_> = under(before)
        .into_iter()
        .map(|e| (e.layers, now(e.ends.0), now(e.ends.1)))
        .collect();
    let mut concrete = HashSet::new();
    let mut fresh = HashSet::new();
    let mut fresh_module = HashSet::new();
    for e in under(after) {
        let new = !known.contains(&(e.layers, e.ends.0, e.ends.1));
        if e.concrete {
            concrete.insert(e.pair);
            if new {
                fresh.insert(e.pair);
            }
        } else if new {
            fresh_module.insert(e.pair);
        }
    }

    let ids: HashMap<&str, NodeId> = before
        .graph
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), now(n.id)))
        .collect();
    let known_pairs: HashSet<_> = before
        .violations
        .iter()
        .flat_map(|(layers, v)| v.pairs.iter().map(move |pair| (layers, pair)))
        .map(|(layers, (a, b))| (*layers, ids.get(a.as_str()), ids.get(b.as_str())))
        .collect();
    let after_ids: HashMap<&str, NodeId> = after
        .graph
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.id))
        .collect();
    for (layers, violation) in after.violations {
        for (a, b) in &violation.pairs {
            let pair = (a.as_str(), b.as_str());
            let ends = (after_ids.get(pair.0), after_ids.get(pair.1));
            if !concrete.contains(&pair)
                && fresh_module.contains(&pair)
                && !known_pairs.contains(&(*layers, ends.0, ends.1))
            {
                fresh.insert(pair);
            }
        }
    }
    fresh
}

/// Every graph edge under a violating view edge of `side`.
fn under<'a>(side: &Side<'a>) -> Vec<Under<'a>> {
    let violating: HashMap<ViewPair<'a>, (usize, usize)> = side
        .violations
        .iter()
        .flat_map(|(&layers, v)| {
            v.pairs
                .iter()
                .map(move |(a, b)| ((a.as_str(), b.as_str()), layers))
        })
        .collect();
    let shown = view_names(side.graph, side.view);
    let modules: HashSet<NodeId> = side
        .graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Module)
        .map(|n| n.id)
        .collect();
    side.graph
        .edges
        .iter()
        .filter_map(|edge| {
            let pair = (*shown.get(&edge.from)?, *shown.get(&edge.to)?);
            Some(Under {
                pair,
                layers: *violating.get(&pair)?,
                ends: (edge.from, edge.to),
                concrete: !(modules.contains(&edge.from) && modules.contains(&edge.to)),
            })
        })
        .collect()
}

/// Node id -> name of its nearest visible ancestor-or-self, the projection
/// `svelo_core::aggregate` applies to edge ends. Linear: every node is walked
/// once and takes over its parent's result; a parent cycle resolves to none.
fn view_names<'a>(graph: &Graph, view: &'a Graph) -> HashMap<NodeId, &'a str> {
    let visible: HashMap<&str, &str> = view
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.name.as_str()))
        .collect();
    let by_id: HashMap<NodeId, _> = graph.nodes.iter().map(|n| (n.id, n)).collect();
    // `None` while a node is on the current chain, so a cycle ends the walk.
    let mut seen: HashMap<NodeId, Option<&'a str>> = HashMap::with_capacity(graph.nodes.len());
    let mut chain = Vec::new();
    for start in &graph.nodes {
        let mut next = Some(start);
        let mut found = None;
        while let Some(node) = next {
            if let Some(&resolved) = seen.get(&node.id) {
                found = resolved;
                break;
            }
            if let Some(&name) = visible.get(node.name.as_str()) {
                found = Some(name);
                seen.insert(node.id, found);
                break;
            }
            seen.insert(node.id, None);
            chain.push(node.id);
            next = node.parent.and_then(|p| by_id.get(&p).copied());
        }
        for id in chain.drain(..) {
            seen.insert(id, found);
        }
    }
    seen.into_iter()
        .filter_map(|(id, name)| Some((id, name?)))
        .collect()
}
