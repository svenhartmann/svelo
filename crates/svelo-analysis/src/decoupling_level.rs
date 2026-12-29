//! Decoupling Level (`DL`) via deterministic Design Rule Hierarchy (DRH)
//! decomposition (Mo, Cai, Kazman, ICSE 2016; R2).
//!
//! Edge direction in Svelo is `from -> to` ("`from` depends on `to`"), so sinks
//! without outgoing condensation edges sit at DRH layer `0` (design rules) and
//! dependent components sit at `1 + max(layer(succ))`. Within each layer,
//! weakly connected components form DRH modules `M`; `dep_others(M)` counts
//! transitive dependents outside `M` via bitset DP on the transposed
//! condensation DAG.

use std::collections::{BTreeMap, VecDeque};

use svelo_core::{DecouplingLevel, Graph};

use crate::scc::{Scc, find_sccs};

/// Condensed DAG of SCCs and singletons with both edge directions.
struct Condensation {
    comp_size: Vec<usize>,
    multi_end: usize,
    successors: Vec<Vec<usize>>,
    predecessors: Vec<Vec<usize>>,
}

/// Computes the Decoupling Level (`DL`) of `graph`.
pub fn decoupling_level(graph: &Graph) -> DecouplingLevel {
    decoupling_level_with_sccs(graph, &find_sccs(graph))
}

/// Computes the Decoupling Level (`DL`) reusing precomputed `sccs` for `graph`.
pub fn decoupling_level_with_sccs(graph: &Graph, sccs: &[Scc]) -> DecouplingLevel {
    let total_nodes = graph.nodes.len();
    if total_nodes == 0 {
        return DecouplingLevel::default();
    }

    let cond = condense(graph, sccs);
    let topo = topo_order(&cond.successors);
    let layers = compute_layers(&cond.successors, &topo);
    let (layer_count, modules) = layer_modules(&layers, &cond);
    let ancestors = transitive_ancestors(&cond.predecessors, &topo);
    let stats = compute_module_stats(&modules, &ancestors, &cond);
    aggregate_decoupling_level(&stats, layer_count, total_nodes)
}

fn condense(graph: &Graph, sccs: &[Scc]) -> Condensation {
    let mut comp_of: BTreeMap<u32, usize> = graph
        .nodes
        .iter()
        .map(|node| (node.id.0, usize::MAX))
        .collect();
    let mut comp_size: Vec<usize> = Vec::with_capacity(graph.nodes.len());

    for scc in sccs {
        let id = comp_size.len();
        let mut count = 0usize;
        for &node_id in &scc.node_ids {
            if let Some(slot) = comp_of.get_mut(&node_id.0)
                && *slot == usize::MAX
            {
                *slot = id;
                count += 1;
            }
        }
        if count > 0 {
            comp_size.push(count);
        }
    }
    let multi_end = comp_size.len();

    for node in &graph.nodes {
        if let Some(slot) = comp_of.get_mut(&node.id.0)
            && *slot == usize::MAX
        {
            let id = comp_size.len();
            *slot = id;
            comp_size.push(1);
        }
    }

    let num_comps = comp_size.len();
    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); num_comps];
    let mut predecessors: Vec<Vec<usize>> = vec![Vec::new(); num_comps];
    for edge in &graph.edges {
        if edge.from == edge.to {
            continue;
        }
        let (Some(&from), Some(&to)) = (comp_of.get(&edge.from.0), comp_of.get(&edge.to.0)) else {
            continue;
        };
        if from != to {
            successors[from].push(to);
            predecessors[to].push(from);
        }
    }
    dedup_adj(&mut successors);
    dedup_adj(&mut predecessors);

    Condensation {
        comp_size,
        multi_end,
        successors,
        predecessors,
    }
}

fn dedup_adj(adj: &mut [Vec<usize>]) {
    for neighbors in adj {
        if neighbors.len() > 1 {
            neighbors.sort_unstable();
            neighbors.dedup();
        }
    }
}

/// Kahn topological order over the condensation DAG (`from` before `to`).
fn topo_order(successors: &[Vec<usize>]) -> Vec<usize> {
    let mut in_degree = vec![0u32; successors.len()];
    for succs in successors {
        for &s in succs {
            in_degree[s] += 1;
        }
    }
    let mut queue: VecDeque<usize> = (0..successors.len())
        .filter(|&c| in_degree[c] == 0)
        .collect();
    let mut topo = Vec::with_capacity(successors.len());
    while let Some(c) = queue.pop_front() {
        topo.push(c);
        for &s in &successors[c] {
            in_degree[s] -= 1;
            if in_degree[s] == 0 {
                queue.push_back(s);
            }
        }
    }
    debug_assert_eq!(topo.len(), successors.len(), "condensation is a DAG");
    topo
}

/// Bottom-up DRH layer per condensation component (`0` for sinks).
fn compute_layers(successors: &[Vec<usize>], topo: &[usize]) -> Vec<usize> {
    let mut layers = vec![0usize; successors.len()];
    for &c in topo.iter().rev() {
        if let Some(max_succ) = successors[c].iter().map(|&s| layers[s]).max() {
            layers[c] = max_succ + 1;
        }
    }
    layers
}

