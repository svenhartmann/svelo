//! Layer violations for `preflight`: the report's `layer-<n>` findings list at
//! most 10 pairs, so they cannot say whether a target takes part in one.

use std::collections::{BTreeMap, BTreeSet};
use std::iter::once;

use svelo_analysis::{check_layer_pairs, layer_assignment};
use svelo_core::{Edge, Finding, FindingKind, Graph, NodeId, SveloError};

use crate::effective::AnalysisRun;

/// One finding per violating visible pair with a source edge touching `targets`,
/// errors first, then by pair; `id` is the full check's `layer-<n>`.
pub(crate) fn violations(
    run: &AnalysisRun,
    targets: &BTreeSet<NodeId>,
) -> Result<Vec<Finding>, SveloError> {
    let layers = &run.config.layers;
    let assignment = layer_assignment(&run.view, layers)?;
    let layer_of: BTreeMap<&str, usize> = run
        .view
        .nodes
        .iter()
        .filter_map(|n| Some((n.name.as_str(), *assignment.get(&n.id)?)))
        .collect();
    let mut groups = BTreeSet::new();
    let mut violating = BTreeMap::new();
    for finding in check_layer_pairs(&run.view, layers)? {
        let [from, to] = finding.nodes.as_slice() else {
            continue;
        };
        let (Some(&src), Some(&tgt)) = (layer_of.get(from.as_str()), layer_of.get(to.as_str()))
        else {
            continue;
        };
        groups.insert((src, tgt));
        violating.insert((from.clone(), to.clone()), ((src, tgt), finding.severity));
    }
    let ids: BTreeMap<_, _> = groups.into_iter().zip(1..).collect();

    let depth = run.config.modules.depth as usize;
    let mut hits = BTreeMap::new();
    for edge in touching_edges(&run.graph, targets) {
        let (Some(from), Some(to)) = (
            visible_module_name(&run.graph, edge.from, depth),
            visible_module_name(&run.graph, edge.to, depth),
        ) else {
            continue;
        };
        let pair = (from, to);
        if let Some(&(group, severity)) = violating.get(&pair) {
            hits.insert((severity, pair), ids[&group]);
        }
    }
    Ok(hits
        .into_iter()
        .map(|((severity, (from, to)), id)| Finding {
            kind: FindingKind::LayerViolation,
            id: format!("layer-{id}"),
            severity,
            message: None,
            evidence: Vec::new(),
            nodes: vec![from, to],
            edge_count: 1,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
        })
        .collect())
}

/// The edges with an end in `targets`, directly or through a package import.
fn touching_edges<'g>(
    graph: &'g Graph,
    targets: &'g BTreeSet<NodeId>,
) -> impl Iterator<Item = &'g Edge> {
    // Package imports end at the `<pkg>/*` pseudo node, standing for the files directly in `pkg`.
    let packages: BTreeSet<&str> = targets
        .iter()
        .filter_map(|&id| graph.node_name(id))
        .map(|name| name.rsplit_once('/').map_or("", |(dir, _)| dir))
        .collect();
    let swift_packages = swift_target_packages(graph, targets);
    let package = |id: NodeId| graph.node_name(id)?.strip_suffix("/*");
    let touches = move |id: NodeId| {
        once(id)
            .chain(graph.ancestors_of(id))
            .any(|node| targets.contains(&node))
            || package(id).is_some_and(|pkg| packages.contains(pkg))
    };
    graph.edges.iter().filter(move |edge| {
        touches(edge.from)
            || touches(edge.to)
            || (is_swift(graph, edge.from)
                && package(edge.to).is_some_and(|pkg| swift_packages.contains(pkg)))
    })
}

fn is_swift(graph: &Graph, id: NodeId) -> bool {
    graph
        .node_name(id)
        .is_some_and(|name| name.ends_with(".swift"))
}

/// A Swift `import` covers the whole SPM target: for each `.swift` file in `targets`,
/// the deepest directory above it which Swift files import.
// shortcut: an SPM target nobody imports counts to the imported one around it
// (SPM needs `exclude` for that); read the manifest targets if it matters.
fn swift_target_packages<'g>(graph: &'g Graph, targets: &BTreeSet<NodeId>) -> BTreeSet<&'g str> {
    let imported: BTreeSet<&str> = graph
        .edges
        .iter()
        .filter(|edge| is_swift(graph, edge.from))
        .filter_map(|edge| graph.node_name(edge.to)?.strip_suffix("/*"))
        .collect();
    targets
        .iter()
        .filter(|&&id| is_swift(graph, id))
        .filter_map(|&id| graph.node_name(id))
        .filter_map(|name| {
            name.rmatch_indices('/')
                .map(|(end, _)| &name[..end])
                .chain(once(""))
                .find(|dir| imported.contains(dir))
        })
        .collect()
}

pub(crate) fn visible_module_name(graph: &Graph, id: NodeId, depth: usize) -> Option<String> {
    let mut lineage = graph.ancestors_of(id);
    lineage.reverse();
    lineage.push(id);
    let visible = lineage.get(depth).copied().unwrap_or(id);
    graph.node_name(visible).map(str::to_string)
}
