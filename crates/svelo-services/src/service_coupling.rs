//! Service self-call recording, `[services] module_mappings`, and
//! `[services] shared_libraries` call attribution (ADR 0035).

use roxmltree::Document;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use svelo_core::{
    CanonicalPath, Excludes, Graph, NodeKind, ServiceDependency, ServiceDependencyKind as Kind,
    ServiceEvidence, ServiceProject, ServiceSelfCall, ServiceTopology, ServicesConfig, SveloError,
};
use svelo_flow_common::project_files;
use svelo_flow_common::support::diagnostic;

/// Internal prefix marking calls discovered inside a non-deployed shared library
/// before attribution to its consuming services.
pub const SHARED_LIB_PREFIX: &str = "shared-lib:";

#[derive(Debug, Clone)]
struct MappingRule {
    pattern: String,
    matcher: Excludes,
    target: String,
    wildcards: usize,
    literal_len: usize,
}

#[derive(Debug, Clone)]
struct ServiceEntry {
    id: String,
    name: String,
    scope: String,
    build_context: Option<String>,
    project_name: Option<String>,
    project_path: Option<String>,
}

#[derive(Debug, Clone)]
struct ProjectEntry {
    name: String,
    path: String,
}

/// Extra Go source directory discovered from `[services]` config for `service_clients`.
#[derive(Debug, Clone)]
pub(crate) struct ExtraGoSource {
    pub(crate) dir: String,
    pub(crate) owner_id: String,
    pub(crate) is_shared_library: bool,
}

/// Deterministic resolver for `[services] shared_libraries` and `module_mappings`.
#[derive(Debug, Clone)]
pub struct ServiceMapper {
    shared_libraries: Vec<(String, Excludes)>,
    module_mappings: Vec<MappingRule>,
    services: Vec<ServiceEntry>,
    projects: Vec<ProjectEntry>,
}

impl ServiceMapper {
    /// Compile `[services]` globs against the discovered `topology`.
    pub fn new(topology: &ServiceTopology, config: &ServicesConfig) -> Result<Self, SveloError> {
        let mut shared_libraries = Vec::with_capacity(config.shared_libraries.len());
        for pattern in &config.shared_libraries {
            shared_libraries.push((pattern.clone(), compile_pattern(pattern)?));
        }
        let mut module_mappings = Vec::with_capacity(config.module_mappings.len());
        for (pattern, target) in &config.module_mappings {
            let trimmed = target.trim();
            if trimmed.is_empty() {
                return Err(SveloError::Config(format!(
                    "services.module_mappings[{pattern}] target must be non-empty"
                )));
            }
            let (wildcards, literal_len) = glob_specificity(pattern);
            module_mappings.push(MappingRule {
                pattern: pattern.clone(),
                matcher: compile_pattern(pattern)?,
                target: trimmed.to_string(),
                wildcards,
                literal_len,
            });
        }
        module_mappings.sort_by(|a, b| {
            a.wildcards
                .cmp(&b.wildcards)
                .then_with(|| b.literal_len.cmp(&a.literal_len))
                .then_with(|| a.pattern.cmp(&b.pattern))
        });
        let (services, projects) = Self::index_topology(topology);
        Ok(Self {
            shared_libraries,
            module_mappings,
            services,
            projects,
        })
    }

