//! Port of the web viewer's `packageTreeConnectionsOrder`
//! (`viewer_tree_layout.js`): reorder whole sibling subtrees, never single
//! descendants across parents, so that tree links cross less and stay
//! short. The search is bounded and deterministic.

use std::collections::{BTreeMap, BTreeSet};

/// Dependencies evaluated at most; larger scopes use an evenly spaced
/// sample (the budget bounds work, not the links eventually drawn).
const SAMPLE: usize = 256;

/// Siblings per parent (`None` = the forest root), already in their
/// initial (alphabetical) order. Every listed node is visible.
pub type Children = BTreeMap<Option<usize>, Vec<usize>>;

/// The web's full "By dependencies" order: construction levels first,
/// then the bounded crossing search. `children` starts alphabetical;
/// `rank` is each node's alphabetical position (the web's `compareId`),
/// `parent` the visible parent of a node.
pub fn order(
    children: &mut Children,
    deps: &[(usize, usize)],
    rank: &BTreeMap<usize, usize>,
    parent: &BTreeMap<usize, usize>,
) {
    let alphabetical = children.clone();
    construction_order(children, deps, rank, parent);
    reduce_crossings(children, &alphabetical, deps, rank);
}

/// Branch path of `n` from its outermost visible ancestor down to `n`.
fn path(n: usize, parent: &BTreeMap<usize, usize>) -> Vec<usize> {
    let mut out = vec![n];
    let mut cur = n;
    while let Some(&p) = parent.get(&cur) {
        if out.contains(&p) {
            break;
        }
        out.push(p);
        cur = p;
    }
    out.reverse();
    out
}

/// Each dependency orders the two branches below its lowest common
/// ancestor (`a`, `b` under `parent`); nested pairs are skipped.
fn group_edges(
    deps: &[(usize, usize)],
    parent: &BTreeMap<usize, usize>,
) -> BTreeMap<Option<usize>, Vec<(usize, usize)>> {
    let mut out: BTreeMap<Option<usize>, Vec<(usize, usize)>> = BTreeMap::new();
    for &(from, to) in deps {
        let (pf, pt) = (path(from, parent), path(to, parent));
        let i = pf.iter().zip(&pt).take_while(|(a, b)| a == b).count();
        let (key, a, b) = if from == to {
            (parent.get(&from).copied(), from, from)
        } else if i == pf.len() || i == pt.len() {
            continue;
        } else {
            (if i > 0 { Some(pf[i - 1]) } else { None }, pf[i], pt[i])
        };
        out.entry(key).or_default().push((a, b));
    }
    out
}

/// Siblings in dependency construction order: strongly connected groups
/// ([`scc`]), dependents before their dependencies by longest path,
/// ties alphabetical — the web viewer's sibling order before searching
/// (also the Services tree's order, which skips the search).
pub(crate) fn construction_order(
    children: &mut Children,
    deps: &[(usize, usize)],
    rank: &BTreeMap<usize, usize>,
    parent: &BTreeMap<usize, usize>,
) {
    let edges = group_edges(deps, parent);
    for (key, siblings) in children.iter_mut() {
        let pairs = edges.get(key).map(Vec::as_slice).unwrap_or(&[]);
        *siblings = level_order(siblings, pairs, rank);
    }
}

