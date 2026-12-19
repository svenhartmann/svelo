//! Deterministic multi-layer [`RichGraphPayload`] assembly for LadybugDB
//! (`svelo db sync --rich`, `[store] rich_sync = true`, and
//! `[[rules.cypher]]` with `rich_graph = true`; ADR 0035, R1).
//!
//! Combines:
//! - file nodes from `ReviewSources` and `knowledge_metrics` (unmeasured values
//!   stay `None`, never substituted with `0`),
//! - type nodes, inheritance edges, and class metrics from `svelo-semantic`,
//! - method nodes, call edges, local & interprocedural `transitive_loop_depth`,
//!   and call-site `in_loop_depth` from `svelo_semantic::analyze_loop_depth`,
//! - services, inter-service/self calls, database tables, and table accesses
//!   from `svelo_services::analyze_services_with_config`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use svelo_core::{
    AccessMode, CallAnalysis, CallClass, Config, Graph, LoopDepthReport, MethodTransitiveLoop,
    NodeKind, ServiceDependencyKind, ServiceTopology, SveloError,
};
use svelo_semantic::code_metrics::{ClassMetrics, CodeMetricsReport, MethodMetrics};
use svelo_store::{
    RichCallEdge, RichDbTableNode, RichFileNode, RichGraphPayload, RichMethodNode,
    RichServiceCallEdge, RichServiceNode, RichTableAccessEdge, RichTypeNode,
};

use crate::pipeline::NamedGraph;

/// Assemble a deterministic [`RichGraphPayload`] from the project's full
/// file-level dependency graph, Git/knowledge metrics, semantic call/type/loop
/// analysis, and static service/datastore topology.
#[tracing::instrument(skip_all)]
pub fn build_rich_graph_payload(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
) -> Result<RichGraphPayload, SveloError> {
    build_rich_graph_payload_from_named(root, config, file_graph)
}

/// Like [`build_rich_graph_payload`], reusing pre-extracted [`crate::SourceNames`]
/// via [`NamedGraph`] when the caller already ran the analysis pipeline.
#[tracing::instrument(skip_all)]
pub fn build_rich_graph_payload_from_named<'a>(
    root: &Path,
    config: &Config,
    file_graph: impl Into<NamedGraph<'a>>,
) -> Result<RichGraphPayload, SveloError> {
    let named = file_graph.into();
    let mut payload = RichGraphPayload::default();
    let mut collected = FileCollector::collect(root, config, named)?;
    let calls = svelo_semantic::analyze_calls(root, config);
    let metrics = svelo_semantic::code_metrics::code_metrics(&calls);
    let loop_report = svelo_semantic::loop_depth::analyze_loop_depth(&calls);

    TypeBuilder::populate(
        &calls,
        &metrics,
        &collected.path_index,
        &mut collected.files,
        &mut payload,
    );
    MethodBuilder::populate(
        &calls,
        &metrics,
        &loop_report,
        &collected.path_index,
        &mut payload,
    );

    let topology =
        svelo_services::analyze_services_with_config(root, &config.services, Some(named.graph))?;
    ServiceBuilder::populate(&topology, &mut payload);

    payload.files = collected.files.into_values().collect();
    Ok(payload)
}

fn normalize_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    replaced.strip_prefix("./").unwrap_or(&replaced).to_string()
}

fn resolve_file_path(
    raw: &str,
    graph_node: Option<&str>,
    files: &BTreeMap<String, RichFileNode>,
    path_index: &BTreeMap<String, String>,
) -> String {
    let norm = normalize_path(raw);
    if files.contains_key(&norm) {
        return norm;
    }
    if let Some(mapped) = path_index.get(&norm) {
        return mapped.clone();
    }
    if let Some(node) = graph_node {
        let norm_node = normalize_path(node);
        if let Some(mapped) = path_index.get(&norm_node) {
            return mapped.clone();
        }
    }
    norm
}

struct CollectedFiles {
    files: BTreeMap<String, RichFileNode>,
    path_index: BTreeMap<String, String>,
}

struct FileCollector;