    fn index_topology(topology: &ServiceTopology) -> (Vec<ServiceEntry>, Vec<ProjectEntry>) {
        let project_by_id: BTreeMap<&str, &ServiceProject> = topology
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p))
            .collect();
        let services = topology
            .services
            .iter()
            .map(|s| {
                let project = s
                    .project
                    .as_deref()
                    .and_then(|id| project_by_id.get(id).copied());
                ServiceEntry {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    scope: service_scope(&s.id),
                    build_context: s.build_context.as_deref().map(normalize_path),
                    project_name: project.map(|p| p.name.clone()),
                    project_path: project.map(|p| normalize_path(&p.path)),
                }
            })
            .collect();
        let mut projects: Vec<ProjectEntry> = topology
            .projects
            .iter()
            .map(|p| ProjectEntry {
                name: p.name.clone(),
                path: normalize_path(&p.path),
            })
            .collect();
        projects.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.name.cmp(&b.name))
        });
        (services, projects)
    }

    /// True when neither `shared_libraries` nor `module_mappings` is configured.
    pub fn is_empty(&self) -> bool {
        self.shared_libraries.is_empty() && self.module_mappings.is_empty()
    }

    /// True when `candidate` (a service id, name, project, or root-relative path)
    /// matches any configured `shared_libraries` glob.
    pub fn is_shared_library(&self, candidate: &str) -> bool {
        if self.shared_libraries.is_empty() {
            return false;
        }
        if candidate.starts_with(SHARED_LIB_PREFIX) || self.matches_shared_raw(candidate) {
            return true;
        }
        if let Some(svc) = self.services.iter().find(|s| s.id == candidate) {
            return self.service_matches_shared(svc);
        }
        self.find_project_for_path(candidate)
            .is_some_and(|p| self.matches_shared_raw(&p.name) || self.matches_shared_raw(&p.path))
    }

    /// True when `project` matches any configured `shared_libraries` glob.
    pub fn is_shared_library_project(&self, project: &ServiceProject) -> bool {
        !self.shared_libraries.is_empty()
            && (self.matches_shared_raw(&project.name)
                || self.matches_shared_raw(&project.path)
                || self.matches_shared_raw(&project.id))
    }

    /// Sorted list of shared library keys discovered in `topology` matching config.
    pub fn matched_shared_libraries(&self, topology: &ServiceTopology) -> Vec<String> {
        let mut out = BTreeSet::new();
        for p in &topology.projects {
            if self.is_shared_library_project(p) {
                out.insert(normalize_path(&p.path));
            }
        }
        for s in &topology.services {
            if self.is_shared_library(&s.id) {
                let key = s
                    .build_context
                    .as_deref()
                    .map(normalize_path)
                    .unwrap_or_else(|| s.name.clone());
                out.insert(key);
            }
        }
        out.into_iter().collect()
    }

    /// Apply `[services] module_mappings` directly to a candidate name or path.
    pub fn map_module(&self, candidate: &str) -> Option<&str> {
        if self.module_mappings.is_empty() {
            return None;
        }
        let norm = normalize_path(candidate);
        self.module_mappings
            .iter()
            .find(|rule| matches_path_or_ancestors(&rule.matcher, &norm))
            .map(|rule| rule.target.as_str())
    }

    /// Map a manifest project via `module_mappings` onto a logical service id.
    /// Returns `None` when the project is a shared library or has no matching mapping.
    pub fn map_project(&self, project: &ServiceProject) -> Option<String> {
        if self.module_mappings.is_empty() || self.is_shared_library_project(project) {
            return None;
        }
        let target = self
            .map_module(&project.name)
            .or_else(|| self.map_module(&project.path))?;
        Some(self.resolve_target_service(target, None))
    }

    /// Map a service id via `module_mappings` if any of its names or paths match.
    pub fn resolve_service_id(&self, service_id: &str) -> String {
        if self.module_mappings.is_empty() {
            return service_id.to_string();
        }
        let Some(svc) = self.services.iter().find(|s| s.id == service_id) else {
            return match self.map_module(service_id) {
                Some(target) => self.resolve_target_service(target, None),
                None => service_id.to_string(),
            };
        };
        let mapped = self
            .map_module(&svc.name)
            .or_else(|| svc.project_name.as_deref().and_then(|n| self.map_module(n)))
            .or_else(|| {
                svc.build_context
                    .as_deref()
                    .and_then(|p| self.map_module(p))
            })
            .or_else(|| svc.project_path.as_deref().and_then(|p| self.map_module(p)))
            .or_else(|| self.map_module(&svc.id));
        match mapped {
            Some(target) => self.resolve_target_service(target, Some(&svc.scope)),
            None => service_id.to_string(),
        }
    }

    /// Resolve a logical service name (`"orders"`) to a canonical `Service.id` when unique.
    pub fn resolve_target_service(&self, logical: &str, scope_hint: Option<&str>) -> String {
        if let Some(exact) = self.services.iter().find(|s| s.id == logical) {
            return exact.id.clone();
        }
        if let Some(scope) = scope_hint
            && let Some(id) = self
                .unique_service_match(|s| s.scope == scope && s.name.eq_ignore_ascii_case(logical))
        {
            return id;
        }
        if let Some(id) = self.unique_service_match(|s| s.name.eq_ignore_ascii_case(logical)) {
            return id;
        }
        if let Some(id) = self.unique_service_match(|s| {
            s.project_name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(logical))
                || s.build_context
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(logical))
        }) {
            return id;
        }
        logical.to_string()
    }

    /// Map a root-relative source file path to its owning logical service id.
    /// Returns `None` for files belonging to configured `shared_libraries`.
    pub fn resolve_file_service(&self, rel_path: &str) -> Option<String> {
        let norm = normalize_path(rel_path);
        if self.is_shared_library(&norm) {
            return None;
        }
        if let Some(proj) = self.find_project_for_path(&norm)
            && let Some(target) = self
                .map_module(&proj.name)
                .or_else(|| self.map_module(&proj.path))
        {
            return Some(self.resolve_target_service(target, None));
        }
        if let Some(svc) = self.find_service_for_path(&norm) {
            return Some(self.resolve_service_id(&svc.id));
        }
        self.map_module(&norm)
            .map(|target| self.resolve_target_service(target, None))
    }

    /// Canonical shared-library key for a path or service id matching `shared_libraries`.
    pub fn shared_lib_key(&self, raw: &str) -> Option<String> {
        if let Some(rest) = raw.strip_prefix(SHARED_LIB_PREFIX) {
            return Some(normalize_path(rest));
        }
        if self.shared_libraries.is_empty() {
            return None;
        }
        if let Some(svc) = self.services.iter().find(|s| s.id == raw) {
            return self.service_matches_shared(svc).then(|| {
                svc.build_context
                    .clone()
                    .or_else(|| svc.project_path.clone())
                    .unwrap_or_else(|| svc.name.clone())
            });
        }
        let norm = normalize_path(raw);
        if let Some(proj) = self.find_project_for_path(&norm)
            && (self.matches_shared_raw(&proj.name) || self.matches_shared_raw(&proj.path))
        {
            return Some(proj.path.clone());
        }
        self.shortest_matching_ancestor(&norm)
    }

    /// Go source directories belonging to configured shared libraries or mapped projects.
    pub(crate) fn extra_go_sources(
        &self,
        report: &ServiceTopology,
        file_graph: Option<&Graph>,
        scanned: &BTreeSet<String>,
    ) -> Vec<ExtraGoSource> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut seen = scanned.clone();
        let mut out = Vec::new();
        for p in report.projects.iter().filter(|p| p.ecosystem == "go") {
            let dir = normalize_path(&p.path);
            if !seen.insert(dir.clone()) {
                continue;
            }
            if self.is_shared_library_project(p) {
                out.push(ExtraGoSource {
                    owner_id: shared_lib_marker(&dir),
                    dir,
                    is_shared_library: true,
                });
            } else if let Some(target) = self.map_project(p) {
                out.push(ExtraGoSource {
                    owner_id: target,
                    dir,
                    is_shared_library: false,
                });
            }
        }
        for node in file_graph
            .into_iter()
            .flat_map(|g| g.nodes.iter())
            .filter(|n| n.kind == NodeKind::File && n.name.ends_with(".go"))
        {
            if let Some(key) = self.shared_lib_key(&node.name)
                && seen.insert(key.clone())
            {
                out.push(ExtraGoSource {
                    owner_id: shared_lib_marker(&key),
                    dir: key,
                    is_shared_library: true,
                });
            }
        }
        out
    }

    fn matches_shared_raw(&self, raw: &str) -> bool {
        let norm = normalize_path(raw);
        self.shared_libraries
            .iter()
            .any(|(_, m)| matches_path_or_ancestors(m, &norm))
    }

    fn service_matches_shared(&self, svc: &ServiceEntry) -> bool {
        self.matches_shared_raw(&svc.name)
            || self.matches_shared_raw(&svc.id)
            || svc
                .build_context
                .as_deref()
                .is_some_and(|p| self.matches_shared_raw(p))
            || svc
                .project_name
                .as_deref()
                .is_some_and(|n| self.matches_shared_raw(n))
            || svc
                .project_path
                .as_deref()
                .is_some_and(|p| self.matches_shared_raw(p))
    }

    fn unique_service_match(&self, pred: impl Fn(&ServiceEntry) -> bool) -> Option<String> {
        let mut iter = self.services.iter().filter(|s| pred(s));
        let first = iter.next()?;
        iter.next().is_none().then(|| first.id.clone())
    }

    fn find_project_for_path(&self, raw: &str) -> Option<&ProjectEntry> {
        let norm = normalize_path(raw);
        self.projects
            .iter()
            .find(|p| path_in_dir(&norm, &p.path))
            .or_else(|| {
                self.projects.iter().find(|p| {
                    p.path
                        .strip_prefix("src/")
                        .is_some_and(|stripped| path_in_dir(&norm, stripped))
                })
            })
    }

    fn find_service_for_path(&self, norm: &str) -> Option<&ServiceEntry> {
        let mut best: Option<(usize, &ServiceEntry)> = None;
        for svc in &self.services {
            for base in [svc.build_context.as_deref(), svc.project_path.as_deref()]
                .into_iter()
                .flatten()
            {
                let matched = path_in_dir(norm, base)
                    || base
                        .strip_prefix("src/")
                        .is_some_and(|s| path_in_dir(norm, s));
                if matched && best.is_none_or(|(len, _)| base.len() > len) {
                    best = Some((base.len(), svc));
                }
            }
        }
        best.map(|(_, svc)| svc)
    }

    fn shortest_matching_ancestor(&self, norm: &str) -> Option<String> {
        let mut prefixes = Vec::new();
        let mut cur = norm;
        loop {
            prefixes.push(cur);
            match cur.rfind('/') {
                Some(idx) => cur = &cur[..idx],
                None => break,
            }
        }
        prefixes
            .into_iter()
            .rev()
            .find(|p| {
                self.shared_libraries
                    .iter()
                    .any(|(_, m)| m.is_match(p, true))
            })
            .map(str::to_string)
    }
}

