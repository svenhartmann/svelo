//! Deterministic Leiden-refined Louvain modularity optimization (ADR 0034).
//!
//! Zero randomness, zero `HashMap` iteration order: nodes are canonically
//! indexed `0..N` by `node.name`, local-moving sweeps reuse pre-allocated
//! scratch buffers (`O(V + E)` per sweep), and deterministic BFS refinement
//! splits any internally disconnected community after each level.

use std::collections::VecDeque;

use crate::clustering::signals::{ClusteringConfig, MIN_MODULARITY_GAIN};

const NONE: usize = usize::MAX;

/// Raw clustering output indexed in canonical `node_names` order.
pub(crate) struct LouvainOutput {
    /// Clusters sorted by member count desc, then smallest canonical index asc.
    pub clusters: Vec<Vec<usize>>,
    /// Isolated nodes (degree 0 across all active signals), sorted asc.
    pub unassigned: Vec<usize>,
    pub modularity_q: f64,
    pub converged: bool,
    pub levels: usize,
    pub total_sweeps: usize,
    pub diagnostics: Vec<String>,
}

/// Weighted undirected graph at one contraction level.
pub(crate) struct LevelGraph {
    pub adj: Vec<Vec<(usize, f64)>>,
    pub self_weight: Vec<f64>,
    pub degree: Vec<f64>,
    pub min_orig: Vec<usize>,
}

/// Per-node constants reused across candidate communities in `best_target`.
struct NodeEvalContext {
    k_i: f64,
    k_i_old: f64,
    sigma_old_minus: f64,
    two_m: f64,
    inv_m: f64,
    gamma: f64,
}

/// Pre-allocated per-level mutable state for zero-allocation local-moving sweeps.
struct LevelState {
    comm: Vec<usize>,
    comm_tot: Vec<f64>,
    comm_min: Vec<usize>,
    head: Vec<usize>,
    prev: Vec<usize>,
    next: Vec<usize>,
    scratch_w: Vec<f64>,
    touched: Vec<usize>,
}

impl LevelState {
    fn new(level: &LevelGraph) -> Self {
        let k = level.adj.len();
        Self {
            comm: (0..k).collect(),
            comm_tot: level.degree.clone(),
            comm_min: level.min_orig.clone(),
            head: (0..k).collect(),
            prev: vec![NONE; k],
            next: vec![NONE; k],
            scratch_w: vec![0.0; k],
            touched: Vec::with_capacity(16),
        }
    }

    fn local_move_sweep(&mut self, level: &LevelGraph, two_m: f64, gamma: f64) -> bool {
        let mut moved = false;
        for node in 0..level.adj.len() {
            for &(nbr, w) in &level.adj[node] {
                let c = self.comm[nbr];
                if self.scratch_w[c] == 0.0 {
                    self.touched.push(c);
                }
                self.scratch_w[c] += w;
            }
            if let Some(target) = self.best_target(node, level, two_m, gamma) {
                self.move_node(node, target, level.degree[node], &level.min_orig);
                moved = true;
            }
            for c in self.touched.drain(..) {
                self.scratch_w[c] = 0.0;
            }
        }
        moved
    }

    fn best_target(
        &self,
        node: usize,
        level: &LevelGraph,
        two_m: f64,
        gamma: f64,
    ) -> Option<usize> {
        let cur_c = self.comm[node];
        let k_i = level.degree[node];
        let ctx = NodeEvalContext {
            k_i,
            k_i_old: self.scratch_w[cur_c],
            sigma_old_minus: self.comm_tot[cur_c] - k_i,
            two_m,
            inv_m: 2.0 / two_m,
            gamma,
        };

        let mut max_delta = f64::NEG_INFINITY;
        for &cand in &self.touched {
            if cand != cur_c {
                max_delta = max_delta.max(self.delta_q(cand, &ctx));
            }
        }
        if max_delta <= MIN_MODULARITY_GAIN {
            return None;
        }
        let mut best_c = NONE;
        for &cand in &self.touched {
            if cand == cur_c {
                continue;
            }
            if max_delta - self.delta_q(cand, &ctx) <= MIN_MODULARITY_GAIN
                && (best_c == NONE || self.comm_min[cand] < self.comm_min[best_c])
            {
                best_c = cand;
            }
        }
        (best_c != NONE).then_some(best_c)
    }

    fn delta_q(&self, cand: usize, ctx: &NodeEvalContext) -> f64 {
        let w_cand = self.scratch_w[cand];
        let diff_tot = self.comm_tot[cand] - ctx.sigma_old_minus;
        ctx.inv_m * ((w_cand - ctx.k_i_old) - ctx.gamma * ctx.k_i * diff_tot / ctx.two_m)
    }

    fn move_node(&mut self, node: usize, target: usize, k_i: f64, min_orig: &[usize]) {
        let old_c = self.comm[node];
        self.detach(node, old_c);
        self.attach(node, target);
        self.comm[node] = target;
        self.comm_tot[old_c] -= k_i;
        self.comm_tot[target] += k_i;
        if min_orig[node] < self.comm_min[target] {
            self.comm_min[target] = min_orig[node];
        }
        if self.comm_min[old_c] == min_orig[node] {
            self.recompute_min(old_c, min_orig);
        }
    }