impl FileCollector {
    fn collect(
        root: &Path,
        config: &Config,
        named: NamedGraph<'_>,
    ) -> Result<CollectedFiles, SveloError> {
        let sources = crate::review_sources::collect_review_sources(
            root,
            config,
            named,
            &config.review.git_since,
        )?;
        let knowledge = crate::knowledge_metrics::knowledge_metrics(root, config, named)?;
        let source_by_id: BTreeMap<_, _> = sources.files.iter().map(|s| (s.node_id, s)).collect();
        let km_by_node: BTreeMap<_, _> = knowledge
            .files
            .iter()
            .map(|k| (k.node.as_str(), k))
            .collect();
        let git_ok = knowledge.status != "unavailable";
        let mut files = BTreeMap::new();
        let mut path_index = BTreeMap::new();

        for node in &named.graph.nodes {
            if node.kind != NodeKind::File {
                continue;
            }
            let src = source_by_id.get(&node.id).copied();
            let km = km_by_node.get(node.name.as_str()).copied();
            let path = normalize_path(
                src.and_then(|s| s.path.as_deref())
                    .unwrap_or(node.name.as_str()),
            );
            path_index.insert(normalize_path(&node.name), path.clone());
            files.insert(
                path.clone(),
                RichFileNode {
                    path,
                    lang: node.lang.clone().unwrap_or_default(),
                    loc: src.and_then(|s| s.lines).map(|v| v as i64),
                    churn: src.and_then(|s| s.changes).map(i64::from),
                    contributors: km
                        .filter(|k| git_ok && k.touches > 0)
                        .map(|k| k.contributors as i64),
                    bus_factor_50: km.and_then(|k| k.bus_factor_50).map(|v| v as i64),
                    active_days: src.and_then(|s| s.active_days).map(i64::from),
                },
            );
        }
        Ok(CollectedFiles { files, path_index })
    }

    fn ensure_file_node(
        files: &mut BTreeMap<String, RichFileNode>,
        path: &str,
        lang: Option<&str>,
    ) {
        if path.is_empty() || files.contains_key(path) {
            return;
        }
        files.insert(
            path.to_string(),
            RichFileNode {
                path: path.to_string(),
                lang: lang.unwrap_or_default().to_string(),
                ..RichFileNode::default()
            },
        );
    }
}

struct TypeBuilder;

impl TypeBuilder {
    fn populate(
        calls: &CallAnalysis,
        metrics: &CodeMetricsReport,
        path_index: &BTreeMap<String, String>,
        files: &mut BTreeMap<String, RichFileNode>,
        payload: &mut RichGraphPayload,
    ) {
        let metrics_by_id: BTreeMap<&str, &ClassMetrics> = metrics
            .classes
            .iter()
            .map(|c| (c.class_id.as_str(), c))
            .collect();
        let mut unique_types: BTreeMap<String, RichTypeNode> = BTreeMap::new();
        let mut declares: BTreeSet<(String, String)> = BTreeSet::new();

        for class in &calls.classes {
            let file_path = if class.file.is_empty() {
                String::new()
            } else {
                let graph_node =
                    (!class.graph_node.is_empty()).then_some(class.graph_node.as_str());
                let resolved = resolve_file_path(&class.file, graph_node, files, path_index);
                FileCollector::ensure_file_node(files, &resolved, class.language.as_deref());
                resolved
            };
            unique_types.entry(class.id.clone()).or_insert_with(|| {
                Self::build_type_node(
                    class,
                    file_path.clone(),
                    metrics_by_id.get(class.id.as_str()).copied(),
                )
            });
            if !file_path.is_empty() {
                declares.insert((file_path, class.id.clone()));
            }
        }
        payload.types = unique_types.into_values().collect();
        payload.declares_type = declares.into_iter().collect();
        Self::populate_inheritance(calls, payload);
    }