/// Siblings in the web's dependency construction order.
fn level_order(
    siblings: &[usize],
    pairs: &[(usize, usize)],
    rank: &BTreeMap<usize, usize>,
) -> Vec<usize> {
    let pos: BTreeMap<usize, usize> = siblings.iter().enumerate().map(|(i, &s)| (s, i)).collect();
    let mut adjacent: BTreeMap<usize, BTreeSet<usize>> =
        siblings.iter().map(|&s| (s, BTreeSet::new())).collect();
    for &(a, b) in pairs {
        if pos.contains_key(&a) && pos.contains_key(&b) {
            adjacent.get_mut(&a).map(|s| s.insert(b));
        }
    }
    // The web finds the groups with an iterative Kosaraju (to spare the JS
    // stack); the order below depends only on the groups, not on the order
    // in which they are found.
    let local = adjacent
        .iter()
        .flat_map(|(a, bs)| bs.iter().map(|b| (pos[a], pos[b])));
    let groups: Vec<Vec<usize>> = scc(siblings.len(), local)
        .into_iter()
        .map(|c| {
            let mut g: Vec<usize> = c.into_iter().map(|i| siblings[i]).collect();
            g.sort_by_key(|n| rank[n]);
            g
        })
        .collect();
    let assigned: BTreeMap<usize, usize> = groups
        .iter()
        .enumerate()
        .flat_map(|(g, members)| members.iter().map(move |&m| (m, g)))
        .collect();
    let mut outgoing: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); groups.len()];
    let mut incoming = vec![0usize; groups.len()];
    for (&a, targets) in &adjacent {
        for b in targets {
            let (ga, gb) = (assigned[&a], assigned[b]);
            if ga != gb && outgoing[ga].insert(gb) {
                incoming[gb] += 1;
            }
        }
    }
    let first = |g: usize| rank[&groups[g][0]];
    let mut ready: Vec<usize> = (0..groups.len()).filter(|&g| incoming[g] == 0).collect();
    let mut ordered = Vec::new();
    while !ready.is_empty() {
        ready.sort_by_key(|&g| first(g));
        let g = ready.remove(0);
        ordered.push(g);
        for &next in &outgoing[g] {
            incoming[next] -= 1;
            if incoming[next] == 0 {
                ready.push(next);
            }
        }
    }
    let mut levels = vec![0usize; groups.len()];
    for &g in ordered.iter().rev() {
        for &next in &outgoing[g] {
            levels[g] = levels[g].max(levels[next] + 1);
        }
    }
    ordered.sort_by(|&a, &b| levels[b].cmp(&levels[a]).then(first(a).cmp(&first(b))));
    ordered
        .into_iter()
        .flat_map(|g| groups[g].clone())
        .collect()
}

/// Strongly connected components of a graph on the nodes `0..n`
/// (Kosaraju via `svelo-analysis`), in reverse topological order.
/// The one SCC helper of the crate: tree, matrix, architecture and calls
/// use it as well.
pub fn scc(n: usize, edges: impl IntoIterator<Item = (usize, usize)>) -> Vec<Vec<usize>> {
    svelo_engine::analysis::index_sccs(n, edges)
}

/// The bounded crossing search; keeps the alphabetical order instead
/// when that already scores better than the construction order.
fn reduce_crossings(
    children: &mut Children,
    alphabetical: &Children,
    deps: &[(usize, usize)],
    rank: &BTreeMap<usize, usize>,
) {
    if deps.is_empty() || !children.values().any(|s| s.len() > 1) {
        return;
    }
    let sample: Vec<(usize, usize)> = if deps.len() <= SAMPLE {
        deps.to_vec()
    } else {
        (0..SAMPLE).map(|i| deps[i * deps.len() / SAMPLE]).collect()
    };
    let mut scorer = Scorer::new(&sample, rank);
    let mut best = scorer.score(children);
    let alpha = scorer.score(alphabetical);
    if alpha < best {
        best = alpha;
        *children = alphabetical.clone();
    }
    let mut groups: Vec<Option<usize>> = children
        .iter()
        .filter(|(_, s)| s.len() > 1)
        .map(|(&p, _)| p)
        .collect();
    groups.sort_by_key(|p| rank[&children[p][0]]);
    let mut budget = (250_000 / rank.len().max(1)).clamp(32, 512);
    for _ in 0..4 {
        if budget == 0 {
            break;
        }
        let improved = pass(children, &groups, &mut scorer, &mut best, &mut budget);
        if !improved {
            break;
        }
    }
}

/// One improvement pass: try swapping siblings `gap` apart (gap < 9) and
/// keep a swap only when it lowers the score.
fn pass(
    children: &mut Children,
    groups: &[Option<usize>],
    scorer: &mut Scorer,
    best: &mut u64,
    budget: &mut usize,
) -> bool {
    let mut improved = false;
    for parent in groups {
        let len = children[parent].len();
        for gap in 1..len.min(9) {
            for i in 0..len - gap {
                if *budget == 0 {
                    return improved;
                }
                swap(children, parent, i, i + gap);
                let candidate = scorer.score(children);
                *budget -= 1;
                if candidate < *best {
                    *best = candidate;
                    improved = true;
                } else {
                    swap(children, parent, i, i + gap);
                }
            }
        }
    }
    improved
}

