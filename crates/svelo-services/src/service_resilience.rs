//! Static resilience analyzer over Kubernetes manifests and `ServiceTopology`.
//!
//! Reads manifests through `svelo_flow_common::project_files::read_manifest`
//! (no symlinks, bounded file size) and guards libyaml with `too_many_flow_bytes`.
//! All graph and manifest passes run in bounded linear time `O(V + E)` / `O(bytes)`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;
use svelo_core::yaml_limit::too_many_flow_bytes;
use svelo_core::{
    AccessMode, Excludes, QualitySubAttribute, ServiceDependencyKind, ServiceTopology, Severity,
};
use svelo_flow_common::project_files::read_manifest;
use svelo_flow_common::support::relative;

/// Maximum number of findings retained in a single [`ResilienceReport`].
pub const MAX_FINDINGS: usize = 500;

const MAX_WALK_ENTRIES: usize = 50_000;
const MAX_MANIFEST_BYTES_TOTAL: usize = 32_000_000;
const MAX_DOCS_PER_FILE: usize = 2_000;
const MAX_LIST_ITEMS: usize = 2_000;
const MAX_CHAIN_PREVIEW: usize = 6;
const MAX_WRITERS_PREVIEW: usize = 8;
const MIN_SYNC_CHAIN_LEN: usize = 3;

/// One static resilience finding with deterministic identity and ISO 25010 sub-attribute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResilienceFinding {
    pub id: String,
    pub rule: String,
    pub severity: Severity,
    pub service_or_file: String,
    pub message: String,
    pub sub_attribute: QualitySubAttribute,
}

impl Ord for ResilienceFinding {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.severity,
            &self.rule,
            &self.service_or_file,
            &self.id,
            self.sub_attribute,
            &self.message,
        )
            .cmp(&(
                other.severity,
                &other.rule,
                &other.service_or_file,
                &other.id,
                other.sub_attribute,
                &other.message,
            ))
    }
}

