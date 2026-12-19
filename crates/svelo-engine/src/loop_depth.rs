//! Engine orchestrator for interprocedural loop depth and static N+1 correlation (ADR 0035, R3).
//!
//! Combines `svelo_semantic::analyze_loop_depth` with static SQL table access
//! sites and HTTP/gRPC service calls from `svelo-services` to identify direct
//! and indirect static N+1 candidates backed by `file:line` call chains.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet, VecDeque};
use std::path::Path;

use svelo_core::{
    AccessMode, CallAnalysis, CallMethod, Config, LoopCallStep, LoopDepthReport, NPlusOneCandidate,
    NPlusOneKind, ServiceDependencyKind, ServiceEvidence, ServiceTopology, SveloError,
};
use svelo_extract::strip_root;

/// Analyze interprocedural loop depth and static N+1 candidates under `root`.
#[tracing::instrument(skip_all)]
pub fn analyze_loops_and_n_plus_one(
    root: &Path,
    config: &Config,
) -> Result<LoopDepthReport, SveloError> {
    let files = crate::pipeline::walk_files(root, config)?;
    let calls = svelo_semantic::analyze_calls_with_files(root, &files, config);
    let (file_graph, _, _) = crate::pipeline::build_graph_named(root, &files, config)?;
    let topology =
        svelo_services::analyze_services_with_config(root, &config.services, Some(&file_graph))?;
    let mut report = correlate_with_roots(&calls, &topology, &config.project.source_roots);
    if !topology.complete {
        report.limitations.push(
            "Service topology scan is incomplete; static N+1 candidates may be partial.".into(),
        );
    }
    Ok(report)
}

/// Analyze interprocedural loop depth and static N+1 candidates from precomputed
/// [`CallAnalysis`] and [`ServiceTopology`] without re-scanning the filesystem.
#[tracing::instrument(skip_all)]
pub fn analyze_loops_and_n_plus_one_with_inputs(
    calls: &CallAnalysis,
    topology: &ServiceTopology,
) -> LoopDepthReport {
    let defaults = Config::default().project.source_roots;
    correlate_with_roots(calls, topology, &defaults)
}

fn correlate_with_roots(
    calls: &CallAnalysis,
    topology: &ServiceTopology,
    source_roots: &[String],
) -> LoopDepthReport {
    let mut report = svelo_semantic::analyze_loop_depth(calls);
    let io_sites = collect_io_sites(topology);
    if report.methods.is_empty() || io_sites.is_empty() {
        return report;
    }
    let correlator = NPlusOneCorrelator::build(calls, &report, source_roots);
    report.n_plus_one_candidates = correlator.correlate(&io_sites);
    report
}

#[derive(Debug, Clone)]
struct IoSite {
    kind: NPlusOneKind,
    file: String,
    line: u32,
    target: String,
    label: String,
}

#[derive(Debug, Clone)]
struct MethodSpan {
    idx: usize,
    line: u32,
    end_line: Option<u32>,
}

struct MethodLocator {
    by_file: HashMap<String, Vec<MethodSpan>>,
    source_roots: Vec<String>,
    default_roots: Vec<String>,
}

impl MethodLocator {
    fn build(methods: &[&CallMethod], source_roots: &[String]) -> Self {
        let mut by_file: HashMap<String, Vec<MethodSpan>> = HashMap::new();
        for (idx, method) in methods.iter().enumerate() {
            let norm = normalize_path(&method.file);
            by_file.entry(norm).or_default().push(MethodSpan {
                idx,
                line: method.line,
                end_line: method.end_line,
            });
        }
        for spans in by_file.values_mut() {
            spans.sort_by(|a, b| {
                (
                    a.line,
                    Reverse(a.end_line.unwrap_or(u32::MAX)),
                    methods[a.idx].id.as_str(),
                )
                    .cmp(&(
                        b.line,
                        Reverse(b.end_line.unwrap_or(u32::MAX)),
                        methods[b.idx].id.as_str(),
                    ))
            });
        }
        Self {
            by_file,
            source_roots: source_roots.to_vec(),
            default_roots: Config::default().project.source_roots,
        }
    }

    fn locate(&self, file: &str, line: u32, methods: &[&CallMethod]) -> Option<usize> {
        let spans = self.resolve_file(file)?;
        if let Some(best) = self.match_bounded(spans, line, methods) {
            return Some(best);
        }
        self.match_unbounded(spans, line)
    }