fn swap(children: &mut Children, parent: &Option<usize>, i: usize, j: usize) {
    if let Some(s) = children.get_mut(parent) {
        s.swap(i, j);
    }
}

/// Preorder of the forest under the current sibling orders.
pub fn preorder(children: &Children) -> Vec<usize> {
    let mut out = Vec::new();
    let mut pending: Vec<usize> = children
        .get(&None)
        .map(|r| r.iter().rev().copied().collect())
        .unwrap_or_default();
    while let Some(n) = pending.pop() {
        out.push(n);
        if let Some(c) = children.get(&Some(n)) {
            pending.extend(c.iter().rev().copied());
        }
    }
    out
}

struct Scorer {
    /// Endpoints of the sampled links, as node ids.
    endpoints: Vec<(usize, usize)>,
    scale: u64,
    /// Reusable scratch buffers to keep `score()` allocation-free across swaps.
    order: Vec<usize>,
    pending: Vec<usize>,
    position: Vec<usize>,
    spans: Vec<(usize, usize)>,
    bit: Vec<u32>,
}

impl Scorer {
    fn new(sample: &[(usize, usize)], rank: &BTreeMap<usize, usize>) -> Self {
        Scorer {
            endpoints: sample.to_vec(),
            scale: (rank.len() * sample.len() + 1) as u64,
            order: Vec::with_capacity(rank.len()),
            pending: Vec::with_capacity(rank.len()),
            position: Vec::new(),
            spans: Vec::with_capacity(sample.len()),
            bit: Vec::new(),
        }
    }

    /// Crossings dominate, total link length breaks ties.
    /// Counts strictly interlocking chords `prev_lo < lo < prev_hi < hi` in
    /// `O(E log V)` via a Fenwick tree instead of scanning all `O(E^2)` pairs.
    fn score(&mut self, children: &Children) -> u64 {
        self.fill_preorder(children);
        let max_id = self.order.iter().copied().max().map_or(0, |n| n + 1);
        if self.position.len() < max_id {
            self.position.resize(max_id, 0);
        }
        for (i, &n) in self.order.iter().enumerate() {
            self.position[n] = i;
        }
        self.spans.clear();
        let mut length = 0u64;
        for &(a, b) in &self.endpoints {
            let (x, y) = (self.position[a], self.position[b]);
            let (lo, hi) = (x.min(y), x.max(y));
            length += (hi - lo) as u64;
            if lo < hi {
                self.spans.push((lo, hi));
            }
        }
        let crossings = count_crossings_bit(&mut self.spans, self.order.len(), &mut self.bit);
        crossings * self.scale + length
    }

    fn fill_preorder(&mut self, children: &Children) {
        self.order.clear();
        self.pending.clear();
        if let Some(roots) = children.get(&None) {
            self.pending.extend(roots.iter().rev().copied());
        }
        while let Some(n) = self.pending.pop() {
            self.order.push(n);
            if let Some(c) = children.get(&Some(n)) {
                self.pending.extend(c.iter().rev().copied());
            }
        }
    }
}

/// Count unordered pairs of chords with strictly interlocking endpoints
/// `prev_lo < lo < prev_hi < hi` in `O(E log n)` time.
fn count_crossings_bit(spans: &mut [(usize, usize)], n: usize, bit: &mut Vec<u32>) -> u64 {
    if spans.len() < 2 || n < 4 {
        return 0;
    }
    spans.sort_unstable_by_key(|&(lo, hi)| (lo, hi));
    bit.clear();
    bit.resize(n + 1, 0);
    let mut crossings = 0u64;
    let mut i = 0;
    while i < spans.len() {
        let lo = spans[i].0;
        let mut j = i;
        while j < spans.len() && spans[j].0 == lo {
            let hi = spans[j].1;
            if hi > lo + 1 {
                crossings += u64::from(bit_sum(bit, hi) - bit_sum(bit, lo + 1));
            }
            j += 1;
        }
        for &(_, hi) in &spans[i..j] {
            bit_add(bit, hi + 1);
        }
        i = j;
    }
    crossings
}

