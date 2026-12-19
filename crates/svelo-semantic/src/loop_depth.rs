//! Interprocedural transitive loop-depth analysis over the static call graph (ADR 0035, R3).
//!
//! Condenses the directed project call graph into strongly connected components
//! (iterative Tarjan's algorithm) so recursive call cycles terminate
//! deterministically in `O(V + E)`, marks recursive loop cycles, and computes
//! each method's `transitive_loop_depth` along with its deepest witness
//! `call_chain`. Uninstrumented languages remain explicitly `unmeasured`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

use svelo_core::{
    CallAnalysis, CallClass, CallMethod, DEEP_ANALYSIS_SCHEMA_VERSION, LanguageLoopCoverage,
    LoopCallStep, LoopDepthReport, MethodTransitiveLoop,
};

const INSTRUMENTED_LANGUAGES: [&str; 7] = [
    "csharp",
    "go",
    "java",
    "javascript",
    "python",
    "rust",
    "typescript",
];

const STATIC_LIMITATION: &str = "Static loop-depth analysis tracks lexical loops and statically resolved project calls; dynamic dispatch, callbacks, reflection, and runtime iteration counts are not resolved.";

/// Compute interprocedural transitive loop nesting and language coverage from [`CallAnalysis`].
pub fn analyze_loop_depth(calls: &CallAnalysis) -> LoopDepthReport {
    let coverage = CoverageSummary::analyze(calls);
    let graph = LoopGraph::build(calls, &coverage.measured_langs);
    let mut methods = graph.compute_transitive();
    sort_methods(&mut methods);

    let nested_loop_hotspots: Vec<MethodTransitiveLoop> = methods
        .iter()
        .filter(|m| m.transitive_loop_depth >= 2 || m.in_recursive_loop_cycle)
        .cloned()
        .collect();

    LoopDepthReport {
        schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
        methods,
        nested_loop_hotspots,
        n_plus_one_candidates: Vec::new(),
        language_coverage: coverage.language_coverage,
        limitations: coverage.limitations,
    }
}

#[derive(Debug, Clone)]
struct CallEdge {
    to: usize,
    file: String,
    line: u32,
    loop_depth: u32,
}

#[derive(Debug, Clone)]
struct StepChoice {
    to: usize,
    file: String,
    line: u32,
    loop_depth: u32,
}

struct LoopGraph<'a> {
    methods: Vec<&'a CallMethod>,
    local_depths: Vec<u32>,
    edges: Vec<Vec<CallEdge>>,
}

struct TransitiveState {
    depth: Vec<u32>,
    next: Vec<Option<StepChoice>>,
    in_cycle: Vec<bool>,
}

impl<'a> LoopGraph<'a> {
    fn build(calls: &'a CallAnalysis, measured_langs: &HashSet<String>) -> Self {
        let class_langs = build_class_langs(&calls.classes);
        let local_map = build_local_depth_map(calls);
        let mut methods = Vec::new();
        let mut local_depths = Vec::new();
        let mut id_to_idx: HashMap<&'a str, usize> = HashMap::new();

        for method in &calls.methods {
            let lang = infer_method_language(method, &class_langs);
            if !measured_langs.contains(&lang) || id_to_idx.contains_key(method.id.as_str()) {
                continue;
            }
            let idx = methods.len();
            id_to_idx.insert(method.id.as_str(), idx);
            methods.push(method);
            local_depths.push(local_map.get(method.id.as_str()).copied().unwrap_or(0));
        }

        let edges = collect_project_edges(calls, &id_to_idx);
        Self {
            methods,
            local_depths,
            edges,
        }
    }

    fn compute_transitive(&self) -> Vec<MethodTransitiveLoop> {
        let n = self.methods.len();
        if n == 0 {
            return Vec::new();
        }
        let sccs = TarjanSccs::compute(&self.edges);
        let mut state = TransitiveState {
            depth: self.local_depths.clone(),
            next: vec![None; n],
            in_cycle: vec![false; n],
        };
        for cid in 0..sccs.components.len() {
            self.evaluate_scc(&sccs, cid, &mut state);
        }
        (0..n)
            .map(|idx| self.to_method_report(idx, &state))
            .collect()
    }

