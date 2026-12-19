//! Service-level coupling analysis combining service topology calls, self-calls,
//! `[services]` shared-library attribution and module mappings, shared tables,
//! and cross-service shared public types from compiler/AST call analysis (ADR 0035, R6).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use svelo_core::{
    CallAnalysis, CallClass, Config, DEEP_ANALYSIS_SCHEMA_VERSION, Graph, NodeKind,
    ServiceCouplingMetrics, ServiceCouplingReport, ServiceDependencyKind, ServiceEvidence,
    ServicePairCoupling, ServiceSelfCall, ServiceTopology, SharedDatastoreScope, SharedTypeRef,
    SveloError,
};
use svelo_services::service_coupling::{SHARED_LIB_PREFIX, ServiceMapper};

use crate::pipeline::{build_graph_named, walk_files};

/// Analyze service coupling under `root`, computing the file graph, service topology
/// (honoring `[services]`), and compiler/AST call analysis.
#[tracing::instrument(skip_all)]
pub fn analyze_service_coupling(
    root: &Path,
    config: &Config,
) -> Result<ServiceCouplingReport, SveloError> {
    let files = walk_files(root, config)?;
    let (file_graph, _, _) = build_graph_named(root, &files, config)?;
    let topology =
        svelo_services::analyze_services_with_config(root, &config.services, Some(&file_graph))?;
    let calls = svelo_semantic::analyze_calls(root, config);
    analyze_service_coupling_with_inputs(root, config, &file_graph, &topology, Some(&calls))
}