    fn detach(&mut self, node: usize, c: usize) {
        let p = self.prev[node];
        let n = self.next[node];
        if p == NONE {
            self.head[c] = n;
        } else {
            self.next[p] = n;
        }
        if n != NONE {
            self.prev[n] = p;
        }
        self.prev[node] = NONE;
        self.next[node] = NONE;
    }

    fn attach(&mut self, node: usize, c: usize) {
        let old_head = self.head[c];
        self.next[node] = old_head;
        self.prev[node] = NONE;
        if old_head != NONE {
            self.prev[old_head] = node;
        }
        self.head[c] = node;
    }

    fn recompute_min(&mut self, c: usize, min_orig: &[usize]) {
        let mut best = NONE;
        let mut cur = self.head[c];
        while cur != NONE {
            if min_orig[cur] < best {
                best = min_orig[cur];
            }
            cur = self.next[cur];
        }
        self.comm_min[c] = best;
    }
}

/// Run deterministic Leiden-refined Louvain on the canonically indexed graph.
pub(crate) fn run_louvain(
    n: usize,
    adj: &[Vec<(usize, f64)>],
    config: &ClusteringConfig,
) -> LouvainOutput {
    let mut active = Vec::new();
    let mut unassigned = Vec::new();
    for (idx, nbrs) in adj.iter().enumerate().take(n) {
        if nbrs.is_empty() {
            unassigned.push(idx);
        } else {
            active.push(idx);
        }
    }
    if active.is_empty() {
        return empty_output(unassigned);
    }
    let (base_level, two_m) = build_initial_level(&active, adj);
    if two_m <= 0.0 {
        return empty_output((0..n).collect());
    }
    let (membership, converged, levels, total_sweeps, diagnostics) =
        optimize_hierarchy(&base_level, two_m, config);
    let modularity_q = compute_modularity(&base_level, &membership, two_m, config.resolution);
    let clusters = finalize_clusters(&active, &membership);
    LouvainOutput {
        clusters,
        unassigned,
        modularity_q,
        converged,
        levels,
        total_sweeps,
        diagnostics,
    }
}

fn empty_output(unassigned: Vec<usize>) -> LouvainOutput {
    let mut diagnostics = Vec::new();
    if !unassigned.is_empty() {
        diagnostics.push(format!(
            "{} isolated node(s) had zero coupling across active signals and were placed in unassigned_nodes.",
            unassigned.len()
        ));
    }
    LouvainOutput {
        clusters: Vec::new(),
        unassigned,
        modularity_q: 0.0,
        converged: true,
        levels: 0,
        total_sweeps: 0,
        diagnostics,
    }
}

fn optimize_hierarchy(
    base_level: &LevelGraph,
    two_m: f64,
    config: &ClusteringConfig,
) -> (Vec<usize>, bool, usize, usize, Vec<String>) {
    let mut orig_to_cur: Vec<usize> = (0..base_level.adj.len()).collect();
    let mut current = clone_level(base_level);
    let mut converged = true;
    let mut levels = 0usize;
    let mut total_sweeps = 0usize;
    let mut diagnostics = Vec::new();

    for level_idx in 0..config.max_levels {
        levels = level_idx + 1;
        let k = current.adj.len();
        let mut state = LevelState::new(&current);
        let mut level_converged = false;
        for _ in 0..config.max_local_sweeps {
            total_sweeps += 1;
            if !state.local_move_sweep(&current, two_m, config.resolution) {
                level_converged = true;
                break;
            }
        }
        if !level_converged {
            converged = false;
            diagnostics.push(format!(
                "Level {} reached MAX_LOCAL_SWEEPS ({}); stopping local moves.",
                levels, config.max_local_sweeps
            ));
        }
        let (refined, num_comms) = refine_connected(&current, &state.comm);
        if num_comms == k {
            break;
        }
        for slot in &mut orig_to_cur {
            *slot = refined[*slot];
        }
        if num_comms <= 1 {
            break;
        }
        if level_idx + 1 == config.max_levels {
            converged = false;
            diagnostics.push(format!(
                "Hierarchy reached MAX_LEVELS ({}); stopping contraction.",
                config.max_levels
            ));
            break;
        }
        current = contract_level(&current, &refined, num_comms);
    }
    (orig_to_cur, converged, levels, total_sweeps, diagnostics)
}

