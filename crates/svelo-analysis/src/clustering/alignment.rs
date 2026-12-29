//! Declared-vs-Optimal modularity alignment and exact Wen & Tzerpos (2004) MoJoFM.
//!
//! Compares the architectural partition (from `LayerOrigin::Declared` layers via
//! `crate::layers::layer_assignment`, or top-level module prefix fallback) against
//! the Leiden-refined optimal clusters over the coupled nodes (`union(optimal_clusters)`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use svelo_core::{LayerConfig, LayerOrigin};

use crate::clustering::signals::{ClusteringInput, SignalMatrix};

const NONE: usize = usize::MAX;
const UNLAYERED_LABEL: &str = "<unlayered>";

/// Declared-vs-Optimal modularity alignment and exact MoJoFM (`A = declared → B = optimal`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModularityAlignment {
    pub partition_source: String,
    pub declared_clusters: usize,
    pub optimal_clusters: usize,
    pub assigned_nodes: usize,
    pub declared_modularity_q: f64,
    pub optimal_modularity_q: f64,
    pub modularity_gap: f64,
    pub mojofm: f64,
}

/// Deterministic iterative Hopcroft-Karp matcher (`O(E * sqrt(V))` worst case,
/// `O(V + E)` on comb-chain graphs, zero recursion).
struct HopcroftKarp<'a> {
    adj: &'a [Vec<usize>],
    match_left: Vec<usize>,
    match_right: Vec<usize>,
    dist: Vec<usize>,
    iter_pos: Vec<usize>,
    queue: Vec<usize>,
    stack: Vec<(usize, usize)>,
}

/// Compute Declared-vs-Optimal modularity alignment (`Q_declared`, `ΔQ`, `MoJoFM`)
/// over the coupled nodes in `optimal_clusters`. Returns `None` when fewer than
/// two coupled nodes exist or `optimal_clusters` is empty.
pub(crate) fn compute_modularity_alignment(
    input: &ClusteringInput<'_>,
    matrix: &SignalMatrix,
    optimal_clusters: &[Vec<usize>],
    optimal_modularity_q: f64,
    resolution: f64,
) -> Option<ModularityAlignment> {
    let n_total = matrix.node_names.len();
    let (optimal_of, assigned, optimal_count) = index_optimal_clusters(n_total, optimal_clusters);
    if optimal_count == 0 || assigned.len() < 2 {
        return None;
    }

    let (partition_source, declared_of, declared_count) =
        assign_declared_partition(input, matrix, &assigned)?;
    let declared_modularity_q = compute_declared_modularity(
        &matrix.combined_adj,
        &assigned,
        &declared_of,
        declared_count,
        resolution,
    );
    let modularity_gap = optimal_modularity_q - declared_modularity_q;
    let mojofm = compute_mojofm(
        &assigned,
        &declared_of,
        declared_count,
        &optimal_of,
        optimal_count,
    );

    Some(ModularityAlignment {
        partition_source: partition_source.to_string(),
        declared_clusters: declared_count,
        optimal_clusters: optimal_count,
        assigned_nodes: assigned.len(),
        declared_modularity_q,
        optimal_modularity_q,
        modularity_gap,
        mojofm,
    })
}

fn index_optimal_clusters(
    n_total: usize,
    optimal_clusters: &[Vec<usize>],
) -> (Vec<usize>, Vec<usize>, usize) {
    let mut optimal_of = vec![NONE; n_total];
    let mut cluster_id = 0usize;
    for cluster in optimal_clusters {
        let mut added = false;
        for &node_idx in cluster {
            if node_idx < n_total && optimal_of[node_idx] == NONE {
                optimal_of[node_idx] = cluster_id;
                added = true;
            }
        }
        if added {
            cluster_id += 1;
        }
    }
    let assigned: Vec<usize> = (0..n_total).filter(|&u| optimal_of[u] != NONE).collect();
    (optimal_of, assigned, cluster_id)
}