    fn resolve_file(&self, file: &str) -> Option<&Vec<MethodSpan>> {
        let norm = normalize_path(file);
        if let Some(spans) = self.by_file.get(&norm) {
            return Some(spans);
        }
        let stripped = normalize_path(&strip_root(&norm, &self.source_roots));
        if stripped != norm
            && let Some(spans) = self.by_file.get(&stripped)
        {
            return Some(spans);
        }
        let stripped_def = normalize_path(&strip_root(&norm, &self.default_roots));
        if stripped_def != norm
            && let Some(spans) = self.by_file.get(&stripped_def)
        {
            return Some(spans);
        }
        let suffix_matches: Vec<&Vec<MethodSpan>> = self
            .by_file
            .iter()
            .filter(|(k, _)| path_suffix_match(&norm, k))
            .map(|(_, v)| v)
            .collect();
        (suffix_matches.len() == 1).then(|| suffix_matches[0])
    }

    fn match_bounded(
        &self,
        spans: &[MethodSpan],
        line: u32,
        methods: &[&CallMethod],
    ) -> Option<usize> {
        spans
            .iter()
            .filter_map(|span| {
                let end = span.end_line?;
                (span.line <= line && line <= end).then_some((
                    end.saturating_sub(span.line),
                    Reverse(span.line),
                    methods[span.idx].id.as_str(),
                    span.idx,
                ))
            })
            .min()
            .map(|(_, _, _, idx)| idx)
    }

    fn match_unbounded(&self, spans: &[MethodSpan], line: u32) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (pos, span) in spans.iter().enumerate() {
            if span.end_line.is_some() || span.line > line {
                continue;
            }
            let next_start = spans
                .iter()
                .skip(pos + 1)
                .find(|s| s.line > span.line)
                .map(|s| s.line);
            let upper = next_start.map_or(u32::MAX, |s| s.saturating_sub(1));
            if line <= upper {
                best = Some(span.idx);
            }
        }
        best
    }
}

struct DirectLoopIndex<'a> {
    exact_line: HashMap<(&'a str, u32), u32>,
    call_spans: HashMap<&'a str, Vec<(u32, u32, u32)>>,
}

impl<'a> DirectLoopIndex<'a> {
    fn build(calls: &'a CallAnalysis) -> Self {
        let mut exact_line: HashMap<(&'a str, u32), u32> = HashMap::new();
        if let Some(details) = &calls.details {
            for site in &details.call_loops {
                exact_line
                    .entry((site.from_method.as_str(), site.line))
                    .and_modify(|d| *d = (*d).max(site.loop_depth))
                    .or_insert(site.loop_depth);
            }
        }
        let mut call_spans: HashMap<&'a str, Vec<(u32, u32, u32)>> = HashMap::new();
        for call in &calls.calls {
            let Some(from_id) = call.from_method.as_deref() else {
                continue;
            };
            let span_lines = call.code.lines().count().saturating_sub(1) as u32;
            let end_line = call.line.saturating_add(span_lines);
            let depth = exact_line.get(&(from_id, call.line)).copied().unwrap_or(0);
            call_spans
                .entry(from_id)
                .or_default()
                .push((call.line, end_line, depth));
        }
        Self {
            exact_line,
            call_spans,
        }
    }

    fn direct_depth(&self, method_id: &str, line: u32, local_loop_depth: u32) -> u32 {
        if local_loop_depth == 0 {
            return 0;
        }
        if let Some(&depth) = self.exact_line.get(&(method_id, line))
            && depth > 0
        {
            return depth;
        }
        let Some(spans) = self.call_spans.get(method_id) else {
            return 0;
        };
        let mut best = 0u32;
        for &(start, end, depth) in spans {
            if start <= line && line <= end {
                best = best.max(depth);
            }
        }
        best
    }
}

#[derive(Debug, Clone)]
struct GraphEdge {
    from: usize,
    to: usize,
    file: String,
    line: u32,
    loop_depth: u32,
}

struct ReachTable {
    reachable: Vec<usize>,
    dist: Vec<Option<u32>>,
    next: Vec<Option<GraphEdge>>,
}

struct TarjanSccs {
    components: Vec<Vec<usize>>,
    comp_of: Vec<usize>,
}

struct TarjanWork {
    index: Vec<u32>,
    lowlink: Vec<u32>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    next_index: u32,
    components: Vec<Vec<usize>>,
    comp_of: Vec<usize>,
}

impl TarjanSccs {
    fn compute(fwd: &[Vec<GraphEdge>]) -> Self {
        let n = fwd.len();
        let mut work = TarjanWork {
            index: vec![u32::MAX; n],
            lowlink: vec![0; n],
            on_stack: vec![false; n],
            stack: Vec::new(),
            next_index: 0,
            components: Vec::new(),
            comp_of: vec![0; n],
        };
        for start in 0..n {
            if work.index[start] == u32::MAX {
                work.visit_from(start, fwd);
            }
        }
        Self {
            components: work.components,
            comp_of: work.comp_of,
        }
    }
}

impl TarjanWork {
    fn visit_from(&mut self, start: usize, fwd: &[Vec<GraphEdge>]) {
        let mut frames: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some((u, pos)) = frames.last_mut() {
            let u = *u;
            if *pos == 0 && self.index[u] == u32::MAX {
                self.enter_node(u);
            }
            if *pos < fwd[u].len() {
                let v = fwd[u][*pos].to;
                *pos += 1;
                if self.index[v] == u32::MAX {
                    frames.push((v, 0));
                } else if self.on_stack[v] {
                    self.lowlink[u] = self.lowlink[u].min(self.index[v]);
                }
            } else {
                frames.pop();
                if self.lowlink[u] == self.index[u] {
                    self.pop_component(u);
                }
                if let Some(&(parent, _)) = frames.last() {
                    self.lowlink[parent] = self.lowlink[parent].min(self.lowlink[u]);
                }
            }
        }
    }