    fn build_type_node(class: &CallClass, file: String, cm: Option<&ClassMetrics>) -> RichTypeNode {
        RichTypeNode {
            id: class.id.clone(),
            name: class.name.clone(),
            kind: class.kind.clone(),
            package: class.package.clone(),
            file,
            is_abstract: class.is_abstract,
            visibility: class.visibility.clone(),
            cbo: cm.and_then(|m| m.cbo.value).map(|v| v as i64),
            rfc: cm.and_then(|m| m.rfc.value).map(|v| v as i64),
            dit: cm.and_then(|m| m.dit.value).map(|v| v as i64),
            noc: cm.and_then(|m| m.noc.value).map(|v| v as i64),
            wmc: cm.and_then(|m| m.wmc.value).map(|v| v as i64),
            lcom4: cm.and_then(|m| m.lcom4).map(|v| v as i64),
        }
    }

    fn populate_inheritance(calls: &CallAnalysis, payload: &mut RichGraphPayload) {
        let by_id: BTreeMap<&str, &CallClass> =
            calls.classes.iter().map(|c| (c.id.as_str(), c)).collect();
        let by_short = Self::index_classes_by_short(&calls.classes);
        let mut extends = Self::collect_declared_extends(calls, &by_id, &by_short);
        let mut implements = BTreeSet::new();
        for class in &calls.classes {
            Self::record_class_supertypes(class, &by_id, &by_short, &mut extends, &mut implements);
        }
        payload.extends = extends.into_iter().collect();
        payload.implements = implements.into_iter().collect();
    }

    fn index_classes_by_short(classes: &[CallClass]) -> BTreeMap<(&str, &str), Vec<&CallClass>> {
        let mut by_short: BTreeMap<(&str, &str), Vec<&CallClass>> = BTreeMap::new();
        for class in classes {
            let lang = class.language.as_deref().unwrap_or("");
            by_short
                .entry((lang, class.name.as_str()))
                .or_default()
                .push(class);
        }
        by_short
    }

    fn collect_declared_extends(
        calls: &CallAnalysis,
        by_id: &BTreeMap<&str, &CallClass>,
        by_short: &BTreeMap<(&str, &str), Vec<&CallClass>>,
    ) -> BTreeSet<(String, String)> {
        let mut extends = BTreeSet::new();
        for inh in calls.details.iter().flat_map(|d| &d.inheritance) {
            if let Some(base) = inh.base_class.as_deref()
                && let Some(cls) = by_id.get(inh.class_id.as_str())
                && let Some(target) = Self::resolve_supertype(base, cls, by_id, by_short)
                && target.id != cls.id
            {
                extends.insert((cls.id.clone(), target.id.clone()));
            }
        }
        extends
    }

    fn record_class_supertypes(
        class: &CallClass,
        by_id: &BTreeMap<&str, &CallClass>,
        by_short: &BTreeMap<(&str, &str), Vec<&CallClass>>,
        extends: &mut BTreeSet<(String, String)>,
        implements: &mut BTreeSet<(String, String)>,
    ) {
        for sup in &class.supertypes {
            let Some(target) = Self::resolve_supertype(sup, class, by_id, by_short) else {
                continue;
            };
            if target.id == class.id {
                continue;
            }
            let pair = (class.id.clone(), target.id.clone());
            if extends.contains(&pair) {
                continue;
            }
            if Self::is_interface_kind(&target.kind) && !Self::is_interface_kind(&class.kind) {
                implements.insert(pair);
            } else {
                extends.insert(pair);
            }
        }
    }

    fn resolve_supertype<'a>(
        sup: &str,
        owner: &CallClass,
        by_id: &BTreeMap<&'a str, &'a CallClass>,
        by_short: &BTreeMap<(&'a str, &'a str), Vec<&'a CallClass>>,
    ) -> Option<&'a CallClass> {
        if let Some(&cls) = by_id.get(sup) {
            return Some(cls);
        }
        let stripped = sup
            .split_once(':')
            .filter(|(p, r)| !r.starts_with(':') && p.bytes().all(|b| b.is_ascii_alphanumeric()))
            .map_or(sup, |(_, r)| r);
        if let Some(&cls) = by_id.get(stripped) {
            return Some(cls);
        }
        let short = stripped.rsplit(['.', '/', ':']).next().unwrap_or(stripped);
        let lang = owner.language.as_deref().unwrap_or("");
        let candidates = by_short.get(&(lang, short))?;
        (candidates.len() == 1).then(|| candidates[0])
    }

    fn is_interface_kind(kind: &str) -> bool {
        matches!(
            kind.to_ascii_lowercase().as_str(),
            "interface" | "trait" | "protocol"
        )
    }
}