    fn evaluate_scc(&self, sccs: &TarjanSccs, cid: usize, state: &mut TransitiveState) {
        let comp = &sccs.components[cid];
        for &u in comp {
            self.relax_cross_scc_edges(u, cid, sccs, state);
        }
        let is_cyclic = comp.len() > 1
            || comp
                .iter()
                .any(|&u| self.edges[u].iter().any(|e| e.to == u));
        if !is_cyclic {
            return;
        }
        let has_cycle_loop = comp.iter().any(|&u| {
            self.local_depths[u] > 0
                || self.edges[u]
                    .iter()
                    .any(|e| sccs.comp_of[e.to] == cid && e.loop_depth > 0)
        });
        if has_cycle_loop {
            for &u in comp {
                state.in_cycle[u] = true;
            }
        }
        self.relax_cyclic_scc(sccs, cid, state);
    }

    fn relax_cross_scc_edges(
        &self,
        u: usize,
        cid: usize,
        sccs: &TarjanSccs,
        state: &mut TransitiveState,
    ) {
        for edge in &self.edges[u] {
            if sccs.comp_of[edge.to] == cid {
                continue;
            }
            let cand = edge.loop_depth.saturating_add(state.depth[edge.to]);
            self.consider_step(u, edge, cand, state);
        }
    }

    fn relax_cyclic_scc(&self, sccs: &TarjanSccs, cid: usize, state: &mut TransitiveState) {
        let comp = &sccs.components[cid];
        let rev_internal = build_internal_reverse(comp, &self.edges, &sccs.comp_of, cid);

        let initial_seeds: Vec<usize> = comp
            .iter()
            .copied()
            .filter(|&u| state.depth[u] > 0)
            .collect();
        if !initial_seeds.is_empty() {
            self.propagate_reverse_priority(&initial_seeds, &rev_internal, state, false);
        }

        let snapshot = state.depth.clone();
        let mut boosted = Vec::new();
        for &u in comp {
            let before = state.depth[u];
            for edge in &self.edges[u] {
                if sccs.comp_of[edge.to] != cid {
                    continue;
                }
                let cand = edge.loop_depth.saturating_add(snapshot[edge.to]);
                if edge.loop_depth > 0 {
                    self.consider_step(u, edge, cand, state);
                } else {
                    self.consider_step_strict(u, edge, cand, state);
                }
            }
            if state.depth[u] > before {
                boosted.push(u);
            }
        }
        if !boosted.is_empty() {
            self.propagate_reverse_priority(&boosted, &rev_internal, state, true);
        }
    }

    fn propagate_reverse_priority(
        &self,
        seeds: &[usize],
        rev_internal: &HashMap<usize, Vec<(usize, CallEdge)>>,
        state: &mut TransitiveState,
        zero_depth_only: bool,
    ) {
        let mut settled: HashSet<usize> = HashSet::new();
        let mut heap: BinaryHeap<(u32, Reverse<&str>, usize)> = BinaryHeap::new();
        for &seed in seeds {
            heap.push((
                state.depth[seed],
                Reverse(self.methods[seed].id.as_str()),
                seed,
            ));
        }
        while let Some((d_v, _, v)) = heap.pop() {
            if !settled.insert(v) {
                continue;
            }
            let Some(incoming) = rev_internal.get(&v) else {
                continue;
            };
            for (u, edge) in incoming {
                if settled.contains(u) || (zero_depth_only && edge.loop_depth > 0) {
                    continue;
                }
                let cand = edge.loop_depth.saturating_add(d_v);
                let updated = if zero_depth_only {
                    self.consider_step_strict(*u, edge, cand, state)
                } else {
                    self.consider_step(*u, edge, cand, state)
                };
                if updated {
                    heap.push((state.depth[*u], Reverse(self.methods[*u].id.as_str()), *u));
                }
            }
        }
    }

    fn consider_step_strict(
        &self,
        u: usize,
        edge: &CallEdge,
        cand: u32,
        state: &mut TransitiveState,
    ) -> bool {
        if cand <= state.depth[u] {
            return false;
        }
        state.depth[u] = cand;
        state.next[u] = Some(StepChoice {
            to: edge.to,
            file: edge.file.clone(),
            line: edge.line,
            loop_depth: edge.loop_depth,
        });
        true
    }