    fn enter_node(&mut self, u: usize) {
        self.index[u] = self.next_index;
        self.lowlink[u] = self.next_index;
        self.next_index += 1;
        self.stack.push(u);
        self.on_stack[u] = true;
    }

    fn pop_component(&mut self, root: usize) {
        let cid = self.components.len();
        let mut comp = Vec::new();
        while let Some(w) = self.stack.pop() {
            self.on_stack[w] = false;
            self.comp_of[w] = cid;
            comp.push(w);
            if w == root {
                break;
            }
        }
        self.components.push(comp);
    }
}

struct NPlusOneCorrelator<'a> {
    methods: Vec<&'a CallMethod>,
    local_depths: Vec<u32>,
    locator: MethodLocator,
    direct: DirectLoopIndex<'a>,
    fwd: Vec<Vec<GraphEdge>>,
    rev: Vec<Vec<GraphEdge>>,
    sccs: TarjanSccs,
}

impl<'a> NPlusOneCorrelator<'a> {
    fn build(calls: &'a CallAnalysis, report: &LoopDepthReport, source_roots: &[String]) -> Self {
        let local_by_id: HashMap<&str, u32> = report
            .methods
            .iter()
            .map(|m| (m.method_id.as_str(), m.local_loop_depth))
            .collect();
        let mut methods = Vec::new();
        let mut local_depths = Vec::new();
        let mut id_to_idx: HashMap<&'a str, usize> = HashMap::new();
        for method in &calls.methods {
            let Some(&local) = local_by_id.get(method.id.as_str()) else {
                continue;
            };
            if id_to_idx.contains_key(method.id.as_str()) {
                continue;
            }
            id_to_idx.insert(method.id.as_str(), methods.len());
            methods.push(method);
            local_depths.push(local);
        }
        let locator = MethodLocator::build(&methods, source_roots);
        let direct = DirectLoopIndex::build(calls);
        let (fwd, rev) = build_directed_edges(calls, &id_to_idx);
        let sccs = TarjanSccs::compute(&fwd);
        Self {
            methods,
            local_depths,
            locator,
            direct,
            fwd,
            rev,
            sccs,
        }
    }

