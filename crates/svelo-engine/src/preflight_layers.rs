//! Layer violations for `preflight`: the report's `layer-<n>` findings list at
//! most 10 pairs, so they cannot say whether a target takes part in one.

use std::collections::{BTreeMap, BTreeSet};
use std::iter::once;

use svelo_analysis::{check_layer_pairs, layer_assignment};
use svelo_core::{Finding, FindingKind, Graph, NodeId, SveloError};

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
    // Package imports end at the `<pkg>/*` pseudo node, standing for the files directly in `pkg`.
    let packages: BTreeSet<&str> = targets
        .iter()
        .filter_map(|&id| run.graph.node_name(id))
        .map(|name| name.rsplit_once('/').map_or("", |(dir, _)| dir))
        .collect();
    let touches = |id: NodeId| {
        once(id)
            .chain(run.graph.ancestors_of(id))
            .any(|node| targets.contains(&node))
            || run
                .graph
                .node_name(id)
                .and_then(|name| name.strip_suffix("/*"))
                .is_some_and(|pkg| packages.contains(pkg))
    };
    let mut hits = BTreeMap::new();
    for edge in &run.graph.edges {
        if !touches(edge.from) && !touches(edge.to) {
            continue;
        }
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

pub(crate) fn visible_module_name(graph: &Graph, id: NodeId, depth: usize) -> Option<String> {
    let mut lineage = graph.ancestors_of(id);
    lineage.reverse();
    lineage.push(id);
    let visible = lineage.get(depth).copied().unwrap_or(id);
    graph.node_name(visible).map(str::to_string)
}