    fn consider_step(
        &self,
        u: usize,
        edge: &CallEdge,
        cand: u32,
        state: &mut TransitiveState,
    ) -> bool {
        let cur = state.depth[u];
        if cand < cur || (cand == cur && cand <= self.local_depths[u]) {
            return false;
        }
        let step = StepChoice {
            to: edge.to,
            file: edge.file.clone(),
            line: edge.line,
            loop_depth: edge.loop_depth,
        };
        if cand > cur || is_better_step(&step, state.next[u].as_ref(), &self.methods) {
            state.depth[u] = cand;
            state.next[u] = Some(step);
            return true;
        }
        false
    }

    fn to_method_report(&self, idx: usize, state: &TransitiveState) -> MethodTransitiveLoop {
        let method = self.methods[idx];
        MethodTransitiveLoop {
            method_id: method.id.clone(),
            class_id: method.class_id.clone(),
            name: method.name.clone(),
            file: normalize_path(&method.file),
            line: method.line,
            local_loop_depth: self.local_depths[idx],
            transitive_loop_depth: state.depth[idx],
            in_recursive_loop_cycle: state.in_cycle[idx],
            call_chain: self.build_chain(idx, &state.next),
        }
    }

    fn build_chain(&self, start: usize, next: &[Option<StepChoice>]) -> Vec<LoopCallStep> {
        let mut chain = Vec::new();
        let mut visited = HashSet::new();
        visited.insert(start);
        let mut curr = start;
        while let Some(step) = &next[curr] {
            chain.push(LoopCallStep {
                from_method: self.methods[curr].id.clone(),
                to_method: self.methods[step.to].id.clone(),
                file: step.file.clone(),
                line: step.line,
                loop_depth: step.loop_depth,
            });
            if !visited.insert(step.to) {
                break;
            }
            curr = step.to;
        }
        chain
    }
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
    fn compute(edges: &[Vec<CallEdge>]) -> Self {
        let n = edges.len();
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
                work.visit_from(start, edges);
            }
        }
        Self {
            components: work.components,
            comp_of: work.comp_of,
        }
    }
}