fn assign_declared_partition(
    input: &ClusteringInput<'_>,
    matrix: &SignalMatrix,
    assigned: &[usize],
) -> Option<(&'static str, Vec<usize>, usize)> {
    let declared_layers: Vec<LayerConfig> = input
        .simulation
        .map(|sim| {
            sim.layers
                .iter()
                .filter(|layer| layer.origin == LayerOrigin::Declared)
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    if !declared_layers.is_empty() {
        let (declared_of, count) = declared_from_layers(input, matrix, assigned, &declared_layers)?;
        Some(("declared_layers", declared_of, count))
    } else {
        let (declared_of, count) = declared_from_prefix(&matrix.node_names, assigned);
        Some(("module_prefix", declared_of, count))
    }
}

fn declared_from_layers(
    input: &ClusteringInput<'_>,
    matrix: &SignalMatrix,
    assigned: &[usize],
    declared_layers: &[LayerConfig],
) -> Option<(Vec<usize>, usize)> {
    let by_node_id = crate::layers::layer_assignment(input.view, declared_layers).ok()?;
    let n_total = matrix.node_names.len();
    let mut layer_by_idx = vec![NONE; n_total];
    for node in &input.view.nodes {
        if let (Some(&idx), Some(&layer_idx)) =
            (matrix.name_to_idx.get(&node.name), by_node_id.get(&node.id))
        {
            layer_by_idx[idx] = layer_idx;
        }
    }

    let mut declared_of = vec![NONE; n_total];
    let mut label_ids: BTreeMap<&str, usize> = BTreeMap::new();
    for &u in assigned {
        let label = match layer_by_idx[u] {
            NONE => UNLAYERED_LABEL,
            layer_idx => declared_layers[layer_idx].name.as_str(),
        };
        let next_id = label_ids.len();
        let id = *label_ids.entry(label).or_insert(next_id);
        declared_of[u] = id;
    }
    Some((declared_of, label_ids.len()))
}

fn declared_from_prefix(node_names: &[String], assigned: &[usize]) -> (Vec<usize>, usize) {
    let mut declared_of = vec![NONE; node_names.len()];
    let mut label_ids: BTreeMap<&str, usize> = BTreeMap::new();
    for &u in assigned {
        let name = node_names[u].as_str();
        let prefix = name.split('/').next().unwrap_or(name);
        let next_id = label_ids.len();
        let id = *label_ids.entry(prefix).or_insert(next_id);
        declared_of[u] = id;
    }
    (declared_of, label_ids.len())
}

/// Weighted Newman-Girvan modularity matching `louvain.rs::compute_modularity`.
fn compute_declared_modularity(
    adj: &[Vec<(usize, f64)>],
    assigned: &[usize],
    declared_of: &[usize],
    num_declared: usize,
    gamma: f64,
) -> f64 {
    let mut sigma_in = vec![0.0; num_declared];
    let mut sigma_tot = vec![0.0; num_declared];
    let mut two_m = 0.0;

    for &u in assigned {
        let cu = declared_of[u];
        let mut deg = 0.0;
        for &(v, w) in &adj[u] {
            let cv = declared_of[v];
            if cv != NONE && v != u && w > 0.0 {
                deg += w;
                if cv == cu {
                    sigma_in[cu] += w;
                }
            }
        }
        sigma_tot[cu] += deg;
        two_m += deg;
    }
    if two_m <= 0.0 {
        return 0.0;
    }

    let mut q = 0.0;
    for c in 0..num_declared {
        if sigma_tot[c] > 0.0 {
            let frac_in = sigma_in[c] / two_m;
            let frac_tot = sigma_tot[c] / two_m;
            q += frac_in - gamma * frac_tot * frac_tot;
        }
    }
    q
}

/// Exact MoJoFM(A = declared, B = optimal) after Wen & Tzerpos (2004).
fn compute_mojofm(
    assigned: &[usize],
    declared_of: &[usize],
    num_a: usize,
    optimal_of: &[usize],
    num_b: usize,
) -> f64 {
    let mut b_tags_per_a = vec![Vec::new(); num_a];
    for &u in assigned {
        b_tags_per_a[declared_of[u]].push(optimal_of[u]);
    }
    let (majority_adj, sum_max_overlap) = build_majority_graph(&mut b_tags_per_a);
    let g = max_bipartite_matching(&majority_adj, num_b);

    let n = assigned.len();
    let mno = (n - sum_max_overlap) + (num_a - g);
    let max_mno = n - num_b;
    if max_mno == 0 {
        return if mno == 0 { 100.0 } else { 0.0 };
    }
    ((1.0 - mno as f64 / max_mno as f64) * 100.0).clamp(0.0, 100.0)
}

fn build_majority_graph(b_tags_per_a: &mut [Vec<usize>]) -> (Vec<Vec<usize>>, usize) {
    let mut majority_adj = Vec::with_capacity(b_tags_per_a.len());
    let mut sum_max_overlap = 0usize;
    for tags in b_tags_per_a {
        tags.sort_unstable();
        let (winners, max_overlap) = majority_tags_for_sorted(tags);
        sum_max_overlap += max_overlap;
        majority_adj.push(winners);
    }
    (majority_adj, sum_max_overlap)
}

fn majority_tags_for_sorted(sorted_tags: &[usize]) -> (Vec<usize>, usize) {
    let mut winners = Vec::new();
    let mut max_count = 0usize;
    let mut i = 0;
    while i < sorted_tags.len() {
        let tag = sorted_tags[i];
        let mut j = i + 1;
        while j < sorted_tags.len() && sorted_tags[j] == tag {
            j += 1;
        }
        let count = j - i;
        if count > max_count {
            max_count = count;
            winners.clear();
            winners.push(tag);
        } else if count == max_count {
            winners.push(tag);
        }
        i = j;
    }
    (winners, max_count)
}

/// Deterministic maximum bipartite matching (iterative Hopcroft-Karp with
/// per-vertex edge cursors).
fn max_bipartite_matching(adj: &[Vec<usize>], num_right: usize) -> usize {
    HopcroftKarp::new(adj, num_right).solve()
}

impl<'a> HopcroftKarp<'a> {
    fn new(adj: &'a [Vec<usize>], num_right: usize) -> Self {
        let num_left = adj.len();
        Self {
            adj,
            match_left: vec![NONE; num_left],
            match_right: vec![NONE; num_right],
            dist: vec![NONE; num_left],
            iter_pos: vec![0; num_left],
            queue: Vec::with_capacity(num_left),
            stack: Vec::new(),
        }
    }

    fn solve(&mut self) -> usize {
        let mut matched = 0usize;
        loop {
            let found_dist = self.bfs();
            if found_dist == NONE {
                break;
            }
            self.iter_pos.fill(0);
            for left in 0..self.adj.len() {
                if self.match_left[left] == NONE && self.dfs(left, found_dist) {
                    matched += 1;
                }
            }
        }
        matched
    }

    fn bfs(&mut self) -> usize {
        self.dist.fill(NONE);
        self.queue.clear();
        for (left, &matched_r) in self.match_left.iter().enumerate() {
            if matched_r == NONE {
                self.dist[left] = 0;
                self.queue.push(left);
            }
        }

        let mut found_dist = NONE;
        let mut head = 0usize;
        while head < self.queue.len() {
            let left = self.queue[head];
            head += 1;
            if self.dist[left] >= found_dist {
                break;
            }
            let next_dist = self.dist[left] + 1;
            for &right in &self.adj[left] {
                let paired = self.match_right[right];
                if paired == NONE {
                    found_dist = self.dist[left];
                    break;
                }
                if self.dist[paired] == NONE {
                    self.dist[paired] = next_dist;
                    self.queue.push(paired);
                }
            }
        }
        found_dist
    }

    fn dfs(&mut self, start_left: usize, found_dist: usize) -> bool {
        self.stack.clear();
        self.stack.push((start_left, NONE));

        while let Some(&(left, _)) = self.stack.last() {
            let idx = self.iter_pos[left];
            if idx >= self.adj[left].len() {
                self.dist[left] = NONE;
                self.stack.pop();
                continue;
            }
            self.iter_pos[left] = idx + 1;
            let right = self.adj[left][idx];
            let paired = self.match_right[right];
            if paired == NONE {
                self.augment_stack(right);
                return true;
            }
            if self.dist[left] < found_dist && self.dist[paired] == self.dist[left] + 1 {
                self.stack.push((paired, right));
            }
        }
        false
    }

    fn augment_stack(&mut self, mut free_right: usize) {
        while let Some((left, via_right)) = self.stack.pop() {
            self.match_left[left] = free_right;
            self.match_right[free_right] = left;
            self.dist[left] = NONE;
            free_right = via_right;
        }
    }
}