struct ConsumerIndex {
    direct_consumers: BTreeMap<String, BTreeSet<String>>,
    lib_to_lib: BTreeMap<String, BTreeSet<String>>,
}

impl ConsumerIndex {
    fn build(
        root: &Path,
        report: &ServiceTopology,
        mapper: &ServiceMapper,
        file_graph: Option<&Graph>,
    ) -> Self {
        let mut index = Self {
            direct_consumers: BTreeMap::new(),
            lib_to_lib: BTreeMap::new(),
        };
        if let Some(graph) = file_graph {
            index.ingest_file_graph(graph, mapper);
        }
        index.ingest_project_references(root, report, mapper);
        index
    }

    fn ingest_file_graph(&mut self, graph: &Graph, mapper: &ServiceMapper) {
        let names: BTreeMap<u32, &str> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::File)
            .map(|n| (n.id.0, n.name.as_str()))
            .collect();
        for edge in &graph.edges {
            let Some(&to_name) = names.get(&edge.to.0) else {
                continue;
            };
            let Some(lib_key) = mapper.shared_lib_key(to_name) else {
                continue;
            };
            let from_candidates = [
                names.get(&edge.from.0).copied(),
                edge.refs.first().map(|r| r.file.as_str()),
            ];
            self.record_graph_importer(&lib_key, from_candidates, mapper);
        }
    }

    fn record_graph_importer(
        &mut self,
        lib_key: &str,
        candidates: [Option<&str>; 2],
        mapper: &ServiceMapper,
    ) {
        for candidate in candidates.into_iter().flatten() {
            if let Some(other_lib) = mapper.shared_lib_key(candidate) {
                if other_lib != lib_key {
                    self.lib_to_lib
                        .entry(lib_key.to_string())
                        .or_default()
                        .insert(other_lib);
                }
                return;
            }
            if let Some(service) = mapper.resolve_file_service(candidate) {
                self.direct_consumers
                    .entry(lib_key.to_string())
                    .or_default()
                    .insert(service);
                return;
            }
        }
    }

    fn ingest_project_references(
        &mut self,
        root: &Path,
        report: &ServiceTopology,
        mapper: &ServiceMapper,
    ) {
        let by_manifest: BTreeMap<String, &ServiceProject> = report
            .projects
            .iter()
            .map(|p| (normalize_path(&p.manifest), p))
            .collect();
        let by_path: BTreeMap<String, &ServiceProject> = report
            .projects
            .iter()
            .map(|p| (normalize_path(&p.path), p))
            .collect();
        let service_by_project: BTreeMap<&str, String> = report
            .services
            .iter()
            .filter_map(|s| {
                s.project
                    .as_deref()
                    .map(|pid| (pid, mapper.resolve_service_id(&s.id)))
            })
            .collect();

        for project in &report.projects {
            let targets = match project.ecosystem.as_str() {
                "dotnet" => Self::parse_dotnet_refs(root, project, &by_manifest),
                "go" => Self::parse_go_replaces(root, project, &by_path),
                _ => Vec::new(),
            };
            for target_proj in targets {
                self.record_project_ref(project, target_proj, &service_by_project, mapper);
            }
        }
    }

    fn record_project_ref(
        &mut self,
        project: &ServiceProject,
        target_proj: &ServiceProject,
        service_by_project: &BTreeMap<&str, String>,
        mapper: &ServiceMapper,
    ) {
        if !mapper.is_shared_library_project(target_proj) {
            return;
        }
        let lib_key = normalize_path(&target_proj.path);
        if mapper.is_shared_library_project(project) {
            let from_key = normalize_path(&project.path);
            if from_key != lib_key {
                self.lib_to_lib.entry(lib_key).or_default().insert(from_key);
            }
            return;
        }
        if let Some(svc) = service_by_project
            .get(project.id.as_str())
            .cloned()
            .or_else(|| mapper.map_project(project))
        {
            self.direct_consumers
                .entry(lib_key)
                .or_default()
                .insert(svc);
        }
    }

    fn parse_dotnet_refs<'a>(
        root: &Path,
        project: &ServiceProject,
        by_manifest: &BTreeMap<String, &'a ServiceProject>,
    ) -> Vec<&'a ServiceProject> {
        let Ok(source) = project_files::read_manifest(root, Path::new(&project.manifest)) else {
            return Vec::new();
        };
        let Ok(doc) = Document::parse_with_options(
            &source,
            roxmltree::ParsingOptions {
                allow_dtd: false,
                nodes_limit: 50_000,
                ..Default::default()
            },
        ) else {
            return Vec::new();
        };
        let base_dir = Path::new(&project.manifest)
            .parent()
            .unwrap_or(Path::new(""));
        doc.descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "ProjectReference")
            .filter_map(|n| n.attribute("Include"))
            .filter_map(|inc| safe_resolve_relative(root, base_dir, inc))
            .filter_map(|rel| by_manifest.get(&rel).copied())
            .collect()
    }

    fn parse_go_replaces<'a>(
        root: &Path,
        project: &ServiceProject,
        by_path: &BTreeMap<String, &'a ServiceProject>,
    ) -> Vec<&'a ServiceProject> {
        let Ok(source) = project_files::read_manifest(root, Path::new(&project.manifest)) else {
            return Vec::new();
        };
        let base_dir = Path::new(&project.manifest)
            .parent()
            .unwrap_or(Path::new(""));
        source
            .lines()
            .map(|line| line.split("//").next().unwrap_or("").trim())
            .filter_map(|line| line.split_once("=>").map(|(_, rhs)| rhs))
            .filter_map(|rhs| rhs.split_whitespace().next())
            .filter(|t| t.starts_with("./") || t.starts_with("../"))
            .filter_map(|t| safe_resolve_relative(root, base_dir, t))
            .filter_map(|rel| by_path.get(&rel).copied())
            .collect()
    }

    fn consumers_of(&self, lib_key: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut visited = BTreeSet::from([lib_key.to_string()]);
        let mut queue = VecDeque::from([lib_key.to_string()]);
        while let Some(key) = queue.pop_front() {
            if let Some(direct) = self.direct_consumers.get(&key) {
                out.extend(direct.iter().cloned());
            }
            for importer in self.lib_to_lib.get(&key).into_iter().flatten() {
                if visited.insert(importer.clone()) {
                    queue.push_back(importer.clone());
                }
            }
        }
        out
    }
}