struct CallLoopLookup<'a> {
    exact: BTreeMap<(&'a str, &'a str, String, u32), i64>,
    by_line: BTreeMap<(&'a str, &'a str, u32), i64>,
}

impl<'a> CallLoopLookup<'a> {
    fn build(calls: &'a CallAnalysis) -> Self {
        let mut exact: BTreeMap<(&'a str, &'a str, String, u32), i64> = BTreeMap::new();
        let mut by_line: BTreeMap<(&'a str, &'a str, u32), i64> = BTreeMap::new();
        for site in calls.details.iter().flat_map(|d| &d.call_loops) {
            let Some(to) = site.to_method.as_deref() else {
                continue;
            };
            let depth = i64::from(site.loop_depth);
            exact
                .entry((
                    site.from_method.as_str(),
                    to,
                    normalize_path(&site.file),
                    site.line,
                ))
                .and_modify(|d| *d = (*d).max(depth))
                .or_insert(depth);
            by_line
                .entry((site.from_method.as_str(), to, site.line))
                .and_modify(|d| *d = (*d).max(depth))
                .or_insert(depth);
        }
        Self { exact, by_line }
    }

    fn depth(&self, from: &str, to: &str, norm_file: &str, line: u32) -> i64 {
        self.exact
            .get(&(from, to, norm_file.to_owned(), line))
            .or_else(|| self.by_line.get(&(from, to, line)))
            .copied()
            .unwrap_or(0)
    }
}

struct MethodBuilder;

impl MethodBuilder {
    fn populate(
        calls: &CallAnalysis,
        metrics: &CodeMetricsReport,
        loop_report: &LoopDepthReport,
        path_index: &BTreeMap<String, String>,
        payload: &mut RichGraphPayload,
    ) {
        let method_metrics: BTreeMap<&str, &MethodMetrics> = metrics
            .methods
            .iter()
            .map(|m| (m.method_id.as_str(), m))
            .collect();
        let loop_by_id: BTreeMap<&str, &MethodTransitiveLoop> = loop_report
            .methods
            .iter()
            .map(|m| (m.method_id.as_str(), m))
            .collect();

        let mut unique_methods: BTreeMap<String, RichMethodNode> = BTreeMap::new();
        let mut declares: BTreeSet<(String, String)> = BTreeSet::new();

        for method in &calls.methods {
            let mm = method_metrics.get(method.id.as_str()).copied();
            let lp = loop_by_id.get(method.id.as_str()).copied();
            let norm_file = normalize_path(&method.file);
            let file = path_index.get(&norm_file).cloned().unwrap_or(norm_file);
            unique_methods
                .entry(method.id.clone())
                .or_insert_with(|| RichMethodNode {
                    id: method.id.clone(),
                    class_id: method.class_id.clone(),
                    name: method.name.clone(),
                    signature: method.signature.clone(),
                    file,
                    line: i64::from(method.line),
                    cyclomatic: method.complexity.as_ref().map(|c| i64::from(c.cyclomatic)),
                    cognitive: mm.and_then(|m| m.cognitive).map(i64::from),
                    loop_depth: lp.map(|l| i64::from(l.local_loop_depth)),
                    transitive_loop_depth: lp.map(|l| i64::from(l.transitive_loop_depth)),
                });
            declares.insert((method.class_id.clone(), method.id.clone()));
        }

        payload.methods = unique_methods.into_values().collect();
        payload.declares_method = declares.into_iter().collect();
        payload.calls = Self::collect_call_edges(calls, path_index);
    }

