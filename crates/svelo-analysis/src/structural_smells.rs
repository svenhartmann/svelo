//! Core-Periphery structural classification (MacCormack / Baldwin-Clark) and
//! Hub-Like Dependency smell detection (Arcan / Designite) — R3.

use std::collections::{HashMap, VecDeque};

use svelo_core::{CorePeriphery, Graph, HubLikeDependency};

use crate::scc::{Scc, find_sccs};

/// Maximum number of hub-like dependencies returned by [`hub_like_dependencies`].
pub const MAX_HUB_LIKE: usize = 100;

/// Minimum direct fan-in and fan-out required for a hub-like dependency.
const MIN_HUB_DEGREE: u32 = 3;

/// Minimum `min(fan_in, fan_out) / max(fan_in, fan_out)` balance ratio for a hub-like dependency.
const MIN_BALANCE_RATIO: f64 = 0.25;

#[derive(Clone, Copy)]
enum Category {
    Isolated,
    Core,
    Shared,
    Control,
    Periphery,
}

struct NodeProfile {
    isolated: bool,
    in_cyclic_scc: bool,
    in_reach: usize,
    out_reach: usize,
}

/// Classify graph nodes into Core, Shared, Control, Periphery, and Isolated.
pub fn core_periphery(graph: &Graph) -> CorePeriphery {
    core_periphery_with_sccs(graph, &find_sccs(graph))
}

/// Classify graph nodes into Core-Periphery categories reusing precomputed `sccs`.
pub fn core_periphery_with_sccs(graph: &Graph, sccs: &[Scc]) -> CorePeriphery {
    let n = graph.nodes.len();
    if n == 0 {
        return CorePeriphery::default();
    }

    let index_of = node_index_map(graph);
    let non_isolated = mark_non_isolated(graph, &index_of);
    let (comp_of, comp_size, cyclic) = assign_components(n, &index_of, sccs);
    let (successors, predecessors) =
        build_condensation_edges(graph, &index_of, &comp_of, comp_size.len());
    let topo = topo_order(&successors);
    let out_reach = reach_counts(&successors, topo.iter().rev().copied(), &comp_size, cyclic);
    let in_reach = reach_counts(&predecessors, topo.iter().copied(), &comp_size, cyclic);

    let (median_in, median_out) =
        non_isolated_medians(&non_isolated, &comp_of, &in_reach, &out_reach);
    tally_categories(
        &non_isolated,
        &comp_of,
        cyclic,
        (&in_reach, &out_reach),
        (median_in, median_out),
    )
}

/// Detect Hub-Like Dependency smells: modules with high, balanced direct fan-in and fan-out.
pub fn hub_like_dependencies(graph: &Graph) -> Vec<HubLikeDependency> {
    let n = graph.nodes.len();
    if n == 0 {
        return Vec::new();
    }

    let index_of = node_index_map(graph);
    let (fan_in, fan_out) = direct_degrees(graph, &index_of);
    let mut in_vals: Vec<usize> = fan_in.iter().map(|&d| d as usize).collect();
    let mut out_vals: Vec<usize> = fan_out.iter().map(|&d| d as usize).collect();
    let median_in = median(&mut in_vals);
    let median_out = median(&mut out_vals);

    let mut hubs = Vec::new();
    for (idx, node) in graph.nodes.iter().enumerate() {
        let fi = fan_in[idx];
        let fo = fan_out[idx];
        if fi < MIN_HUB_DEGREE || fo < MIN_HUB_DEGREE {
            continue;
        }
        if (fi as f64) <= median_in || (fo as f64) <= median_out {
            continue;
        }
        let ratio = f64::from(fi.min(fo)) / f64::from(fi.max(fo));
        if ratio >= MIN_BALANCE_RATIO {
            hubs.push(HubLikeDependency {
                module: node.name.clone(),
                fan_in: fi,
                fan_out: fo,
                total_degree: fi.saturating_add(fo),
                balance_ratio: ratio,
            });
        }
    }

    hubs.sort_by(|a, b| {
        b.total_degree
            .cmp(&a.total_degree)
            .then_with(|| a.module.cmp(&b.module))
    });
    hubs.truncate(MAX_HUB_LIKE);
    hubs
}