struct CouplingPass<'a> {
    report: &'a mut ServiceTopology,
    mapper: &'a ServiceMapper,
    consumers: &'a ConsumerIndex,
    dep_map: BTreeMap<(String, String, Kind), Vec<ServiceEvidence>>,
    self_calls: Vec<ServiceSelfCall>,
}

impl<'a> CouplingPass<'a> {
    fn run(
        report: &'a mut ServiceTopology,
        mapper: &'a ServiceMapper,
        consumers: &'a ConsumerIndex,
    ) {
        let initial_self_calls = std::mem::take(&mut report.self_calls);
        let original_deps = std::mem::take(&mut report.dependencies);
        let mut pass = Self {
            report,
            mapper,
            consumers,
            dep_map: BTreeMap::new(),
            self_calls: Vec::new(),
        };
        for dep in original_deps {
            pass.process_dependency(dep);
        }
        for sc in initial_self_calls {
            pass.process_self_call(sc);
        }
        pass.finish();
    }

    fn process_dependency(&mut self, mut dep: ServiceDependency) {
        let to = self.mapper.resolve_service_id(&dep.to);
        if is_call_kind(dep.kind) {
            if let Some(lib_key) = self.mapper.shared_lib_key(&dep.from) {
                self.attribute_shared_call(&lib_key, &to, dep.kind, dep.evidence);
                return;
            }
            let (shared, kept, had_call_site) = self.partition_evidence(dep.evidence);
            for (lib_key, shared_ev) in shared {
                self.attribute_shared_call(&lib_key, &to, dep.kind, shared_ev);
            }
            if !has_remaining_evidence(&kept, had_call_site) {
                return;
            }
            dep.evidence = kept;
        }
        if dep.from.starts_with(SHARED_LIB_PREFIX) {
            return;
        }
        let from = self.mapper.resolve_service_id(&dep.from);
        if from == to {
            if is_call_kind(dep.kind) {
                self.self_calls.push(ServiceSelfCall {
                    service: from,
                    kind: dep.kind,
                    evidence: dep.evidence,
                });
            }
            return;
        }
        self.dep_map
            .entry((from, to, dep.kind))
            .or_default()
            .extend(dep.evidence);
    }