    fn collect_call_edges(
        calls: &CallAnalysis,
        path_index: &BTreeMap<String, String>,
    ) -> Vec<RichCallEdge> {
        let call_loops = CallLoopLookup::build(calls);
        let mut unique: BTreeSet<(String, String, String, String, i64, i64)> = BTreeSet::new();
        for call in &calls.calls {
            if call.resolution != "project" {
                continue;
            }
            let (Some(from_method), Some(to_method)) = (&call.from_method, &call.to_method) else {
                continue;
            };
            let norm_file = normalize_path(&call.file);
            let depth = call_loops.depth(from_method, to_method, &norm_file, call.line);
            let file = path_index.get(&norm_file).cloned().unwrap_or(norm_file);
            unique.insert((
                from_method.clone(),
                to_method.clone(),
                call.dispatch.clone(),
                file,
                i64::from(call.line),
                depth,
            ));
        }
        unique
            .into_iter()
            .map(
                |(from_method, to_method, dispatch, file, line, in_loop_depth)| RichCallEdge {
                    from_method,
                    to_method,
                    dispatch,
                    file,
                    line,
                    in_loop_depth,
                },
            )
            .collect()
    }
}

struct ServiceBuilder;

impl ServiceBuilder {
    fn populate(topology: &ServiceTopology, payload: &mut RichGraphPayload) {
        let mut services = Self::collect_service_nodes(topology);
        let mut calls_service: BTreeSet<(String, String, String, bool)> = BTreeSet::new();

        for dep in &topology.dependencies {
            if dep.from.starts_with("shared-lib:") {
                continue;
            }
            Self::ensure_service_node(&mut services, &dep.from);
            Self::ensure_service_node(&mut services, &dep.to);
            calls_service.insert((
                dep.from.clone(),
                dep.to.clone(),
                Self::dep_kind_label(dep.kind).to_string(),
                dep.from == dep.to,
            ));
        }
        for sc in &topology.self_calls {
            Self::ensure_service_node(&mut services, &sc.service);
            calls_service.insert((
                sc.service.clone(),
                sc.service.clone(),
                Self::dep_kind_label(sc.kind).to_string(),
                true,
            ));
        }

        Self::populate_db_tables(topology, &mut services, payload);
        payload.services = services.into_values().collect();
        payload.calls_service = calls_service
            .into_iter()
            .map(
                |(from_service, to_service, kind, self_call)| RichServiceCallEdge {
                    from_service,
                    to_service,
                    kind,
                    self_call,
                },
            )
            .collect();
    }