fn node_index_map(graph: &Graph) -> HashMap<u32, usize> {
    let mut index_of = HashMap::with_capacity(graph.nodes.len());
    for (idx, node) in graph.nodes.iter().enumerate() {
        index_of.insert(node.id.0, idx);
    }
    index_of
}

fn mark_non_isolated(graph: &Graph, index_of: &HashMap<u32, usize>) -> Vec<bool> {
    let mut non_isolated = vec![false; graph.nodes.len()];
    for edge in &graph.edges {
        if let (Some(&from), Some(&to)) = (index_of.get(&edge.from.0), index_of.get(&edge.to.0))
            && from != to
        {
            non_isolated[from] = true;
            non_isolated[to] = true;
        }
    }
    non_isolated
}

fn direct_degrees(graph: &Graph, index_of: &HashMap<u32, usize>) -> (Vec<u32>, Vec<u32>) {
    let n = graph.nodes.len();
    let mut out_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for edge in &graph.edges {
        if let (Some(&from), Some(&to)) = (index_of.get(&edge.from.0), index_of.get(&edge.to.0))
            && from != to
        {
            out_adj[from].push(to);
        }
    }
    let mut fan_in = vec![0u32; n];
    let mut fan_out = vec![0u32; n];
    for (from, targets) in out_adj.iter_mut().enumerate() {
        if targets.len() > 1 {
            targets.sort_unstable();
            targets.dedup();
        }
        fan_out[from] = targets.len() as u32;
        for &to in targets.iter() {
            fan_in[to] += 1;
        }
    }
    (fan_in, fan_out)
}

fn median(values: &mut [usize]) -> f64 {
    let m = values.len();
    if m == 0 {
        return 0.0;
    }
    values.sort_unstable();
    let mid = m / 2;
    if m % 2 == 1 {
        values[mid] as f64
    } else {
        (values[mid - 1] as f64 + values[mid] as f64) / 2.0
    }
}

fn assign_components(
    n: usize,
    index_of: &HashMap<u32, usize>,
    sccs: &[Scc],
) -> (Vec<usize>, Vec<usize>, usize) {
    let mut comp_of = vec![usize::MAX; n];
    let mut comp_size = Vec::with_capacity(n);
    for scc in sccs {
        if scc.node_ids.len() < 2 {
            continue;
        }
        let id = comp_size.len();
        let mut count = 0usize;
        let mut first = 0usize;
        for &node_id in &scc.node_ids {
            if let Some(&idx) = index_of.get(&node_id.0)
                && comp_of[idx] == usize::MAX
            {
                comp_of[idx] = id;
                if count == 0 {
                    first = idx;
                }
                count += 1;
            }
        }
        if count >= 2 {
            comp_size.push(count);
        } else if count == 1 {
            comp_of[first] = usize::MAX;
        }
    }
    let cyclic = comp_size.len();
    for slot in &mut comp_of {
        if *slot == usize::MAX {
            let id = comp_size.len();
            comp_size.push(1);
            *slot = id;
        }
    }
    (comp_of, comp_size, cyclic)
}

fn build_condensation_edges(
    graph: &Graph,
    index_of: &HashMap<u32, usize>,
    comp_of: &[usize],
    comp_count: usize,
) -> (Vec<Vec<usize>>, Vec<Vec<usize>>) {
    let mut successors = vec![Vec::new(); comp_count];
    for edge in &graph.edges {
        if let (Some(&from_node), Some(&to_node)) =
            (index_of.get(&edge.from.0), index_of.get(&edge.to.0))
        {
            let from = comp_of[from_node];
            let to = comp_of[to_node];
            if from != to {
                successors[from].push(to);
            }
        }
    }
    let mut predecessors = vec![Vec::new(); comp_count];
    for (from, succs) in successors.iter_mut().enumerate() {
        if succs.len() > 1 {
            succs.sort_unstable();
            succs.dedup();
        }
        for &to in succs.iter() {
            predecessors[to].push(from);
        }
    }
    (successors, predecessors)
}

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