    fn process_self_call(&mut self, sc: ServiceSelfCall) {
        let target = self.mapper.resolve_service_id(&sc.service);
        if let Some(lib_key) = self.mapper.shared_lib_key(&sc.service) {
            self.attribute_shared_call(&lib_key, &target, sc.kind, sc.evidence);
            return;
        }
        let (shared, kept, had_call_site) = self.partition_evidence(sc.evidence);
        for (lib_key, shared_ev) in shared {
            self.attribute_shared_call(&lib_key, &target, sc.kind, shared_ev);
        }
        if !has_remaining_evidence(&kept, had_call_site) {
            return;
        }
        self.self_calls.push(ServiceSelfCall {
            service: target,
            kind: sc.kind,
            evidence: kept,
        });
    }

    fn partition_evidence(
        &self,
        evidence: Vec<ServiceEvidence>,
    ) -> (
        BTreeMap<String, Vec<ServiceEvidence>>,
        Vec<ServiceEvidence>,
        bool,
    ) {
        let mut shared: BTreeMap<String, Vec<ServiceEvidence>> = BTreeMap::new();
        let mut kept = Vec::new();
        let mut had_call_site = false;
        for e in evidence {
            if !is_supporting_deployment_proof(&e) {
                had_call_site = true;
            }
            if let Some(lib_key) = self.mapper.shared_lib_key(&e.file) {
                shared.entry(lib_key).or_default().push(e);
            } else {
                kept.push(e);
            }
        }
        (shared, kept, had_call_site)
    }