fn bit_add(bit: &mut [u32], mut idx: usize) {
    while idx < bit.len() {
        bit[idx] += 1;
        idx += idx.isolate_lowest_one();
    }
}

fn bit_sum(bit: &[u32], mut idx: usize) -> u32 {
    let mut sum = 0u32;
    while idx > 0 {
        sum += bit[idx];
        idx -= idx.isolate_lowest_one();
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preorder_follows_sibling_lists() {
        let mut c = Children::new();
        c.insert(None, vec![0, 3]);
        c.insert(Some(0), vec![1, 2]);
        assert_eq!(preorder(&c), [0, 1, 2, 3]);
    }

    #[test]
    fn a_swap_that_removes_a_crossing_is_kept() {
        // Roots 0..4; links 0→2 and 1→3 cross; swapping 1 and 2 fixes it.
        let mut c = Children::new();
        c.insert(None, vec![0, 1, 2, 3]);
        let rank: BTreeMap<usize, usize> = (0..4).map(|i| (i, i)).collect();
        order(&mut c, &[(0, 2), (1, 3)], &rank, &BTreeMap::new());
        let p = preorder(&c);
        let pos = |n| p.iter().position(|&x| x == n).unwrap();
        let (a, b) = ((pos(0), pos(2)), (pos(1), pos(3)));
        let cross = |(lo, hi): (usize, usize), (olo, ohi): (usize, usize)| {
            let (lo, hi) = (lo.min(hi), lo.max(hi));
            let (olo, ohi) = (olo.min(ohi), olo.max(ohi));
            (lo < olo && olo < hi && hi < ohi) || (olo < lo && lo < ohi && ohi < hi)
        };
        assert!(!cross(a, b), "{p:?}");
    }

    #[test]
    fn a_long_dependency_chain_fits_a_worker_thread_stack() {
        // 50k files in a chain with one back link: one SCC. A recursive SCC
        // search needs one stack frame per link and overflows 2 MiB.
        let n = 50_000;
        let worker = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
        let sizes = worker
            .spawn(move || {
                let edges = (0..n - 1).map(|i| (i, i + 1)).chain([(n - 1, 0)]);
                scc(n, edges).iter().map(Vec::len).collect::<Vec<_>>()
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(sizes, [n]);
    }

    #[test]
    fn sccs_come_in_reverse_topological_order() {
        // 0 → {1,2} cycle → 3: the sink comes first, the source last.
        let order = scc(4, [(0, 1), (1, 2), (2, 1), (2, 3)]);
        let mut middle = order[1].clone();
        middle.sort_unstable();
        assert_eq!(
            (order[0].clone(), middle, order[2].clone()),
            (vec![3], vec![1, 2], vec![0])
        );
    }

    #[test]
    fn nothing_to_do_without_links() {
        let mut c = Children::new();
        c.insert(None, vec![2, 0, 1]);
        let rank: BTreeMap<usize, usize> = [(2, 0), (0, 1), (1, 2)].into_iter().collect();
        order(&mut c, &[], &rank, &BTreeMap::new());
        assert_eq!(c[&None], [2, 0, 1]);
    }

    #[test]
    fn bit_crossing_count_matches_brute_force_with_shared_endpoints() {
        let raw = vec![
            (0, 3),
            (0, 5),
            (1, 4),
            (1, 5),
            (2, 6),
            (2, 4),
            (3, 7),
            (4, 6),
            (0, 3),
            (2, 2),
        ];
        let mut brute = 0u64;
        for i in 0..raw.len() {
            for j in i + 1..raw.len() {
                let ((a, b), (c, d)) = (raw[i], raw[j]);
                if a != c && a != d && b != c && b != d {
                    let (lo, hi) = (a.min(b), a.max(b));
                    let (olo, ohi) = (c.min(d), c.max(d));
                    if (lo < olo && olo < hi && hi < ohi) || (olo < lo && lo < ohi && ohi < hi) {
                        brute += 1;
                    }
                }
            }
        }
        let mut spans: Vec<(usize, usize)> = raw
            .iter()
            .filter(|&&(a, b)| a != b)
            .map(|&(a, b)| (a.min(b), a.max(b)))
            .collect();
        let mut bit = Vec::new();
        assert_eq!(count_crossings_bit(&mut spans, 8, &mut bit), brute);
    }
}