impl PartialOrd for ResilienceFinding {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Deterministic, bounded output of [`analyze_resilience`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResilienceReport {
    pub findings: Vec<ResilienceFinding>,
    pub truncated_findings: usize,
    pub diagnostics: Vec<String>,
}

/// Bounded max-heap keeping the smallest [`MAX_FINDINGS`] findings in `O(MAX_FINDINGS)` memory.
struct FindingCollector {
    heap: BinaryHeap<ResilienceFinding>,
    truncated: usize,
}

impl FindingCollector {
    fn new() -> Self {
        Self {
            heap: BinaryHeap::with_capacity(MAX_FINDINGS.min(64)),
            truncated: 0,
        }
    }

    fn push(&mut self, finding: ResilienceFinding) {
        if self.heap.len() < MAX_FINDINGS {
            self.heap.push(finding);
            return;
        }
        self.truncated += 1;
        if let Some(largest) = self.heap.peek()
            && finding < *largest
        {
            self.heap.pop();
            self.heap.push(finding);
        }
    }

    fn finish(self, diagnostics: &mut Vec<String>) -> (Vec<ResilienceFinding>, usize) {
        let findings = self.heap.into_sorted_vec();
        if self.truncated > 0 {
            diagnostics.push(format!(
                "Resilience findings capped at {MAX_FINDINGS}; {} additional findings omitted.",
                self.truncated
            ));
        }
        (findings, self.truncated)
    }
}

/// Analyze Kubernetes manifests below `root` and the static `ServiceTopology` for
/// deterministic resilience risks.
#[tracing::instrument(skip_all)]
pub fn analyze_resilience(
    root: &Path,
    topology: &ServiceTopology,
    excludes: &Excludes,
) -> ResilienceReport {
    let mut collector = FindingCollector::new();
    let mut diagnostics = Vec::new();

    scan_manifests(root, excludes, &mut collector, &mut diagnostics);
    SyncGraph::from_topology(topology).emit_findings(&mut collector);
    check_shared_fate_datastores(topology, &mut collector);

    diagnostics.sort();
    let (findings, truncated_findings) = collector.finish(&mut diagnostics);
    ResilienceReport {
        findings,
        truncated_findings,
        diagnostics,
    }
}

fn scan_manifests(
    root: &Path,
    excludes: &Excludes,
    collector: &mut FindingCollector,
    diagnostics: &mut Vec<String>,
) {
    let mut total_bytes = 0usize;
    for (idx, entry_result) in walk_manifests(root, excludes).enumerate() {
        if idx >= MAX_WALK_ENTRIES {
            diagnostics.push("Resilience manifest walk entry limit reached.".to_string());
            break;
        }
        let Ok(entry) = entry_result else {
            diagnostics.push("Resilience manifest walk encountered an unreadable entry.".into());
            continue;
        };
        if entry.depth() == 0 {
            continue;
        }
        let rel = relative(root, entry.path());
        if entry.file_type().is_some_and(|t| t.is_symlink()) {
            diagnostics.push(format!(
                "{rel}: refused symlink (symlinks are never followed)"
            ));
            continue;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) || !is_yaml_path(entry.path()) {
            continue;
        }
        let Ok(rel_path) = entry.path().strip_prefix(root) else {
            continue;
        };
        if total_bytes >= MAX_MANIFEST_BYTES_TOTAL {
            diagnostics.push(format!(
                "{rel}: resilience manifest byte budget reached; remaining manifests skipped"
            ));
            break;
        }
        total_bytes = total_bytes.saturating_add(inspect_manifest_file(
            root,
            rel_path,
            &rel,
            collector,
            diagnostics,
        ));
    }
}

fn walk_manifests(root: &Path, excludes: &Excludes) -> ignore::Walk {
    let scope_root = root.to_path_buf();
    let excludes = excludes.clone();
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .require_git(false)
        .git_global(false)
        .max_depth(Some(64))
        .sort_by_file_name(Ord::cmp)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            if is_vcs_or_build_dir(&name) {
                return false;
            }
            let rel = relative(&scope_root, entry.path());
            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            !excludes.is_match(&rel, is_dir)
        })
        .build()
}

fn inspect_manifest_file(
    root: &Path,
    rel_path: &Path,
    rel: &str,
    collector: &mut FindingCollector,
    diagnostics: &mut Vec<String>,
) -> usize {
    if rel_path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        diagnostics.push(format!("{rel}: skipped non-normal manifest path"));
        return 0;
    }
    let Ok(text) = read_manifest(root, rel_path) else {
        diagnostics.push(format!(
            "{rel}: manifest could not be read within safe file and size limits"
        ));
        return 0;
    };
    if too_many_flow_bytes(&text) {
        diagnostics.push(format!(
            "{rel}: manifest skipped because YAML flow-collection limit was exceeded"
        ));
        return text.len();
    }
    let mut seen_workloads = HashMap::new();
    for doc in serde_yaml_ng::Deserializer::from_str(&text).take(MAX_DOCS_PER_FILE) {
        match Value::deserialize(doc) {
            Ok(value) => inspect_yaml_doc(rel, &value, &mut seen_workloads, collector),
            Err(_) => {
                diagnostics.push(format!(
                    "{rel}: malformed or unrendered YAML manifest skipped"
                ));
                break;
            }
        }
    }
    text.len()
}

fn inspect_yaml_doc(
    file: &str,
    doc: &Value,
    seen_workloads: &mut HashMap<(String, String), usize>,
    collector: &mut FindingCollector,
) {
    let Some(kind) = doc.get("kind").and_then(Value::as_str) else {
        return;
    };
    if kind == "Secret" {
        return;
    }
    if kind == "List"
        && let Some(items) = doc.get("items").and_then(Value::as_sequence)
    {
        for item in items.iter().take(MAX_LIST_ITEMS) {
            if item.get("kind").and_then(Value::as_str) != Some("List") {
                inspect_workload_doc(file, item, seen_workloads, collector);
            }
        }
        return;
    }
    inspect_workload_doc(file, doc, seen_workloads, collector);
}