    fn collect_service_nodes(topology: &ServiceTopology) -> BTreeMap<String, RichServiceNode> {
        let project_runtime: BTreeMap<&str, Option<&str>> = topology
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.runtime.as_deref()))
            .collect();
        let mut services = BTreeMap::new();
        for svc in &topology.services {
            let runtime = svc
                .project
                .as_deref()
                .and_then(|pid| project_runtime.get(pid).copied().flatten())
                .map(str::to_string);
            services.insert(
                svc.id.clone(),
                RichServiceNode {
                    name: svc.id.clone(),
                    kind: "service".into(),
                    runtime,
                },
            );
        }
        for proj in &topology.projects {
            if proj.kind == "application" {
                services
                    .entry(proj.id.clone())
                    .or_insert_with(|| RichServiceNode {
                        name: proj.id.clone(),
                        kind: proj.kind.clone(),
                        runtime: proj.runtime.clone(),
                    });
            }
        }
        services
    }

    fn ensure_service_node(services: &mut BTreeMap<String, RichServiceNode>, name: &str) {
        if name.is_empty() || services.contains_key(name) {
            return;
        }
        services.insert(
            name.to_string(),
            RichServiceNode {
                name: name.to_string(),
                kind: "service".into(),
                runtime: None,
            },
        );
    }

    fn populate_db_tables(
        topology: &ServiceTopology,
        services: &mut BTreeMap<String, RichServiceNode>,
        payload: &mut RichGraphPayload,
    ) {
        let mut tables: BTreeMap<String, RichDbTableNode> = BTreeMap::new();
        let mut modes: BTreeMap<(String, String), (bool, bool)> = BTreeMap::new();

        for tbl in &topology.datastores.tables {
            Self::ensure_service_node(services, &tbl.service);
            let id = Self::canonical_table_id(tbl.schema.as_deref(), &tbl.name);
            tables.entry(id.clone()).or_insert_with(|| RichDbTableNode {
                id,
                service: tbl.service.clone(),
                schema: tbl.schema.clone(),
                name: tbl.name.clone(),
            });
        }
        for access in &topology.datastores.accesses {
            Self::ensure_service_node(services, &access.service);
            let id = Self::canonical_table_id(access.schema.as_deref(), &access.table);
            tables.entry(id.clone()).or_insert_with(|| RichDbTableNode {
                id: id.clone(),
                service: access.service.clone(),
                schema: access.schema.clone(),
                name: access.table.clone(),
            });
            let flags = modes.entry((access.service.clone(), id)).or_default();
            match access.mode {
                AccessMode::Read => flags.0 = true,
                AccessMode::Write => flags.1 = true,
            }
        }

        payload.db_tables = tables.into_values().collect();
        payload.accesses_table = modes
            .into_iter()
            .map(|((service, table_id), (read, write))| RichTableAccessEdge {
                service,
                table_id,
                mode: match (read, write) {
                    (true, true) => "read_write",
                    (false, true) => "write",
                    _ => "read",
                }
                .into(),
            })
            .collect();
    }

    fn canonical_table_id(schema: Option<&str>, name: &str) -> String {
        match schema.filter(|s| !s.is_empty()) {
            Some(s) => format!("{s}.{name}"),
            None => name.to_string(),
        }
    }

    fn dep_kind_label(kind: ServiceDependencyKind) -> &'static str {
        match kind {
            ServiceDependencyKind::Startup => "startup",
            ServiceDependencyKind::ConfiguredHttp => "configured_http",
            ServiceDependencyKind::HttpCall => "http",
            ServiceDependencyKind::GrpcCall => "grpc",
            ServiceDependencyKind::Event => "event",
            ServiceDependencyKind::ConfiguredReference => "configured_reference",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::load_config;
    use crate::effective::analyze_run_quiet;
    use crate::pipeline::Level;

    fn fixture(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(rel)
    }

    #[test]
    fn payload_populates_transitive_loop_depth_call_loops_and_tables_deterministically() {
        let root = fixture("fixtures/deep-analysis/n-plus-one/python-shop");
        let loaded = load_config(None, &root).expect("load config");
        let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analyze");

        let p1 = build_rich_graph_payload_from_named(
            &root,
            &run.config,
            (&run.graph, &run.source_names),
        )
        .expect("first payload");
        let p2 = build_rich_graph_payload(&root, &run.config, &run.graph).expect("second payload");
        assert_eq!(p1, p2, "rich payload assembly must be deterministic");

        let outer = p1
            .methods
            .iter()
            .find(|m| m.name == "outer_nested")
            .expect("outer_nested");
        assert_eq!(outer.loop_depth, Some(1));
        assert_eq!(outer.transitive_loop_depth, Some(2));

        let inner = p1
            .methods
            .iter()
            .find(|m| m.name == "inner_nested")
            .expect("inner_nested");
        assert_eq!(inner.loop_depth, Some(1));
        assert_eq!(inner.transitive_loop_depth, Some(1));

        for php in p1.methods.iter().filter(|m| m.name == "legacy_batch") {
            assert_eq!(php.loop_depth, None);
            assert_eq!(php.transitive_loop_depth, None);
        }

        assert!(
            p1.calls
                .iter()
                .any(|c| c.from_method.contains("outer_nested")
                    && c.to_method.contains("inner_nested")
                    && c.in_loop_depth == 1),
            "expected outer_nested -> inner_nested with in_loop_depth == 1: {:?}",
            p1.calls
        );
        assert!(
            p1.accesses_table
                .iter()
                .any(|a| a.service == "compose.yaml::orders" && a.table_id == "items"),
            "expected compose.yaml::orders -> items table access: {:?}",
            p1.accesses_table
        );
    }

    #[test]
    fn payload_records_service_self_calls_with_self_call_flag() {
        let root = fixture("fixtures/deep-analysis/service-coupling/direct-self-call");
        let loaded = load_config(None, &root).expect("load config");
        let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analyze");
        let payload = build_rich_graph_payload(&root, &run.config, &run.graph).expect("payload");

        assert!(
            payload
                .calls_service
                .iter()
                .any(|c| c.self_call && c.from_service == c.to_service),
            "expected self_call edge in direct-self-call fixture: {:?}",
            payload.calls_service
        );
    }
}