/// Partitions each non-empty DRH layer into weakly connected component modules.
fn layer_modules(layers: &[usize], cond: &Condensation) -> (usize, Vec<Vec<usize>>) {
    let max_layer = layers.iter().copied().max().unwrap_or(0);
    let mut by_layer: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (comp, &layer) in layers.iter().enumerate() {
        by_layer[layer].push(comp);
    }

    let layer_count = by_layer.iter().filter(|group| !group.is_empty()).count();
    let mut visited = vec![false; layers.len()];
    let mut modules = Vec::with_capacity(layers.len());
    for (layer, group) in by_layer.iter().enumerate() {
        for &start in group {
            if !visited[start] {
                modules.push(collect_layer_wcc(start, layer, layers, cond, &mut visited));
            }
        }
    }
    (layer_count, modules)
}

fn collect_layer_wcc(
    start: usize,
    target_layer: usize,
    layers: &[usize],
    cond: &Condensation,
    visited: &mut [bool],
) -> Vec<usize> {
    visited[start] = true;
    let mut comps = vec![start];
    let mut cursor = 0usize;
    while cursor < comps.len() {
        let u = comps[cursor];
        cursor += 1;
        let neighbors = cond.successors[u].iter().chain(cond.predecessors[u].iter());
        for &v in neighbors {
            if layers[v] == target_layer && !visited[v] {
                visited[v] = true;
                comps.push(v);
            }
        }
    }
    comps
}

/// Bitset DP of strict transitive ancestors (dependents) per component.
fn transitive_ancestors(predecessors: &[Vec<usize>], topo: &[usize]) -> Vec<Vec<u64>> {
    let num_comps = predecessors.len();
    let words = num_comps.div_ceil(64);
    let mut ancestors: Vec<Vec<u64>> = vec![Vec::new(); num_comps];

    for &c in topo {
        if predecessors[c].is_empty() {
            continue;
        }
        let mut set = vec![0u64; words];
        for &p in &predecessors[c] {
            set[p / 64] |= 1u64 << (p % 64);
            for (dst, &src) in set.iter_mut().zip(&ancestors[p]) {
                *dst |= src;
            }
        }
        ancestors[c] = set;
    }
    ancestors
}

fn compute_module_stats(
    modules: &[Vec<usize>],
    ancestors: &[Vec<u64>],
    cond: &Condensation,
) -> Vec<(usize, usize)> {
    let mut stats: Vec<(usize, usize)> = modules
        .iter()
        .map(|module| {
            let size = module.iter().map(|&c| cond.comp_size[c]).sum();
            let dep_others = module_dep_others(module, ancestors, cond);
            (size, dep_others)
        })
        .collect();
    // Canonical order ensures bitwise-identical float summation across graph permutations.
    stats.sort_unstable();
    stats
}

fn module_dep_others(module: &[usize], ancestors: &[Vec<u64>], cond: &Condensation) -> usize {
    if module.len() == 1 {
        let c = module[0];
        return weighted_bitset_count(&ancestors[c], &cond.comp_size, cond.multi_end);
    }
    let words = cond.comp_size.len().div_ceil(64);
    let mut union = vec![0u64; words];
    for &c in module {
        for (dst, &src) in union.iter_mut().zip(&ancestors[c]) {
            *dst |= src;
        }
    }
    for &c in module {
        union[c / 64] &= !(1u64 << (c % 64));
    }
    weighted_bitset_count(&union, &cond.comp_size, cond.multi_end)
}

/// Counts original nodes represented by set bits in `bits`.
fn weighted_bitset_count(bits: &[u64], comp_size: &[usize], multi_end: usize) -> usize {
    let mut total: usize = bits.iter().map(|w| w.count_ones() as usize).sum();
    let multi_words = multi_end.div_ceil(64).min(bits.len());
    for (word_idx, &word) in bits.iter().enumerate().take(multi_words) {
        let mut remaining = word;
        while remaining != 0 {
            let c = word_idx * 64 + remaining.trailing_zeros() as usize;
            if c < multi_end {
                total += comp_size[c] - 1;
            }
            remaining &= remaining - 1;
        }
    }
    total
}

fn aggregate_decoupling_level(
    stats: &[(usize, usize)],
    layers: usize,
    total_nodes: usize,
) -> DecouplingLevel {
    let n = total_nodes as f64;
    let small_cap = 5usize.max((n * 0.05).floor() as usize);
    let mut dl = 0.0f64;
    let mut independent_modules = 0usize;
    let mut design_rule_nodes = 0usize;

    for &(size, dep_others) in stats {
        if dep_others == 0 {
            independent_modules += 1;
        } else {
            design_rule_nodes += size;
        }
        let is_small = size == 1 || (size <= small_cap && size < total_nodes);
        let s_ratio = size as f64 / n;
        let indep_ratio = 1.0 - dep_others as f64 / n;
        let contrib = if is_small {
            s_ratio * indep_ratio
        } else {
            s_ratio * (1.0 - s_ratio) * indep_ratio
        };
        dl += contrib;
    }

    DecouplingLevel {
        dl: dl.clamp(0.0, 1.0),
        independent_modules,
        design_rule_nodes,
        layers,
        total_nodes,
    }
}