fn inspect_workload_doc(
    file: &str,
    doc: &Value,
    seen_workloads: &mut HashMap<(String, String), usize>,
    collector: &mut FindingCollector,
) {
    let Some(kind) = doc.get("kind").and_then(Value::as_str) else {
        return;
    };
    let is_replicated = matches!(kind, "Deployment" | "StatefulSet");
    let containers = match kind {
        "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet" | "ReplicationController" => doc
            .get("spec")
            .and_then(|s| s.get("template"))
            .and_then(|t| t.get("spec"))
            .and_then(|s| s.get("containers"))
            .and_then(Value::as_sequence),
        "Pod" => doc
            .get("spec")
            .and_then(|s| s.get("containers"))
            .and_then(Value::as_sequence),
        _ => return,
    };

    let raw_name = doc
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("unnamed");
    let count = seen_workloads
        .entry((kind.to_string(), raw_name.to_string()))
        .and_modify(|n| *n += 1)
        .or_insert(0);
    let workload = if *count == 0 {
        raw_name.to_string()
    } else {
        format!("{raw_name}#{count}")
    };

    if is_replicated
        && doc
            .get("spec")
            .and_then(|s| s.get("replicas"))
            .and_then(Value::as_u64)
            == Some(1)
    {
        collector.push(ResilienceFinding {
            id: format!("resilience-single-replica:{file}:{kind}:{workload}"),
            rule: "resilience-single-replica".to_string(),
            severity: Severity::Warning,
            service_or_file: file.to_string(),
            message: format!(
                "{kind} `{workload}` sets spec.replicas to 1 (single point of failure)"
            ),
            sub_attribute: QualitySubAttribute::Availability,
        });
    }

    if let Some(containers) = containers {
        inspect_containers(file, kind, &workload, containers, collector);
    }
}

fn inspect_containers(
    file: &str,
    kind: &str,
    workload: &str,
    containers: &[Value],
    collector: &mut FindingCollector,
) {
    let mut seen_containers: HashMap<String, usize> = HashMap::new();
    for (idx, container) in containers.iter().enumerate() {
        let raw_name = container
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty());
        let fallback;
        let base_name = match raw_name {
            Some(name) => name,
            None => {
                fallback = format!("container-{idx}");
                &fallback
            }
        };
        let cname = unique_name(&mut seen_containers, base_name);

        let has_readiness = container
            .get("readinessProbe")
            .is_some_and(Value::is_mapping);
        let has_liveness = container
            .get("livenessProbe")
            .is_some_and(Value::is_mapping);
        if !has_readiness && !has_liveness {
            collector.push(ResilienceFinding {
                id: format!("resilience-missing-probes:{file}:{kind}:{workload}:{cname}"),
                rule: "resilience-missing-probes".to_string(),
                severity: Severity::Warning,
                service_or_file: file.to_string(),
                message: format!(
                    "Container `{cname}` in {kind} `{workload}` defines neither readinessProbe nor livenessProbe"
                ),
                sub_attribute: QualitySubAttribute::Availability,
            });
        }

        if !has_resource_limit(container) {
            collector.push(ResilienceFinding {
                id: format!("resilience-missing-resource-limits:{file}:{kind}:{workload}:{cname}"),
                rule: "resilience-missing-resource-limits".to_string(),
                severity: Severity::Warning,
                service_or_file: file.to_string(),
                message: format!(
                    "Container `{cname}` in {kind} `{workload}` defines no resources.limits (cpu or memory)"
                ),
                sub_attribute: QualitySubAttribute::FaultTolerance,
            });
        }
    }
}