fn build_initial_level(active: &[usize], adj: &[Vec<(usize, f64)>]) -> (LevelGraph, f64) {
    let mut remap = vec![NONE; adj.len()];
    for (pos, &orig) in active.iter().enumerate() {
        remap[orig] = pos;
    }
    let k = active.len();
    let mut level_adj = vec![Vec::new(); k];
    let mut degree = vec![0.0; k];
    let mut two_m = 0.0;
    for (pos, &orig) in active.iter().enumerate() {
        let mut deg = 0.0;
        let list = &mut level_adj[pos];
        list.reserve(adj[orig].len());
        for &(nbr_orig, w) in &adj[orig] {
            let nbr_pos = remap[nbr_orig];
            if nbr_pos != NONE && nbr_pos != pos && w > 0.0 {
                list.push((nbr_pos, w));
                deg += w;
            }
        }
        degree[pos] = deg;
        two_m += deg;
    }
    let level = LevelGraph {
        adj: level_adj,
        self_weight: vec![0.0; k],
        degree,
        min_orig: (0..k).collect(),
    };
    (level, two_m)
}

fn clone_level(level: &LevelGraph) -> LevelGraph {
    LevelGraph {
        adj: level.adj.clone(),
        self_weight: level.self_weight.clone(),
        degree: level.degree.clone(),
        min_orig: level.min_orig.clone(),
    }
}

/// Deterministic BFS refinement: splits any internally disconnected community
/// into connected components, preserving strictly ascending `min_orig` order.
pub(crate) fn refine_connected(level: &LevelGraph, comm: &[usize]) -> (Vec<usize>, usize) {
    let k = level.adj.len();
    let mut refined = vec![NONE; k];
    let mut queue = VecDeque::new();
    let mut next_id = 0usize;

    for start in 0..k {
        if refined[start] != NONE {
            continue;
        }
        let target_comm = comm[start];
        refined[start] = next_id;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            for &(v, _) in &level.adj[u] {
                if refined[v] == NONE && comm[v] == target_comm {
                    refined[v] = next_id;
                    queue.push_back(v);
                }
            }
        }
        next_id += 1;
    }
    (refined, next_id)
}

fn contract_level(level: &LevelGraph, refined: &[usize], num_comms: usize) -> LevelGraph {
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); num_comms];
    let mut new_min = vec![NONE; num_comms];
    for (u, &c) in refined.iter().enumerate() {
        members[c].push(u);
        if level.min_orig[u] < new_min[c] {
            new_min[c] = level.min_orig[u];
        }
    }
    let mut new_adj = vec![Vec::new(); num_comms];
    let mut new_self = vec![0.0; num_comms];
    let mut new_degree = vec![0.0; num_comms];
    let mut acc = vec![0.0; num_comms];
    let mut touched = Vec::new();

    for cu in 0..num_comms {
        for &u in &members[cu] {
            new_self[cu] += level.self_weight[u];
            new_degree[cu] += level.degree[u];
            accumulate_super_edges(
                &level.adj[u],
                refined,
                cu,
                &mut new_self[cu],
                &mut acc,
                &mut touched,
            );
        }
        touched.sort_unstable();
        new_adj[cu] = touched
            .drain(..)
            .map(|cv| {
                let w = acc[cv];
                acc[cv] = 0.0;
                (cv, w)
            })
            .collect();
    }
    LevelGraph {
        adj: new_adj,
        self_weight: new_self,
        degree: new_degree,
        min_orig: new_min,
    }
}

fn accumulate_super_edges(
    neighbors: &[(usize, f64)],
    refined: &[usize],
    cu: usize,
    self_weight: &mut f64,
    acc: &mut [f64],
    touched: &mut Vec<usize>,
) {
    for &(v, w) in neighbors {
        let cv = refined[v];
        if cv == cu {
            *self_weight += w;
        } else {
            if acc[cv] == 0.0 {
                touched.push(cv);
            }
            acc[cv] += w;
        }
    }
}

fn compute_modularity(level: &LevelGraph, membership: &[usize], two_m: f64, gamma: f64) -> f64 {
    if two_m <= 0.0 || membership.is_empty() {
        return 0.0;
    }
    let num_comms = membership.iter().copied().max().map_or(0, |m| m + 1);
    let mut sigma_in = vec![0.0; num_comms];
    let mut sigma_tot = vec![0.0; num_comms];
    for u in 0..level.adj.len() {
        let cu = membership[u];
        sigma_tot[cu] += level.degree[u];
        sigma_in[cu] += level.self_weight[u];
        for &(v, w) in &level.adj[u] {
            if membership[v] == cu {
                sigma_in[cu] += w;
            }
        }
    }
    let mut q = 0.0;
    for c in 0..num_comms {
        if sigma_tot[c] > 0.0 {
            let frac_in = sigma_in[c] / two_m;
            let frac_tot = sigma_tot[c] / two_m;
            q += frac_in - gamma * frac_tot * frac_tot;
        }
    }
    q
}

fn finalize_clusters(active: &[usize], membership: &[usize]) -> Vec<Vec<usize>> {
    let num_comms = membership.iter().copied().max().map_or(0, |m| m + 1);
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); num_comms];
    for (pos, &c) in membership.iter().enumerate() {
        groups[c].push(active[pos]);
    }
    groups.retain(|g| !g.is_empty());
    for g in &mut groups {
        g.sort_unstable();
    }
    groups.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a[0].cmp(&b[0])));
    groups
}