/// Assemble a [`ServiceCouplingReport`] from precomputed file graph, service topology,
/// and optional compiler/AST [`CallAnalysis`].
#[tracing::instrument(skip_all)]
pub fn analyze_service_coupling_with_inputs(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
    topology: &ServiceTopology,
    calls: Option<&CallAnalysis>,
) -> Result<ServiceCouplingReport, SveloError> {
    let mapper = ServiceMapper::new(topology, &config.services)?;
    let source_paths = if root.is_dir() {
        crate::reference_paths::source_reference_paths(root, config).unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let mut builder = CouplingBuilder::new(&mapper, &source_paths, topology);
    builder.collect_calls_and_self_calls();
    builder.collect_shared_libraries(file_graph, calls);
    if let Some(call_analysis) = calls {
        builder.collect_shared_types(call_analysis);
    }
    builder.collect_shared_tables();
    builder.collect_limitations(calls);
    Ok(builder.finish())
}

type UseSite = (String, u32);
type SharedLibUseMap<'b> = BTreeMap<&'b str, BTreeMap<String, Vec<UseSite>>>;

#[derive(Default)]
struct PairAccum {
    call_count: u32,
    shared_types: Vec<SharedTypeRef>,
    shared_tables: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TypeOwner {
    Service(String),
    SharedLib(String),
    Unmapped,
}

struct CouplingBuilder<'a> {
    mapper: &'a ServiceMapper,
    source_paths: &'a BTreeMap<String, String>,
    topology: &'a ServiceTopology,
    pairs: BTreeMap<(String, String), PairAccum>,
    self_calls: Vec<ServiceSelfCall>,
    shared_libs: BTreeSet<String>,
    limitations: Vec<String>,
}

impl<'a> CouplingBuilder<'a> {
    fn new(
        mapper: &'a ServiceMapper,
        source_paths: &'a BTreeMap<String, String>,
        topology: &'a ServiceTopology,
    ) -> Self {
        Self {
            mapper,
            source_paths,
            topology,
            pairs: BTreeMap::new(),
            self_calls: Vec::new(),
            shared_libs: BTreeSet::new(),
            limitations: Vec::new(),
        }
    }

    fn collect_calls_and_self_calls(&mut self) {
        for dep in &self.topology.dependencies {
            if !is_runtime_call(dep.kind) || dep.from.starts_with(SHARED_LIB_PREFIX) {
                continue;
            }
            let from = self.mapper.resolve_service_id(&dep.from);
            let to = self.mapper.resolve_service_id(&dep.to);
            if from == to {
                continue;
            }
            let sites = count_call_sites(&dep.evidence);
            self.pairs.entry((from, to)).or_default().call_count += sites;
        }
        self.self_calls = normalize_self_calls(&self.topology.self_calls, self.mapper);
    }

    fn collect_shared_libraries(&mut self, file_graph: &Graph, calls: Option<&CallAnalysis>) {
        self.shared_libs
            .extend(self.mapper.matched_shared_libraries(self.topology));
        for node in &file_graph.nodes {
            if node.kind == NodeKind::File
                && let Some(key) = self.resolve_file_shared_lib(&node.name, None)
            {
                self.shared_libs.insert(key);
            }
        }
        if let Some(analysis) = calls {
            for cls in &analysis.classes {
                if let Some(key) = self.resolve_file_shared_lib(&cls.file, Some(&cls.graph_node)) {
                    self.shared_libs.insert(key);
                }
            }
        }
    }

    fn collect_shared_types(&mut self, calls: &CallAnalysis) {
        let class_by_id: HashMap<&str, &CallClass> =
            calls.classes.iter().map(|c| (c.id.as_str(), c)).collect();
        let owners: HashMap<&str, TypeOwner> = calls
            .classes
            .iter()
            .map(|c| (c.id.as_str(), self.classify_class_owner(c)))
            .collect();
        let mut shared_lib_uses: SharedLibUseMap<'_> = BTreeMap::new();

        for (from_svc, target_id, file, line) in self.gather_type_references(calls, &owners) {
            let Some(&target_cls) = class_by_id.get(target_id) else {
                continue;
            };
            if !is_public_type(target_cls) {
                continue;
            }
            match owners.get(target_id) {
                Some(TypeOwner::Service(to_svc)) if *to_svc != from_svc => {
                    self.push_shared_type(&from_svc, to_svc, &target_cls.name, file, line);
                }
                Some(TypeOwner::SharedLib(_) | TypeOwner::Unmapped) => {
                    shared_lib_uses
                        .entry(target_id)
                        .or_default()
                        .entry(from_svc)
                        .or_default()
                        .push((file, line));
                }
                _ => {}
            }
        }
        self.emit_multi_consumer_types(&class_by_id, shared_lib_uses);
    }

    fn gather_type_references<'b>(
        &self,
        calls: &'b CallAnalysis,
        owners: &HashMap<&str, TypeOwner>,
    ) -> Vec<(String, &'b str, String, u32)> {
        let mut refs = Vec::new();
        if let Some(details) = &calls.details {
            for tu in &details.type_uses {
                if let Some(to_id) = tu.to_class.as_deref()
                    && let Some(from_svc) =
                        self.resolve_ref_service(&tu.file, &tu.from_class, owners)
                {
                    refs.push((from_svc, to_id, normalize_path(&tu.file), tu.line));
                }
            }
        }
        for call in &calls.calls {
            if let Some(to_id) = call.to_class.as_deref()
                && let Some(from_svc) =
                    self.resolve_ref_service(&call.file, &call.from_class, owners)
            {
                refs.push((from_svc, to_id, normalize_path(&call.file), call.line));
            }
        }
        self.gather_supertype_references(calls, owners, &mut refs);
        refs
    }

    fn gather_supertype_references<'b>(
        &self,
        calls: &'b CallAnalysis,
        owners: &HashMap<&str, TypeOwner>,
        refs: &mut Vec<(String, &'b str, String, u32)>,
    ) {
        for cls in &calls.classes {
            let Some(TypeOwner::Service(from_svc)) = owners.get(cls.id.as_str()) else {
                continue;
            };
            if let Some(sites) = &cls.supertype_sites {
                for site in sites {
                    refs.push((
                        from_svc.clone(),
                        site.target.as_str(),
                        normalize_path(&site.file),
                        site.line,
                    ));
                }
            } else {
                for sup in &cls.supertypes {
                    refs.push((
                        from_svc.clone(),
                        sup.as_str(),
                        normalize_path(&cls.file),
                        cls.line,
                    ));
                }
            }
        }
    }

    fn emit_multi_consumer_types(
        &mut self,
        class_by_id: &HashMap<&str, &CallClass>,
        shared_uses: SharedLibUseMap<'_>,
    ) {
        for (type_id, by_service) in shared_uses {
            if by_service.len() < 2 {
                continue;
            }
            let Some(&cls) = class_by_id.get(type_id) else {
                continue;
            };
            let consumers: Vec<&String> = by_service.keys().collect();
            for (src, sites) in &by_service {
                for &dst in &consumers {
                    if src == dst {
                        continue;
                    }
                    for (file, line) in sites {
                        self.push_shared_type(src, dst, &cls.name, file.clone(), *line);
                    }
                }
            }
        }
    }

    fn push_shared_type(
        &mut self,
        from_svc: &str,
        to_svc: &str,
        type_name: &str,
        file: String,
        line: u32,
    ) {
        self.pairs
            .entry((from_svc.to_string(), to_svc.to_string()))
            .or_default()
            .shared_types
            .push(SharedTypeRef {
                type_name: type_name.to_string(),
                file,
                line,
                source_service: from_svc.to_string(),
                target_service: to_svc.to_string(),
            });
    }

    fn collect_shared_tables(&mut self) {
        for shared in &self.topology.datastores.shared {
            if shared.scope != SharedDatastoreScope::Table || shared.tables.is_empty() {
                continue;
            }
            let services: Vec<String> = shared
                .services
                .iter()
                .filter(|s| !self.mapper.is_shared_library(s))
                .map(|s| self.mapper.resolve_service_id(s))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            for (idx, a) in services.iter().enumerate() {
                for b in services.iter().skip(idx + 1) {
                    self.attach_shared_tables(a, b, &shared.tables);
                }
            }
        }
    }

    fn attach_shared_tables(&mut self, a: &str, b: &str, tables: &[String]) {
        let ab = (a.to_string(), b.to_string());
        let ba = (b.to_string(), a.to_string());
        let has_ab = self.pairs.contains_key(&ab);
        let has_ba = self.pairs.contains_key(&ba);
        if has_ab {
            self.pairs
                .get_mut(&ab)
                .unwrap()
                .shared_tables
                .extend(tables.iter().cloned());
        }
        if has_ba {
            self.pairs
                .get_mut(&ba)
                .unwrap()
                .shared_tables
                .extend(tables.iter().cloned());
        }
        if !has_ab && !has_ba {
            self.pairs
                .entry(ab)
                .or_default()
                .shared_tables
                .extend(tables.iter().cloned());
        }
    }

    fn collect_limitations(&mut self, calls: Option<&CallAnalysis>) {
        if !self.topology.complete {
            self.push_limitation(
                "Service topology scan is incomplete; service calls and self-calls may be partial."
                    .into(),
            );
        }
        let Some(analysis) = calls else {
            self.push_limitation(
                "Compiler/AST call and type-use analysis was not provided; cross-service shared_types are unmeasured."
                    .into(),
            );
            return;
        };
        if analysis.status == "unavailable" {
            self.push_limitation(
                "Compiler/AST call analysis is unavailable; cross-service shared_types are unmeasured."
                    .into(),
            );
        } else if analysis.status == "not_applicable" && analysis.classes.is_empty() {
            self.push_limitation(
                "No supported compiler/AST call analyzer applied to this repository; cross-service shared_types are unmeasured."
                    .into(),
            );
        }
        for analyzer in &analysis.analyzers {
            if analyzer.status != "ready" {
                self.push_limitation(format!(
                    "Shared-type coverage for {} ({}) is {}; cross-service type references in those files may be incomplete.",
                    analyzer.language, analyzer.backend, analyzer.status
                ));
            } else if analyzer.diagnostics.iter().any(|d| {
                d.contains("Types are not resolved")
                    || d.contains("type references stay unresolved")
            }) {
                self.push_limitation(format!(
                    "Analyzer {} ({}) does not resolve declaration types; cross-service shared_types may be incomplete for {}.",
                    analyzer.language, analyzer.backend, analyzer.language
                ));
            }
        }
        if analysis.details.is_none() && !analysis.classes.is_empty() {
            self.push_limitation(
                "Semantic type-use details are absent in call analysis; shared_types reflect only call targets and supertypes."
                    .into(),
            );
        }
    }

    fn push_limitation(&mut self, message: String) {
        if !self.limitations.iter().any(|existing| existing == &message) {
            self.limitations.push(message);
        }
    }

    fn classify_class_owner(&self, cls: &CallClass) -> TypeOwner {
        if let Some(lib) = self.resolve_file_shared_lib(&cls.file, Some(&cls.graph_node)) {
            return TypeOwner::SharedLib(lib);
        }
        if let Some(svc) = self.resolve_file_service(&cls.file, Some(&cls.graph_node)) {
            return TypeOwner::Service(svc);
        }
        for decl in cls.declaration_files.iter().flatten() {
            if let Some(lib) = self.resolve_file_shared_lib(decl, None) {
                return TypeOwner::SharedLib(lib);
            }
            if let Some(svc) = self.resolve_file_service(decl, None) {
                return TypeOwner::Service(svc);
            }
        }
        TypeOwner::Unmapped
    }

    fn resolve_ref_service(
        &self,
        file: &str,
        from_class: &str,
        owners: &HashMap<&str, TypeOwner>,
    ) -> Option<String> {
        if self.resolve_file_shared_lib(file, None).is_some() {
            return None;
        }
        if let Some(svc) = self.resolve_file_service(file, None) {
            return Some(svc);
        }
        match owners.get(from_class) {
            Some(TypeOwner::Service(svc)) => Some(svc.clone()),
            _ => None,
        }
    }

    fn resolve_file_service(&self, file: &str, graph_node: Option<&str>) -> Option<String> {
        if self.resolve_file_shared_lib(file, graph_node).is_some() {
            return None;
        }
        let candidates = self.path_candidates(file, graph_node);
        candidates
            .iter()
            .find_map(|cand| self.mapper.resolve_file_service(cand))
    }

    fn resolve_file_shared_lib(&self, file: &str, graph_node: Option<&str>) -> Option<String> {
        let candidates = self.path_candidates(file, graph_node);
        candidates
            .iter()
            .find_map(|cand| self.mapper.shared_lib_key(cand))
    }

    fn path_candidates(&self, file: &str, graph_node: Option<&str>) -> Vec<String> {
        let mut out = Vec::with_capacity(4);
        let norm_file = normalize_path(file);
        if let Some(mapped) = self.source_paths.get(&norm_file) {
            out.push(normalize_path(mapped));
        }
        if !norm_file.is_empty() {
            out.push(norm_file);
        }
        if let Some(node) = graph_node {
            let norm_node = normalize_path(node);
            if let Some(mapped) = self.source_paths.get(&norm_node) {
                out.push(normalize_path(mapped));
            }
            if !norm_node.is_empty() && !out.contains(&norm_node) {
                out.push(norm_node);
            }
        }
        out
    }

    fn finish(self) -> ServiceCouplingReport {
        let pairs: Vec<ServicePairCoupling> = self
            .pairs
            .into_iter()
            .map(|((from_service, to_service), mut acc)| {
                sort_and_dedup_shared_types(&mut acc.shared_types);
                ServicePairCoupling {
                    from_service,
                    to_service,
                    call_count: acc.call_count,
                    shared_types: acc.shared_types,
                    shared_tables: acc.shared_tables.into_iter().collect(),
                }
            })
            .collect();
        let metrics = compute_service_metrics(self.topology, self.mapper, &pairs, &self.self_calls);
        ServiceCouplingReport {
            schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
            pairs,
            metrics,
            self_calls: self.self_calls,
            attributed_shared_libraries: self.shared_libs.into_iter().collect(),
            limitations: self.limitations,
        }
    }
}