fn has_resource_limit(container: &Value) -> bool {
    let Some(limits) = container
        .get("resources")
        .and_then(|r| r.get("limits"))
        .and_then(Value::as_mapping)
    else {
        return false;
    };
    ["cpu", "memory"].iter().any(|key| {
        limits
            .get(Value::String((*key).to_string()))
            .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
    })
}

fn is_yaml_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
}

fn is_vcs_or_build_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".hg" | ".svn" | ".svelo" | ".archguard" | "target" | "node_modules"
    )
}

fn unique_name(counts: &mut HashMap<String, usize>, raw: &str) -> String {
    let count = counts
        .entry(raw.to_string())
        .and_modify(|n| *n += 1)
        .or_insert(0);
    if *count == 0 {
        raw.to_string()
    } else {
        format!("{raw}#{count}")
    }
}

/// Directed synchronous HTTP/gRPC call graph for `O(V + E)` SCC-safe chain detection.
struct SyncGraph {
    nodes: Vec<String>,
    adj: Vec<Vec<usize>>,
}

struct TarjanState {
    next_index: usize,
    indices: Vec<Option<usize>>,
    lowlink: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    comp_of: Vec<usize>,
    comps: Vec<Vec<usize>>,
}

impl TarjanState {
    fn new(n: usize) -> Self {
        Self {
            next_index: 0,
            indices: vec![None; n],
            lowlink: vec![0; n],
            on_stack: vec![false; n],
            stack: Vec::new(),
            comp_of: vec![usize::MAX; n],
            comps: Vec::new(),
        }
    }

    fn visit(&mut self, v: usize, call_stack: &mut Vec<(usize, usize)>) {
        self.indices[v] = Some(self.next_index);
        self.lowlink[v] = self.next_index;
        self.next_index += 1;
        self.stack.push(v);
        self.on_stack[v] = true;
        call_stack.push((v, 0));
    }

    fn finish_node(&mut self, v: usize, parent: Option<usize>) {
        if self.lowlink[v] == self.indices[v].unwrap_or(usize::MAX) {
            let cid = self.comps.len();
            let mut members = Vec::new();
            while let Some(w) = self.stack.pop() {
                self.on_stack[w] = false;
                self.comp_of[w] = cid;
                members.push(w);
                if w == v {
                    break;
                }
            }
            members.sort_unstable();
            self.comps.push(members);
        }
        if let Some(p) = parent {
            self.lowlink[p] = self.lowlink[p].min(self.lowlink[v]);
        }
    }
}