    fn correlate(&self, io_sites: &[IoSite]) -> Vec<NPlusOneCandidate> {
        let mut by_target: BTreeMap<usize, Vec<&IoSite>> = BTreeMap::new();
        for site in io_sites {
            if let Some(target_idx) = self.locator.locate(&site.file, site.line, &self.methods) {
                by_target.entry(target_idx).or_default().push(site);
            }
        }
        let mut candidates = Vec::new();
        for (target_idx, sites) in by_target {
            let reach = self.reach_to_target(target_idx);
            for site in sites {
                self.emit_for_site(target_idx, site, &reach, &mut candidates);
            }
        }
        dedup_and_sort_candidates(candidates)
    }

    fn emit_for_site(
        &self,
        target_idx: usize,
        site: &IoSite,
        reach: &ReachTable,
        out: &mut Vec<NPlusOneCandidate>,
    ) {
        let target_m = self.methods[target_idx];
        let direct_depth =
            self.direct
                .direct_depth(&target_m.id, site.line, self.local_depths[target_idx]);
        if direct_depth >= 1 {
            out.push(NPlusOneCandidate {
                kind: site.kind,
                method_id: target_m.id.clone(),
                file: site.file.clone(),
                line: site.line,
                target: site.target.clone(),
                loop_depth: direct_depth,
                call_chain: Vec::new(),
                reason: format!(
                    "Direct {} inside loop (depth {direct_depth}) in `{}`.",
                    site.label, target_m.name
                ),
            });
        } else if let Some((depth, chain)) = self.best_loop_chain(target_idx, target_idx, reach) {
            out.push(NPlusOneCandidate {
                kind: site.kind,
                method_id: target_m.id.clone(),
                file: site.file.clone(),
                line: site.line,
                target: site.target.clone(),
                loop_depth: depth,
                call_chain: chain,
                reason: format!(
                    "Recursive loop in `{}` re-enters {} at {}:{} (depth {depth}).",
                    target_m.name, site.label, site.file, site.line
                ),
            });
        }
        self.emit_indirect_for_site(target_idx, direct_depth, site, reach, out);
    }

    fn emit_indirect_for_site(
        &self,
        target_idx: usize,
        direct_depth: u32,
        site: &IoSite,
        reach: &ReachTable,
        out: &mut Vec<NPlusOneCandidate>,
    ) {
        let target_m = self.methods[target_idx];
        for &caller_idx in &reach.reachable {
            if caller_idx == target_idx {
                continue;
            }
            let Some((chain_depth, chain)) = self.best_loop_chain(caller_idx, target_idx, reach)
            else {
                continue;
            };
            let total_depth = chain_depth.saturating_add(direct_depth);
            let caller_m = self.methods[caller_idx];
            out.push(NPlusOneCandidate {
                kind: site.kind,
                method_id: caller_m.id.clone(),
                file: site.file.clone(),
                line: site.line,
                target: site.target.clone(),
                loop_depth: total_depth,
                call_chain: chain,
                reason: format!(
                    "Indirect {} in `{}` ({}:{}) reached from loop in `{}` (depth {total_depth}).",
                    site.label, target_m.name, site.file, site.line, caller_m.name
                ),
            });
        }
    }

    fn best_loop_chain(
        &self,
        caller: usize,
        target: usize,
        reach: &ReachTable,
    ) -> Option<(u32, Vec<LoopCallStep>)> {
        let mut best_depth = 0u32;
        let mut best_edge: Option<&GraphEdge> = None;
        for edge in &self.fwd[caller] {
            if edge.loop_depth == 0 {
                continue;
            }
            let Some(tail_depth) = reach.dist[edge.to] else {
                continue;
            };
            let cand = edge.loop_depth.saturating_add(tail_depth);
            let better = best_edge.is_none()
                || cand > best_depth
                || (cand == best_depth
                    && edge_key(edge, &self.methods) < edge_key(best_edge.unwrap(), &self.methods));
            if better {
                best_depth = cand;
                best_edge = Some(edge);
            }
        }
        let first = best_edge?;
        let mut chain = vec![self.to_step(first)];
        chain.extend(self.follow_path(first.to, target, &reach.next));
        Some((best_depth, chain))
    }

    fn follow_path(
        &self,
        start: usize,
        target: usize,
        next: &[Option<GraphEdge>],
    ) -> Vec<LoopCallStep> {
        let mut steps = Vec::new();
        let mut curr = start;
        let mut seen = HashSet::new();
        while curr != target && seen.insert(curr) {
            let Some(edge) = &next[curr] else {
                break;
            };
            steps.push(self.to_step(edge));
            curr = edge.to;
        }
        steps
    }