fn compute_service_metrics(
    topology: &ServiceTopology,
    mapper: &ServiceMapper,
    pairs: &[ServicePairCoupling],
    self_calls: &[ServiceSelfCall],
) -> Vec<ServiceCouplingMetrics> {
    let mut services: BTreeSet<String> = topology
        .services
        .iter()
        .filter(|s| !mapper.is_shared_library(&s.id))
        .map(|s| mapper.resolve_service_id(&s.id))
        .collect();
    let mut fan_in: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut fan_out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut shared_types: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();
    let mut self_call_counts: BTreeMap<String, u32> = BTreeMap::new();

    for pair in pairs {
        services.insert(pair.from_service.clone());
        services.insert(pair.to_service.clone());
        fan_out
            .entry(pair.from_service.clone())
            .or_default()
            .insert(pair.to_service.clone());
        fan_in
            .entry(pair.to_service.clone())
            .or_default()
            .insert(pair.from_service.clone());
        for st in &pair.shared_types {
            shared_types
                .entry(pair.from_service.clone())
                .or_default()
                .insert((st.type_name.clone(), pair.to_service.clone()));
            shared_types
                .entry(pair.to_service.clone())
                .or_default()
                .insert((st.type_name.clone(), pair.from_service.clone()));
        }
    }
    for sc in self_calls {
        services.insert(sc.service.clone());
        *self_call_counts.entry(sc.service.clone()).or_default() += count_call_sites(&sc.evidence);
    }

    services
        .into_iter()
        .map(|service| {
            let fi = fan_in.get(&service).map_or(0, BTreeSet::len) as u32;
            let fo = fan_out.get(&service).map_or(0, BTreeSet::len) as u32;
            let st = shared_types.get(&service).map_or(0, BTreeSet::len) as u32;
            let sc = self_call_counts.get(&service).copied().unwrap_or(0);
            ServiceCouplingMetrics {
                service,
                fan_in: fi,
                fan_out: fo,
                instability: instability(fi, fo),
                shared_type_count: st,
                self_call_count: sc,
            }
        })
        .collect()
}