fn reach_counts(
    adj: &[Vec<usize>],
    order: impl Iterator<Item = usize>,
    comp_size: &[usize],
    cyclic: usize,
) -> Vec<usize> {
    let comp_count = adj.len();
    let words = comp_count.div_ceil(64);
    let mut pending = vec![0u32; comp_count];
    for neighbors in adj {
        for &target in neighbors {
            pending[target] += 1;
        }
    }
    let mut reachable: Vec<Vec<u64>> = vec![Vec::new(); comp_count];
    let mut counts = vec![0usize; comp_count];
    for c in order {
        let internal = comp_size[c].saturating_sub(1);
        if adj[c].is_empty() {
            counts[c] = internal;
            continue;
        }
        let set = merge_neighbor_bitsets(&adj[c], words, &mut pending, &mut reachable);
        counts[c] = internal + reached_nodes(&set, comp_size, cyclic);
        if pending[c] > 0 {
            reachable[c] = set;
        }
    }
    counts
}

fn merge_neighbor_bitsets(
    neighbors: &[usize],
    words: usize,
    pending: &mut [u32],
    reachable: &mut [Vec<u64>],
) -> Vec<u64> {
    let mut set: Vec<u64> = Vec::new();
    for &target in neighbors {
        pending[target] -= 1;
        if set.is_empty() && pending[target] == 0 && !reachable[target].is_empty() {
            set = std::mem::take(&mut reachable[target]);
        } else {
            if set.is_empty() {
                set = vec![0u64; words];
            }
            for (word, &other) in set.iter_mut().zip(&reachable[target]) {
                *word |= other;
            }
            if pending[target] == 0 {
                reachable[target] = Vec::new();
            }
        }
        set[target / 64] |= 1 << (target % 64);
    }
    set
}

fn reached_nodes(set: &[u64], comp_size: &[usize], cyclic: usize) -> usize {
    let mut reached: usize = set.iter().map(|w| w.count_ones() as usize).sum();
    for (index, &word) in set.iter().enumerate().take(cyclic.div_ceil(64)) {
        let mut bits = word;
        while bits != 0 {
            let comp = index * 64 + bits.trailing_zeros() as usize;
            if comp < cyclic {
                reached += comp_size[comp] - 1;
            }
            bits &= bits - 1;
        }
    }
    reached
}

fn non_isolated_medians(
    non_isolated: &[bool],
    comp_of: &[usize],
    in_reach: &[usize],
    out_reach: &[usize],
) -> (f64, f64) {
    let mut in_vals = Vec::new();
    let mut out_vals = Vec::new();
    for (idx, &connected) in non_isolated.iter().enumerate() {
        if connected {
            let comp = comp_of[idx];
            in_vals.push(in_reach[comp]);
            out_vals.push(out_reach[comp]);
        }
    }
    (median(&mut in_vals), median(&mut out_vals))
}

fn classify_node(profile: NodeProfile, median_in: f64, median_out: f64) -> Category {
    if profile.isolated {
        return Category::Isolated;
    }
    let high_in = profile.in_reach > 0 && (profile.in_reach as f64) > median_in;
    let high_out = profile.out_reach > 0 && (profile.out_reach as f64) > median_out;
    if profile.in_cyclic_scc || (high_in && high_out) {
        Category::Core
    } else if high_in {
        Category::Shared
    } else if high_out {
        Category::Control
    } else {
        Category::Periphery
    }
}

fn tally_categories(
    non_isolated: &[bool],
    comp_of: &[usize],
    cyclic: usize,
    reaches: (&[usize], &[usize]),
    medians: (f64, f64),
) -> CorePeriphery {
    let (in_reach, out_reach) = reaches;
    let (median_in, median_out) = medians;
    let mut cp = CorePeriphery {
        total: non_isolated.len(),
        ..CorePeriphery::default()
    };
    for (idx, &connected) in non_isolated.iter().enumerate() {
        let comp = comp_of[idx];
        let profile = NodeProfile {
            isolated: !connected,
            in_cyclic_scc: comp < cyclic,
            in_reach: in_reach[comp],
            out_reach: out_reach[comp],
        };
        match classify_node(profile, median_in, median_out) {
            Category::Isolated => cp.isolated += 1,
            Category::Core => cp.core += 1,
            Category::Shared => cp.shared += 1,
            Category::Control => cp.control += 1,
            Category::Periphery => cp.periphery += 1,
        }
    }
    let total_f = cp.total as f64;
    cp.core_share = cp.core as f64 / total_f;
    cp.shared_share = cp.shared as f64 / total_f;
    cp.control_share = cp.control as f64 / total_f;
    cp.periphery_share = cp.periphery as f64 / total_f;
    cp.isolated_share = cp.isolated as f64 / total_f;
    cp
}