impl SyncGraph {
    fn from_topology(topology: &ServiceTopology) -> Self {
        let mut names = BTreeSet::new();
        for dep in &topology.dependencies {
            if matches!(
                dep.kind,
                ServiceDependencyKind::HttpCall | ServiceDependencyKind::GrpcCall
            ) && dep.from != dep.to
            {
                names.insert(dep.from.as_str());
                names.insert(dep.to.as_str());
            }
        }
        let nodes: Vec<String> = names.into_iter().map(str::to_owned).collect();
        let index_of: HashMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i))
            .collect();
        let mut adj = vec![Vec::new(); nodes.len()];
        for dep in &topology.dependencies {
            if matches!(
                dep.kind,
                ServiceDependencyKind::HttpCall | ServiceDependencyKind::GrpcCall
            ) && dep.from != dep.to
                && let (Some(&u), Some(&v)) = (
                    index_of.get(dep.from.as_str()),
                    index_of.get(dep.to.as_str()),
                )
            {
                adj[u].push(v);
            }
        }
        for neighbors in &mut adj {
            neighbors.sort_unstable();
            neighbors.dedup();
        }
        Self { nodes, adj }
    }

    /// Iterative Tarjan's SCC in `O(V + E)`. Emits SCCs in reverse topological order.
    fn tarjan_scc(&self) -> (Vec<Vec<usize>>, Vec<usize>) {
        let mut state = TarjanState::new(self.nodes.len());
        let mut call_stack = Vec::new();
        for start in 0..self.nodes.len() {
            if state.indices[start].is_some() {
                continue;
            }
            state.visit(start, &mut call_stack);
            while let Some(&(v, edge_idx)) = call_stack.last() {
                if edge_idx < self.adj[v].len() {
                    let w = self.adj[v][edge_idx];
                    call_stack.last_mut().expect("non-empty").1 += 1;
                    if state.indices[w].is_none() {
                        state.visit(w, &mut call_stack);
                    } else if state.on_stack[w] {
                        let idx_w = state.indices[w].expect("visited");
                        state.lowlink[v] = state.lowlink[v].min(idx_w);
                    }
                } else {
                    call_stack.pop();
                    let parent = call_stack.last().map(|&(p, _)| p);
                    state.finish_node(v, parent);
                }
            }
        }
        (state.comps, state.comp_of)
    }

    fn condensation_dag(
        &self,
        comps: &[Vec<usize>],
        comp_of: &[usize],
    ) -> (Vec<Vec<usize>>, Vec<usize>) {
        let n = comps.len();
        let mut dag_adj = vec![Vec::new(); n];
        let mut in_deg = vec![0usize; n];
        let mut last_seen = vec![usize::MAX; n];
        for (cu, members) in comps.iter().enumerate() {
            for &u in members {
                for &v in &self.adj[u] {
                    let cv = comp_of[v];
                    if cv != cu && last_seen[cv] != cu {
                        last_seen[cv] = cu;
                        dag_adj[cu].push(cv);
                        in_deg[cv] += 1;
                    }
                }
            }
        }
        (dag_adj, in_deg)
    }

    fn longest_chains(
        comps: &[Vec<usize>],
        dag_adj: &[Vec<usize>],
    ) -> (Vec<usize>, Vec<Option<usize>>) {
        let n = comps.len();
        let mut dp = vec![0usize; n];
        let mut best_next = vec![None; n];
        // Tarjan emits SCCs in reverse topological order: every successor `next < c`.
        for c in 0..n {
            let mut best_exit = 0usize;
            let mut chosen: Option<usize> = None;
            for &next in &dag_adj[c] {
                let cand = 1 + dp[next];
                let better = cand > best_exit
                    || (cand == best_exit
                        && chosen.is_some_and(|prev| comps[next][0] < comps[prev][0]));
                if better {
                    best_exit = cand;
                    chosen = Some(next);
                }
            }
            let k = comps[c].len();
            let chain = (k - 1) + best_exit;
            dp[c] = if k >= MIN_SYNC_CHAIN_LEN {
                chain.max(k)
            } else {
                chain
            };
            best_next[c] = chosen;
        }
        (dp, best_next)
    }

    fn preview_chain(
        &self,
        start: usize,
        comps: &[Vec<usize>],
        best_next: &[Option<usize>],
    ) -> String {
        let mut parts = Vec::with_capacity(MAX_CHAIN_PREVIEW + 1);
        let mut curr = Some(start);
        let mut steps = 0usize;
        while let Some(c) = curr {
            if steps >= MAX_CHAIN_PREVIEW {
                parts.push("...".to_string());
                break;
            }
            let head = &self.nodes[comps[c][0]];
            if comps[c].len() > 1 {
                parts.push(format!("{head} (cycle of {})", comps[c].len()));
            } else {
                parts.push(head.clone());
            }
            curr = best_next[c];
            steps += 1;
        }
        parts.join(" -> ")
    }

    fn emit_findings(&self, collector: &mut FindingCollector) {
        if self.nodes.is_empty() {
            return;
        }
        let (comps, comp_of) = self.tarjan_scc();
        let (dag_adj, in_deg) = self.condensation_dag(&comps, &comp_of);
        let (dp, best_next) = Self::longest_chains(&comps, &dag_adj);
        for (c, members) in comps.iter().enumerate() {
            if in_deg[c] != 0 || dp[c] < MIN_SYNC_CHAIN_LEN {
                continue;
            }
            let root_service = &self.nodes[members[0]];
            let preview = self.preview_chain(c, &comps, &best_next);
            collector.push(ResilienceFinding {
                id: format!("resilience-cascading-sync-chain:{root_service}"),
                rule: "resilience-cascading-sync-chain".to_string(),
                severity: Severity::Warning,
                service_or_file: root_service.clone(),
                message: format!(
                    "Synchronous HTTP/gRPC call chain of length {} starting at `{root_service}`: {preview}",
                    dp[c]
                ),
                sub_attribute: QualitySubAttribute::FaultTolerance,
            });
        }
    }
}