    fn to_step(&self, edge: &GraphEdge) -> LoopCallStep {
        LoopCallStep {
            from_method: self.methods[edge.from].id.clone(),
            to_method: self.methods[edge.to].id.clone(),
            file: edge.file.clone(),
            line: edge.line,
            loop_depth: edge.loop_depth,
        }
    }

    fn reach_to_target(&self, target: usize) -> ReachTable {
        let n = self.methods.len();
        let (reachable, active_sccs) = self.collect_ancestors(target);
        let mut dist = vec![None; n];
        let mut next: Vec<Option<GraphEdge>> = vec![None; n];
        let target_cid = self.sccs.comp_of[target];
        dist[target] = Some(0);
        self.propagate_scc_internal(target_cid, &[target], &mut dist, &mut next);

        for cid in (target_cid + 1)..self.sccs.components.len() {
            if !active_sccs.contains(&cid) {
                continue;
            }
            let seeds = self.relax_scc_cross_edges(cid, &mut dist, &mut next);
            if self.sccs.components[cid].len() > 1 && !seeds.is_empty() {
                self.propagate_scc_internal(cid, &seeds, &mut dist, &mut next);
            }
        }
        ReachTable {
            reachable,
            dist,
            next,
        }
    }

    fn collect_ancestors(&self, target: usize) -> (Vec<usize>, HashSet<usize>) {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        let mut reachable = Vec::new();
        let mut active_sccs = HashSet::new();
        seen.insert(target);
        queue.push_back(target);
        while let Some(v) = queue.pop_front() {
            reachable.push(v);
            active_sccs.insert(self.sccs.comp_of[v]);
            for edge in &self.rev[v] {
                if seen.insert(edge.from) {
                    queue.push_back(edge.from);
                }
            }
        }
        (reachable, active_sccs)
    }

    fn relax_scc_cross_edges(
        &self,
        cid: usize,
        dist: &mut [Option<u32>],
        next: &mut [Option<GraphEdge>],
    ) -> Vec<usize> {
        let mut seeds = Vec::new();
        for &u in &self.sccs.components[cid] {
            for edge in &self.fwd[u] {
                if self.sccs.comp_of[edge.to] == cid {
                    continue;
                }
                let Some(d_v) = dist[edge.to] else {
                    continue;
                };
                let cand = edge.loop_depth.saturating_add(d_v);
                if update_reach(u, edge, cand, dist, next, &self.methods) {
                    seeds.push(u);
                }
            }
        }
        seeds.sort_by(|&a, &b| {
            (Reverse(dist[a].unwrap_or(0)), self.methods[a].id.as_str())
                .cmp(&(Reverse(dist[b].unwrap_or(0)), self.methods[b].id.as_str()))
        });
        seeds.dedup();
        seeds
    }

    fn propagate_scc_internal(
        &self,
        cid: usize,
        seeds: &[usize],
        dist: &mut [Option<u32>],
        next: &mut [Option<GraphEdge>],
    ) {
        let mut settled: HashSet<usize> = HashSet::new();
        let mut heap: BinaryHeap<(u32, Reverse<&str>, usize)> = BinaryHeap::new();
        for &seed in seeds {
            if let Some(d) = dist[seed] {
                heap.push((d, Reverse(self.methods[seed].id.as_str()), seed));
            }
        }
        while let Some((d_v, _, v)) = heap.pop() {
            if !settled.insert(v) {
                continue;
            }
            let mut incoming: Vec<&GraphEdge> = self.rev[v]
                .iter()
                .filter(|e| self.sccs.comp_of[e.from] == cid && e.from != v)
                .collect();
            incoming.sort_by(|a, b| {
                (Reverse(a.loop_depth), a.file.as_str(), a.line, a.from).cmp(&(
                    Reverse(b.loop_depth),
                    b.file.as_str(),
                    b.line,
                    b.from,
                ))
            });
            for edge in incoming {
                if settled.contains(&edge.from) {
                    continue;
                }
                let cand = edge.loop_depth.saturating_add(d_v);
                if update_reach(edge.from, edge, cand, dist, next, &self.methods) {
                    heap.push((
                        cand,
                        Reverse(self.methods[edge.from].id.as_str()),
                        edge.from,
                    ));
                }
            }
        }
    }
}