fn normalize_self_calls(raw: &[ServiceSelfCall], mapper: &ServiceMapper) -> Vec<ServiceSelfCall> {
    let mut grouped: BTreeMap<(String, ServiceDependencyKind), Vec<ServiceEvidence>> =
        BTreeMap::new();
    for sc in raw {
        let svc = mapper.resolve_service_id(&sc.service);
        grouped
            .entry((svc, sc.kind))
            .or_default()
            .extend(sc.evidence.iter().cloned());
    }
    grouped
        .into_iter()
        .map(|((service, kind), mut evidence)| {
            evidence.sort_by(|a, b| {
                (&a.file, a.line, &a.pointer, &a.description).cmp(&(
                    &b.file,
                    b.line,
                    &b.pointer,
                    &b.description,
                ))
            });
            evidence.dedup();
            ServiceSelfCall {
                service,
                kind,
                evidence,
            }
        })
        .collect()
}

fn sort_and_dedup_shared_types(items: &mut Vec<SharedTypeRef>) {
    items.sort_by(|a, b| {
        (
            &a.type_name,
            &a.file,
            a.line,
            &a.source_service,
            &a.target_service,
        )
            .cmp(&(
                &b.type_name,
                &b.file,
                b.line,
                &b.source_service,
                &b.target_service,
            ))
    });
    items.dedup();
}