impl TarjanWork {
    fn visit_from(&mut self, start: usize, edges: &[Vec<CallEdge>]) {
        let mut frames: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some((u, pos)) = frames.last_mut() {
            let u = *u;
            if *pos == 0 && self.index[u] == u32::MAX {
                self.enter_node(u);
            }
            if *pos < edges[u].len() {
                let v = edges[u][*pos].to;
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

#[derive(Default)]
struct CoverageEntry {
    statuses: Vec<String>,
    diagnostics: Vec<String>,
    total_methods: u32,
    explicit_loop_methods: u32,
    call_loop_hits: u32,
}

impl CoverageEntry {
    fn into_coverage(
        self,
        language: String,
        fallback_status: &str,
        has_details: bool,
    ) -> LanguageLoopCoverage {
        if !is_instrumented(&language) {
            return unmeasured_coverage(
                format!("Lexical loop-depth extraction is not implemented for {language}."),
                language,
            );
        }
        let merged = self.effective_status(fallback_status);
        if merged == "unmeasured" || self.missing_loop_details(has_details) {
            return unmeasured_coverage(self.unmeasured_reason(&merged), language);
        }
        let all_explicit = self.explicit_loop_methods >= self.total_methods;
        let status = if merged == "ready" && all_explicit {
            "ready"
        } else {
            "partial"
        };
        let methods_analyzed = if self.explicit_loop_methods > 0 {
            self.explicit_loop_methods
        } else {
            self.total_methods
        };
        LanguageLoopCoverage {
            language,
            status: status.into(),
            measured: true,
            methods_analyzed,
            reason: measured_reason(status, all_explicit),
        }
    }

    fn effective_status(&self, fallback_status: &str) -> String {
        let has_loops = self.explicit_loop_methods > 0 || self.call_loop_hits > 0;
        if self.statuses.is_empty() && fallback_status == "not_applicable" && has_loops {
            "ready".into()
        } else {
            merge_statuses(&self.statuses, fallback_status)
        }
    }

    fn missing_loop_details(&self, has_details: bool) -> bool {
        let has_loops = self.explicit_loop_methods > 0 || self.call_loop_hits > 0;
        (self.total_methods > 0 && !has_loops) || (self.total_methods == 0 && !has_details)
    }

    fn unmeasured_reason(&self, merged: &str) -> String {
        if merged == "unmeasured" {
            self.diagnostics
                .first()
                .cloned()
                .unwrap_or_else(|| "Call analyzer unavailable for this language.".into())
        } else {
            "Loop-depth details are absent in this call analysis snapshot.".into()
        }
    }
}

fn unmeasured_coverage(reason: String, language: String) -> LanguageLoopCoverage {
    LanguageLoopCoverage {
        language,
        status: "unmeasured".into(),
        measured: false,
        methods_analyzed: 0,
        reason,
    }
}

fn measured_reason(status: &str, all_explicit: bool) -> String {
    if status == "ready" {
        String::new()
    } else if !all_explicit {
        "Loop-depth details cover only a subset of methods in this language; transitive loop depth may be incomplete."
            .into()
    } else {
        "Static call resolution is partial; transitive loop depth across unresolved calls may be incomplete."
            .into()
    }
}

struct CoverageSummary {
    measured_langs: HashSet<String>,
    language_coverage: Vec<LanguageLoopCoverage>,
    limitations: Vec<String>,
}

impl CoverageSummary {
    fn analyze(calls: &CallAnalysis) -> Self {
        let class_langs = build_class_langs(&calls.classes);
        let loop_methods: HashSet<&str> = calls
            .details
            .as_ref()
            .map(|d| {
                d.method_loops
                    .iter()
                    .map(|m| m.method_id.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let mut entries: BTreeMap<String, CoverageEntry> = BTreeMap::new();
        Self::seed_analyzers(calls, &mut entries);
        Self::count_methods(calls, &class_langs, &loop_methods, &mut entries);
        Self::count_call_loops(calls, &class_langs, &mut entries);
        Self::finish(calls, entries)
    }

    fn seed_analyzers(calls: &CallAnalysis, entries: &mut BTreeMap<String, CoverageEntry>) {
        for analyzer in &calls.analyzers {
            let entry = entries.entry(analyzer.language.clone()).or_default();
            entry.statuses.push(analyzer.status.clone());
            entry
                .diagnostics
                .extend(analyzer.diagnostics.iter().cloned());
        }
    }

    fn count_methods(
        calls: &CallAnalysis,
        class_langs: &HashMap<&str, String>,
        loop_methods: &HashSet<&str>,
        entries: &mut BTreeMap<String, CoverageEntry>,
    ) {
        let mut seen: HashSet<&str> = HashSet::new();
        for method in &calls.methods {
            if !seen.insert(method.id.as_str()) {
                continue;
            }
            let lang = infer_method_language(method, class_langs);
            let entry = entries.entry(lang).or_default();
            entry.total_methods += 1;
            if loop_methods.contains(method.id.as_str()) {
                entry.explicit_loop_methods += 1;
            }
        }
    }

    fn count_call_loops(
        calls: &CallAnalysis,
        class_langs: &HashMap<&str, String>,
        entries: &mut BTreeMap<String, CoverageEntry>,
    ) {
        let method_langs: HashMap<&str, String> = calls
            .methods
            .iter()
            .map(|m| (m.id.as_str(), infer_method_language(m, class_langs)))
            .collect();
        let Some(details) = &calls.details else {
            return;
        };
        for site in &details.call_loops {
            let lang = method_langs
                .get(site.from_method.as_str())
                .cloned()
                .unwrap_or_else(|| infer_lang_from_id_or_file(&site.from_method, &site.file));
            entries.entry(lang).or_default().call_loop_hits += 1;
        }
    }

    fn finish(calls: &CallAnalysis, entries: BTreeMap<String, CoverageEntry>) -> Self {
        let has_details = calls.details.is_some();
        let mut measured_langs = HashSet::new();
        let mut unmeasured_langs = Vec::new();
        let mut language_coverage = Vec::with_capacity(entries.len());

        for (lang, entry) in entries {
            let cov = entry.into_coverage(lang, &calls.status, has_details);
            if cov.measured {
                measured_langs.insert(cov.language.clone());
            } else {
                unmeasured_langs.push(cov.language.clone());
            }
            language_coverage.push(cov);
        }

        let mut limitations = vec![STATIC_LIMITATION.to_owned()];
        let unresolved = calls
            .calls
            .iter()
            .filter(|c| c.resolution == "unresolved")
            .count();
        if unresolved > 0 && !calls.calls.is_empty() {
            let pct = (unresolved as f64 * 100.0) / (calls.calls.len() as f64);
            limitations.push(format!(
                "{unresolved} of {} static call site(s) ({pct:.1}%) remained unresolved; transitive loop depth across those calls is unmeasured.",
                calls.calls.len()
            ));
        }
        if !unmeasured_langs.is_empty() {
            limitations.push(format!(
                "Loop-depth extraction was unmeasured for: {} (methods in these languages are omitted rather than reported as zero).",
                unmeasured_langs.join(", ")
            ));
        }
        Self {
            measured_langs,
            language_coverage,
            limitations,
        }
    }
}

fn build_class_langs(classes: &[CallClass]) -> HashMap<&str, String> {
    classes
        .iter()
        .map(|cls| {
            let lang = cls
                .language
                .as_deref()
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| infer_lang_from_id_or_file(&cls.id, &cls.file));
            (cls.id.as_str(), lang)
        })
        .collect()
}

fn build_local_depth_map(calls: &CallAnalysis) -> HashMap<&str, u32> {
    let mut map = HashMap::new();
    let Some(details) = &calls.details else {
        return map;
    };
    for entry in &details.method_loops {
        map.entry(entry.method_id.as_str())
            .and_modify(|d: &mut u32| *d = (*d).max(entry.max_loop_depth))
            .or_insert(entry.max_loop_depth);
    }
    map
}

type CallLoopMaps<'a> = (
    HashMap<(&'a str, &'a str, String, u32), u32>,
    HashMap<(&'a str, &'a str, u32), u32>,
);

fn build_call_loop_lookup(calls: &CallAnalysis) -> CallLoopMaps<'_> {
    let mut exact = HashMap::new();
    let mut by_line = HashMap::new();
    let Some(details) = &calls.details else {
        return (exact, by_line);
    };
    for site in &details.call_loops {
        let Some(to) = site.to_method.as_deref() else {
            continue;
        };
        let norm = normalize_path(&site.file);
        exact
            .entry((site.from_method.as_str(), to, norm, site.line))
            .and_modify(|d: &mut u32| *d = (*d).max(site.loop_depth))
            .or_insert(site.loop_depth);
        by_line
            .entry((site.from_method.as_str(), to, site.line))
            .and_modify(|d: &mut u32| *d = (*d).max(site.loop_depth))
            .or_insert(site.loop_depth);
    }
    (exact, by_line)
}

fn collect_project_edges(
    calls: &CallAnalysis,
    id_to_idx: &HashMap<&str, usize>,
) -> Vec<Vec<CallEdge>> {
    let (exact, by_line) = build_call_loop_lookup(calls);
    let mut best_edges: BTreeMap<(usize, usize), CallEdge> = BTreeMap::new();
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
        let depth = exact
            .get(&(from_id, to_id, norm_file.clone(), call.line))
            .or_else(|| by_line.get(&(from_id, to_id, call.line)))
            .copied()
            .unwrap_or(0);
        record_best_edge(&mut best_edges, u, v, norm_file, call.line, depth);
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
            record_best_edge(
                &mut best_edges,
                u,
                v,
                normalize_path(&site.file),
                site.line,
                site.loop_depth,
            );
        }
    }
    let mut adj = vec![Vec::new(); id_to_idx.len()];
    for ((u, _), edge) in best_edges {
        adj[u].push(edge);
    }
    adj
}

fn record_best_edge(
    best: &mut BTreeMap<(usize, usize), CallEdge>,
    u: usize,
    v: usize,
    file: String,
    line: u32,
    loop_depth: u32,
) {
    let cand = CallEdge {
        to: v,
        file,
        line,
        loop_depth,
    };
    best.entry((u, v))
        .and_modify(|cur| {
            let cand_key = (Reverse(cand.loop_depth), cand.file.as_str(), cand.line);
            let cur_key = (Reverse(cur.loop_depth), cur.file.as_str(), cur.line);
            if cand_key < cur_key {
                *cur = cand.clone();
            }
        })
        .or_insert(cand);
}

fn build_internal_reverse(
    comp: &[usize],
    edges: &[Vec<CallEdge>],
    comp_of: &[usize],
    cid: usize,
) -> HashMap<usize, Vec<(usize, CallEdge)>> {
    let mut rev: HashMap<usize, Vec<(usize, CallEdge)>> = HashMap::new();
    for &u in comp {
        for edge in &edges[u] {
            if comp_of[edge.to] == cid && edge.to != u {
                rev.entry(edge.to).or_default().push((u, edge.clone()));
            }
        }
    }
    for list in rev.values_mut() {
        list.sort_by(|a, b| {
            (Reverse(a.1.loop_depth), a.1.file.as_str(), a.1.line, a.0).cmp(&(
                Reverse(b.1.loop_depth),
                b.1.file.as_str(),
                b.1.line,
                b.0,
            ))
        });
    }
    rev
}

fn is_better_step(
    cand: &StepChoice,
    current: Option<&StepChoice>,
    methods: &[&CallMethod],
) -> bool {
    let Some(cur) = current else {
        return true;
    };
    let cand_key = (
        methods[cand.to].id.as_str(),
        cand.file.as_str(),
        cand.line,
        Reverse(cand.loop_depth),
    );
    let cur_key = (
        methods[cur.to].id.as_str(),
        cur.file.as_str(),
        cur.line,
        Reverse(cur.loop_depth),
    );
    cand_key < cur_key
}

fn sort_methods(methods: &mut [MethodTransitiveLoop]) {
    methods.sort_by(|a, b| {
        (
            Reverse(a.transitive_loop_depth),
            Reverse(a.local_loop_depth),
            a.method_id.as_str(),
        )
            .cmp(&(
                Reverse(b.transitive_loop_depth),
                Reverse(b.local_loop_depth),
                b.method_id.as_str(),
            ))
    });
}

fn is_instrumented(lang: &str) -> bool {
    INSTRUMENTED_LANGUAGES.contains(&lang)
}

fn infer_method_language(method: &CallMethod, class_langs: &HashMap<&str, String>) -> String {
    if let Some(lang) = class_langs.get(method.class_id.as_str()) {
        return lang.clone();
    }
    infer_lang_from_id_or_file(&method.id, &method.file)
}

fn infer_lang_from_id_or_file(id: &str, file: &str) -> String {
    const PREFIXES: [&str; 14] = [
        "java",
        "csharp",
        "typescript",
        "javascript",
        "python",
        "rust",
        "php",
        "go",
        "kotlin",
        "cpp",
        "swift",
        "ruby",
        "scala",
        "painless",
    ];
    const EXT_LANGS: &[(&str, &str)] = &[
        ("java", "java"),
        ("cs", "csharp"),
        ("ts", "typescript"),
        ("tsx", "typescript"),
        ("mts", "typescript"),
        ("cts", "typescript"),
        ("js", "javascript"),
        ("jsx", "javascript"),
        ("mjs", "javascript"),
        ("cjs", "javascript"),
        ("py", "python"),
        ("rs", "rust"),
        ("go", "go"),
        ("php", "php"),
        ("kt", "kotlin"),
        ("kts", "kotlin"),
        ("c", "cpp"),
        ("cc", "cpp"),
        ("cpp", "cpp"),
        ("cxx", "cpp"),
        ("h", "cpp"),
        ("hpp", "cpp"),
        ("swift", "swift"),
        ("rb", "ruby"),
        ("scala", "scala"),
        ("painless", "painless"),
    ];
    if let Some((prefix, rest)) = id.split_once(':')
        && !rest.starts_with(':')
        && PREFIXES.contains(&prefix)
    {
        return prefix.to_owned();
    }
    let ext = file
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    EXT_LANGS
        .iter()
        .find_map(|(k, v)| (*k == ext).then_some(*v))
        .unwrap_or("unknown")
        .to_owned()
}

fn merge_statuses(statuses: &[String], fallback: &str) -> String {
    let raw: Vec<&str> = if statuses.is_empty() {
        vec![fallback]
    } else {
        statuses.iter().map(String::as_str).collect()
    };
    if raw.iter().all(|s| *s == "ready") {
        "ready".into()
    } else if raw.iter().any(|s| matches!(*s, "ready" | "partial")) {
        "partial".into()
    } else {
        "unmeasured".into()
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_owned()
}