fn update_reach(
    u: usize,
    edge: &GraphEdge,
    cand: u32,
    dist: &mut [Option<u32>],
    next: &mut [Option<GraphEdge>],
    methods: &[&CallMethod],
) -> bool {
    let better = match dist[u] {
        None => true,
        Some(cur) if cand > cur => true,
        Some(cur) if cand == cur => next[u]
            .as_ref()
            .is_none_or(|cur_e| edge_key(edge, methods) < edge_key(cur_e, methods)),
        _ => false,
    };
    if better {
        dist[u] = Some(cand);
        next[u] = Some(edge.clone());
    }
    better
}

fn edge_key<'a>(edge: &'a GraphEdge, methods: &'a [&CallMethod]) -> (&'a str, &'a str, u32) {
    (methods[edge.to].id.as_str(), edge.file.as_str(), edge.line)
}

struct EdgeLookup<'a> {
    exact: HashMap<(&'a str, &'a str, String, u32), u32>,
    by_line: HashMap<(&'a str, &'a str, u32), u32>,
}

impl<'a> EdgeLookup<'a> {
    fn build(calls: &'a CallAnalysis) -> Self {
        let mut exact = HashMap::new();
        let mut by_line = HashMap::new();
        if let Some(details) = &calls.details {
            for site in &details.call_loops {
                let Some(to) = site.to_method.as_deref() else {
                    continue;
                };
                exact
                    .entry((
                        site.from_method.as_str(),
                        to,
                        normalize_path(&site.file),
                        site.line,
                    ))
                    .and_modify(|d: &mut u32| *d = (*d).max(site.loop_depth))
                    .or_insert(site.loop_depth);
                by_line
                    .entry((site.from_method.as_str(), to, site.line))
                    .and_modify(|d: &mut u32| *d = (*d).max(site.loop_depth))
                    .or_insert(site.loop_depth);
            }
        }
        Self { exact, by_line }
    }

    fn depth(&self, from: &str, to: &str, file: &str, line: u32) -> u32 {
        self.exact
            .get(&(from, to, file.to_owned(), line))
            .or_else(|| self.by_line.get(&(from, to, line)))
            .copied()
            .unwrap_or(0)
    }
}

fn build_directed_edges(
    calls: &CallAnalysis,
    id_to_idx: &HashMap<&str, usize>,
) -> (Vec<Vec<GraphEdge>>, Vec<Vec<GraphEdge>>) {
    let lookup = EdgeLookup::build(calls);
    let mut best: BTreeMap<(usize, usize), GraphEdge> = BTreeMap::new();
    for call in &calls.calls {
        if call.resolution != "project" {
            continue;
        }
        let (Some(from_id), Some(to_id)) = (call.from_method.as_deref(), call.to_method.as_deref())
        else {
            continue;
        };
        let (Some(&u), Some(&v)) = (id_to_idx.get(from_id), id_to_idx.get(to_id)) else {
            continue;
        };
        let norm_file = normalize_path(&call.file);
        let depth = lookup.depth(from_id, to_id, &norm_file, call.line);
        insert_best_edge(
            &mut best,
            GraphEdge {
                from: u,
                to: v,
                file: norm_file,
                line: call.line,
                loop_depth: depth,
            },
        );
    }
    if let Some(details) = &calls.details {
        for site in &details.call_loops {
            let Some(to_id) = site.to_method.as_deref() else {
                continue;
            };
            let (Some(&u), Some(&v)) = (
                id_to_idx.get(site.from_method.as_str()),
                id_to_idx.get(to_id),
            ) else {
                continue;
            };
            insert_best_edge(
                &mut best,
                GraphEdge {
                    from: u,
                    to: v,
                    file: normalize_path(&site.file),
                    line: site.line,
                    loop_depth: site.loop_depth,
                },
            );
        }
    }

    let n = id_to_idx.len();
    let mut fwd = vec![Vec::new(); n];
    let mut rev = vec![Vec::new(); n];
    for edge in best.into_values() {
        rev[edge.to].push(edge.clone());
        fwd[edge.from].push(edge);
    }
    (fwd, rev)
}