    fn finish(self) {
        self.report.dependencies = self
            .dep_map
            .into_iter()
            .map(|((from, to, kind), mut evidence)| {
                sort_evidence(&mut evidence);
                ServiceDependency {
                    from,
                    to,
                    kind,
                    evidence,
                }
            })
            .collect();
        self.report.self_calls = self.self_calls;
        normalize_self_calls(&mut self.report.self_calls);
    }

    fn attribute_shared_call(
        &mut self,
        lib_key: &str,
        to: &str,
        kind: Kind,
        evidence: Vec<ServiceEvidence>,
    ) {
        let raw_consumers = self.consumers.consumers_of(lib_key);
        if raw_consumers.is_empty() {
            let file = evidence.first().map(|e| e.file.as_str()).unwrap_or(lib_key);
            diagnostic(
                self.report,
                file,
                None,
                format!(
                    "Outgoing service call from configured shared library '{lib_key}' has no statically resolved consuming service; left unattributed."
                ),
            );
            return;
        }
        for consumer in raw_consumers {
            if consumer == to {
                continue;
            }
            self.dep_map
                .entry((consumer, to.to_string(), kind))
                .or_default()
                .extend(evidence.clone());
        }
    }
}

/// Marker id for temporary calls scanned from a non-deployed shared library.
pub(crate) fn shared_lib_marker(key: &str) -> String {
    format!("{SHARED_LIB_PREFIX}{}", normalize_path(key))
}