fn is_public_type(cls: &CallClass) -> bool {
    if matches!(
        cls.kind.as_str(),
        "module" | "package" | "unknown" | "script" | "impl"
    ) || matches!(cls.name.as_str(), "(module)" | "(unknown types)")
    {
        return false;
    }
    if let Some(vis) = cls.visibility.as_deref() {
        return matches!(vis.to_ascii_lowercase().as_str(), "public" | "exported");
    }
    let lang = infer_class_lang(cls);
    let short = cls.name.rsplit(['.', ':', '/']).next().unwrap_or(&cls.name);
    match lang {
        "go" => short.chars().next().is_some_and(char::is_uppercase),
        "python" => !short.is_empty() && !short.starts_with('_'),
        _ => false,
    }
}

fn infer_class_lang(cls: &CallClass) -> &str {
    if let Some(lang) = cls.language.as_deref() {
        return lang;
    }
    if let Some((prefix, _)) = cls.id.split_once(':') {
        return prefix;
    }
    match cls.file.rsplit_once('.').map(|(_, ext)| ext) {
        Some("go") => "go",
        Some("py") => "python",
        _ => "unknown",
    }
}

fn is_runtime_call(kind: ServiceDependencyKind) -> bool {
    matches!(
        kind,
        ServiceDependencyKind::HttpCall
            | ServiceDependencyKind::GrpcCall
            | ServiceDependencyKind::Event
    )
}

fn count_call_sites(evidence: &[ServiceEvidence]) -> u32 {
    evidence.iter().filter(|e| e.line.is_some()).count().max(1) as u32
}

fn instability(fan_in: u32, fan_out: u32) -> f64 {
    let total = fan_in + fan_out;
    if total == 0 {
        0.0
    } else {
        f64::from(fan_out) / f64::from(total)
    }
}

fn normalize_path(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let stripped = normalized.strip_prefix("./").unwrap_or(&normalized);
    stripped.trim_end_matches('/').to_string()
}