fn insert_best_edge(best: &mut BTreeMap<(usize, usize), GraphEdge>, cand: GraphEdge) {
    best.entry((cand.from, cand.to))
        .and_modify(|cur| {
            let ck = (Reverse(cand.loop_depth), cand.file.as_str(), cand.line);
            let cur_k = (Reverse(cur.loop_depth), cur.file.as_str(), cur.line);
            if ck < cur_k {
                *cur = cand.clone();
            }
        })
        .or_insert(cand);
}

fn collect_io_sites(topology: &ServiceTopology) -> Vec<IoSite> {
    let mut sites = Vec::new();
    for access in &topology.datastores.accesses {
        let target = match access.schema.as_deref() {
            Some(s) if !s.is_empty() => format!("{s}.{}", access.table),
            _ => access.table.clone(),
        };
        let mode = match access.mode {
            AccessMode::Read => "read",
            AccessMode::Write => "write",
        };
        let label = format!("SQL {mode} on `{target}`");
        push_evidence_sites(
            &mut sites,
            NPlusOneKind::Sql,
            &target,
            &label,
            &access.evidence,
        );
    }
    for dep in &topology.dependencies {
        if let Some((kind, proto)) = io_kind_for_dep(dep.kind) {
            let label = format!("{proto} call to `{}`", dep.to);
            push_evidence_sites(&mut sites, kind, &dep.to, &label, &dep.evidence);
        }
    }
    for sc in &topology.self_calls {
        if let Some((kind, proto)) = io_kind_for_dep(sc.kind) {
            let label = format!("{proto} self-call to `{}`", sc.service);
            push_evidence_sites(&mut sites, kind, &sc.service, &label, &sc.evidence);
        }
    }
    sites
}

fn push_evidence_sites(
    sites: &mut Vec<IoSite>,
    kind: NPlusOneKind,
    target: &str,
    label: &str,
    evidence: &[ServiceEvidence],
) {
    for ev in evidence {
        let Some(line) = ev.line else {
            continue;
        };
        if line == 0 || ev.file.is_empty() {
            continue;
        }
        sites.push(IoSite {
            kind,
            file: normalize_path(&ev.file),
            line,
            target: target.to_owned(),
            label: label.to_owned(),
        });
    }
}

fn io_kind_for_dep(kind: ServiceDependencyKind) -> Option<(NPlusOneKind, &'static str)> {
    match kind {
        ServiceDependencyKind::HttpCall => Some((NPlusOneKind::Http, "HTTP")),
        ServiceDependencyKind::GrpcCall => Some((NPlusOneKind::Grpc, "gRPC")),
        _ => None,
    }
}

fn dedup_and_sort_candidates(candidates: Vec<NPlusOneCandidate>) -> Vec<NPlusOneCandidate> {
    let mut best: BTreeMap<(NPlusOneKind, String, String, u32, String), NPlusOneCandidate> =
        BTreeMap::new();
    for cand in candidates {
        let key = (
            cand.kind,
            cand.method_id.clone(),
            cand.file.clone(),
            cand.line,
            cand.target.clone(),
        );
        best.entry(key)
            .and_modify(|cur| {
                if candidate_rank(&cand) < candidate_rank(cur) {
                    *cur = cand.clone();
                }
            })
            .or_insert(cand);
    }
    let mut out: Vec<NPlusOneCandidate> = best.into_values().collect();
    out.sort_by(|a, b| {
        (
            Reverse(a.loop_depth),
            a.kind,
            a.method_id.as_str(),
            a.target.as_str(),
            a.file.as_str(),
            a.line,
        )
            .cmp(&(
                Reverse(b.loop_depth),
                b.kind,
                b.method_id.as_str(),
                b.target.as_str(),
                b.file.as_str(),
                b.line,
            ))
    });
    out
}

fn candidate_rank(cand: &NPlusOneCandidate) -> (Reverse<u32>, usize, String) {
    let chain_key = cand
        .call_chain
        .iter()
        .map(|s| format!("{}->{}:{}:{}", s.from_method, s.to_method, s.file, s.line))
        .collect::<Vec<_>>()
        .join("|");
    (Reverse(cand.loop_depth), cand.call_chain.len(), chain_key)
}

fn path_suffix_match(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    long.ends_with(short)
        && long
            .as_bytes()
            .get(long.len().saturating_sub(short.len() + 1))
            == Some(&b'/')
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_owned()
}