/// Record a static call: `HttpCall`/`GrpcCall` with `from == to` goes into `report.self_calls`,
/// while `from != to` merges into `report.dependencies`.
pub(crate) fn record_call(
    report: &mut ServiceTopology,
    from: &str,
    to: &str,
    kind: Kind,
    mut evidence: Vec<ServiceEvidence>,
) {
    if from == to {
        record_self_call(report, from, kind, evidence);
        return;
    }
    if let Some(existing) = report
        .dependencies
        .iter_mut()
        .find(|e| e.from == from && e.to == to && e.kind == kind)
    {
        existing.evidence.extend(evidence);
        sort_evidence(&mut existing.evidence);
    } else {
        sort_evidence(&mut evidence);
        report.dependencies.push(ServiceDependency {
            from: from.to_string(),
            to: to.to_string(),
            kind,
            evidence,
        });
    }
}

/// Record an explicit static self-call (`HttpCall` or `GrpcCall` only).
pub(crate) fn record_self_call(
    report: &mut ServiceTopology,
    service: &str,
    kind: Kind,
    evidence: Vec<ServiceEvidence>,
) {
    if !is_call_kind(kind) || evidence.is_empty() {
        return;
    }
    if let Some(existing) = report
        .self_calls
        .iter_mut()
        .find(|s| s.service == service && s.kind == kind)
    {
        existing.evidence.extend(evidence);
    } else {
        report.self_calls.push(ServiceSelfCall {
            service: service.to_string(),
            kind,
            evidence,
        });
    }
}

/// Deterministically merge, deduplicate, and sort `self_calls` by `(service, kind)`
/// and their evidence by `(file, line)`.
pub(crate) fn normalize_self_calls(self_calls: &mut Vec<ServiceSelfCall>) {
    let mut merged: BTreeMap<(String, Kind), Vec<ServiceEvidence>> = BTreeMap::new();
    for sc in self_calls.drain(..) {
        if is_call_kind(sc.kind) && !sc.evidence.is_empty() {
            merged
                .entry((sc.service, sc.kind))
                .or_default()
                .extend(sc.evidence);
        }
    }
    *self_calls = merged
        .into_iter()
        .map(|((service, kind), mut evidence)| {
            sort_evidence(&mut evidence);
            ServiceSelfCall {
                service,
                kind,
                evidence,
            }
        })
        .collect();
}