fn check_shared_fate_datastores(topology: &ServiceTopology, collector: &mut FindingCollector) {
    if topology.datastores.shared.is_empty() {
        return;
    }
    let table_writers = index_table_writers(&topology.datastores.accesses);
    let grouped = group_shared_writers(&topology.datastores.shared, &table_writers);

    let mut seen_ids = HashMap::new();
    for ((datastore, database), writers) in grouped {
        if writers.len() < 2 {
            continue;
        }
        let target = match database.as_deref() {
            Some(db) if db != datastore => format!("{datastore}:{db}"),
            _ => datastore.clone(),
        };
        let unique_target = unique_name(&mut seen_ids, &target);
        let preview = format_writers_preview(&writers);
        collector.push(ResilienceFinding {
            id: format!("resilience-shared-fate-datastore:{unique_target}"),
            rule: "resilience-shared-fate-datastore".to_string(),
            severity: Severity::Warning,
            service_or_file: datastore.clone(),
            message: format!(
                "Shared datastore `{datastore}` has {} writing services ({preview})",
                writers.len()
            ),
            sub_attribute: QualitySubAttribute::FaultTolerance,
        });
    }
}

fn index_table_writers(accesses: &[svelo_core::TableAccess]) -> HashMap<&str, HashSet<&str>> {
    let mut table_writers: HashMap<&str, HashSet<&str>> = HashMap::new();
    for access in accesses {
        if access.mode == AccessMode::Write {
            table_writers
                .entry(access.table.as_str())
                .or_default()
                .insert(access.service.as_str());
        }
    }
    table_writers
}

fn group_shared_writers<'a>(
    shared_stores: &'a [svelo_core::SharedDatastore],
    table_writers: &HashMap<&'a str, HashSet<&'a str>>,
) -> BTreeMap<(String, Option<String>), BTreeSet<&'a str>> {
    let mut grouped: BTreeMap<(String, Option<String>), BTreeSet<&'a str>> = BTreeMap::new();
    for shared in shared_stores {
        let entry = grouped
            .entry((shared.datastore.clone(), shared.database.clone()))
            .or_default();
        let explicit = shared
            .writers
            .iter()
            .flat_map(|tw| tw.services.iter().map(String::as_str));
        entry.extend(explicit);
        add_access_writers(shared, table_writers, entry);
    }
    grouped
}

fn add_access_writers<'a>(
    shared: &'a svelo_core::SharedDatastore,
    table_writers: &HashMap<&'a str, HashSet<&'a str>>,
    entry: &mut BTreeSet<&'a str>,
) {
    let shared_services: HashSet<&str> = shared.services.iter().map(String::as_str).collect();
    for table in &shared.tables {
        let Some(writers) = table_writers.get(table.as_str()) else {
            continue;
        };
        entry.extend(
            writers
                .iter()
                .copied()
                .filter(|w| shared_services.contains(w)),
        );
    }
}

fn format_writers_preview(writers: &BTreeSet<&str>) -> String {
    let shown: Vec<&str> = writers.iter().copied().take(MAX_WRITERS_PREVIEW).collect();
    let omitted = writers.len().saturating_sub(shown.len());
    let joined = shown.join(", ");
    if omitted > 0 {
        format!("{joined}, +{omitted} more")
    } else {
        joined
    }
}