/// Apply `[services]` module mappings and shared-library attribution to `report`.
pub(crate) fn apply_coupling(
    root: &Path,
    report: &mut ServiceTopology,
    config: &ServicesConfig,
    file_graph: Option<&Graph>,
) -> Result<(), SveloError> {
    if config.is_empty() {
        normalize_self_calls(&mut report.self_calls);
        return Ok(());
    }
    let mapper = ServiceMapper::new(report, config)?;
    let consumers = ConsumerIndex::build(root, report, &mapper, file_graph);
    CouplingPass::run(report, &mapper, &consumers);
    Ok(())
}

fn compile_pattern(pattern: &str) -> Result<Excludes, SveloError> {
    if pattern.trim().is_empty() {
        return Err(SveloError::Config(
            "services glob pattern must be non-empty".into(),
        ));
    }
    Excludes::new(&[pattern.to_string()])
}

fn glob_specificity(pattern: &str) -> (usize, usize) {
    let wildcards = pattern
        .chars()
        .filter(|c| matches!(c, '*' | '?' | '[' | '{'))
        .count();
    let literal_len = pattern.len().saturating_sub(wildcards);
    (wildcards, literal_len)
}

fn normalize_path(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let stripped = normalized.strip_prefix("./").unwrap_or(&normalized);
    stripped.trim_end_matches('/').to_string()
}

fn path_in_dir(path: &str, dir: &str) -> bool {
    if dir.is_empty() || dir == "." {
        return false;
    }
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn matches_path_or_ancestors(matcher: &Excludes, norm: &str) -> bool {
    let mut cur = norm;
    loop {
        if matcher.is_match(cur, true) {
            return true;
        }
        match cur.rfind('/') {
            Some(idx) => cur = &cur[..idx],
            None => return false,
        }
    }
}

fn service_scope(id: &str) -> String {
    id.split_once("::")
        .map(|(scope, _)| scope.to_string())
        .unwrap_or_default()
}

fn is_call_kind(kind: Kind) -> bool {
    matches!(kind, Kind::HttpCall | Kind::GrpcCall)
}

fn sort_evidence(evidence: &mut Vec<ServiceEvidence>) {
    evidence.sort_by(|a, b| {
        (&a.file, a.line, &a.pointer, &a.description).cmp(&(
            &b.file,
            b.line,
            &b.pointer,
            &b.description,
        ))
    });
    evidence.dedup();
}

fn is_supporting_deployment_proof(e: &ServiceEvidence) -> bool {
    e.line.is_none()
        || e.pointer == "/environment"
        || e.description.contains("Aspire registration")
        || e.description.contains("Aspire resource registration")
}

fn has_remaining_evidence(kept: &[ServiceEvidence], had_call_site: bool) -> bool {
    if kept.is_empty() {
        return false;
    }
    !had_call_site || kept.iter().any(|e| !is_supporting_deployment_proof(e))
}

pub(crate) fn safe_resolve_relative(root: &Path, base_dir: &Path, raw_ref: &str) -> Option<String> {
    if raw_ref.contains('$') || raw_ref.contains("://") {
        return None;
    }
    let normalized_ref = raw_ref.replace('\\', "/");
    let ref_path = Path::new(&normalized_ref);
    if ref_path
        .components()
        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    {
        return None;
    }
    let joined = root.join(base_dir).join(ref_path);
    let mut clean = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other.as_os_str()),
        }
    }
    if !clean.starts_with(root) {
        return None;
    }
    let canonical = clean.canonical().ok()?;
    let rel = canonical.strip_prefix(root).ok()?;
    Some(normalize_path(&rel.to_string_lossy()))
}
