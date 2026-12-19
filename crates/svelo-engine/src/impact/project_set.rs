//! Single-project and multi-repo Project Set (ADR 0024) impact orchestration (ADR 0028, Ticket 05).
use crate::api_contracts::{ApiContractReport, read_api_contracts};
use crate::impact::correlate_data::{DataCodeDomainInput, correlate_data_code_domain};
use crate::impact::correlate_service::{ServiceContractInput, correlate_service_contract_event};
use crate::impact::correlate_ui_test::{UiTestInput, correlate_ui_and_tests};
use crate::impact::graph_builder::ImpactGraph;
use crate::impact::target::{
    ImpactOptions, ResolvedSeed, SeedResolution, TargetUniverse, resolve_git_diff_seeds,
    resolve_targets,
};
use crate::impact::traverse::{RequiredAnalyzers, TraverseParams, traverse_impact};
use crate::project_set::{read_project_set, resolve_project_dirs};
use crate::test_evidence::{TestEvidenceReport, read_test_evidence};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use svelo_core::CanonicalPath;
use svelo_core::domain_model::DomainModel;
use svelo_core::{
    CallAnalysis, EdgeProvenance, Graph, ImpactEdgeRelation, ImpactEvidence, ImpactGap,
    ImpactNodeKind, ImpactReport, ImpactTarget, NodeId, NodeKind, ServiceTopology, SveloError,
    UiFlow,
};

const MIN_SET_PROJECTS: usize = 2;
const MAX_SET_PROJECTS: usize = 16;

type SourceMaps = (BTreeMap<String, Vec<NodeId>>, BTreeMap<NodeId, String>);
type SetSeedOutcome = (Vec<String>, Vec<ImpactGap>, Option<String>);

/// Analyzes cross-layer impact for a single repository root.
/// Leaves `report.projects` empty (`skip_serializing_if` omits it in JSON).
pub fn analyze_impact(root: &Path, options: &ImpactOptions) -> Result<ImpactReport, SveloError> {
    let parsed_targets = options.validate()?;
    let canonical = root.canonical()?;
    let plan = RequiredAnalyzers::plan(options, &parsed_targets);
    let mut loaded = ProjectBundle::load(&canonical, None, plan)?;
    let resolved = loaded.resolve_seeds(&canonical, &parsed_targets, options.base.as_deref())?;
    let mut graph = loaded.build_graph();
    let seed_indices = intern_seeds(&mut graph, &resolved.seeds);
    Ok(traverse_impact(
        &mut graph,
        TraverseParams {
            seeds: seed_indices,
            requested: options.targets.clone(),
            base: options.base.clone(),
            base_commit: resolved.base_commit,
            projects: Vec::new(),
            options: options.clone(),
            analyzers: loaded.analyzer_status.clone(),
            extra_gaps: resolved.gaps,
        },
    ))
}

/// Analyzes cross-layer impact from an `.svelo-set.toml` project set file (ADR 0024).
pub fn analyze_impact_set_file(
    set_file: &Path,
    options: &ImpactOptions,
) -> Result<ImpactReport, SveloError> {
    let set = read_project_set(set_file)?;
    analyze_impact_set(&set.projects, options)
}

/// Analyzes cross-layer impact across 2..=16 isolated project roots (ADR 0024 trust boundary).
pub fn analyze_impact_set(
    roots: &[PathBuf],
    options: &ImpactOptions,
) -> Result<ImpactReport, SveloError> {
    let parsed_targets = options.validate()?;
    if !(MIN_SET_PROJECTS..=MAX_SET_PROJECTS).contains(&roots.len()) {
        return Err(SveloError::Config(format!(
            "project set requires {MIN_SET_PROJECTS} to {MAX_SET_PROJECTS} projects, found {}",
            roots.len()
        )));
    }
    let resolved_dirs = resolve_project_dirs(Path::new("."), roots)
        .map_err(|reason| SveloError::Config(format!("invalid project set: {reason}")))?;
    let project_names = unique_project_names(&resolved_dirs);
    let plan = RequiredAnalyzers::plan(options, &parsed_targets);

    let mut bundles = Vec::with_capacity(resolved_dirs.len());
    for (dir, name) in resolved_dirs.iter().zip(&project_names) {
        bundles.push(ProjectBundle::load(dir, Some(name.clone()), plan)?);
    }
    let (seed_ids, extra_gaps, base_commit) = resolve_set_seeds(
        &bundles,
        &resolved_dirs,
        &parsed_targets,
        options.base.as_deref(),
    )?;
    let (mut merged, analyzers) = merge_project_graphs(&bundles);
    link_cross_project(&mut merged);
    let seed_indices = seed_ids
        .iter()
        .filter_map(|id| merged.node_index(id))
        .collect();
    Ok(traverse_impact(
        &mut merged,
        TraverseParams {
            seeds: seed_indices,
            requested: options.targets.clone(),
            base: options.base.clone(),
            base_commit,
            projects: project_names,
            options: options.clone(),
            analyzers,
            extra_gaps,
        },
    ))
}

struct ProjectBundle {
    project: Option<String>,
    graph: Option<Graph>,
    node_files: BTreeMap<NodeId, String>,
    source_nodes: BTreeMap<String, Vec<NodeId>>,
    calls: Option<CallAnalysis>,
    services: Option<ServiceTopology>,
    domain: Option<DomainModel>,
    ui_flow: Option<UiFlow>,
    contracts: Option<ApiContractReport>,
    tests: Option<TestEvidenceReport>,
    analyzer_status: BTreeMap<String, String>,
}

impl ProjectBundle {
    fn load(
        root: &Path,
        project: Option<String>,
        plan: RequiredAnalyzers,
    ) -> Result<Self, SveloError> {
        let mut status = BTreeMap::new();
        let declared = crate::config::load_config(None, root)?;
        let (graph, config, source_names) = if plan.graph || plan.calls || plan.tests {
            let run = crate::effective::analyze_run_quiet(
                root,
                &declared,
                crate::pipeline::Level::Module,
            )?;
            status.insert("graph".into(), "ready".into());
            (Some(run.graph), run.config, Some(run.source_names))
        } else {
            status.insert("graph".into(), "skipped".into());
            (None, declared.config.clone(), None)
        };
        let (source_nodes, node_files) = match &graph {
            Some(g) => build_source_maps(root, &config, g, source_names.as_ref())?,
            None => (BTreeMap::new(), BTreeMap::new()),
        };
        let calls = load_calls(root, &config, plan.calls, &mut status);
        let services = load_services(root, plan.services || plan.contracts, &mut status)?;
        let domain = load_domain(root, plan.domain, &mut status)?;
        let ui_flow = load_ui_flow(root, plan.ui_flow, &mut status)?;
        let contracts = load_contracts(root, services.as_ref(), plan.contracts, &mut status);
        let tests = load_tests(root, &config, graph.as_ref(), plan.tests, &mut status);
        Ok(Self {
            project,
            graph,
            node_files,
            source_nodes,
            calls,
            services,
            domain,
            ui_flow,
            contracts,
            tests,
            analyzer_status: status,
        })
    }

    fn universe(&self) -> TargetUniverse<'_> {
        TargetUniverse {
            graph: self.graph.as_ref(),
            calls: self.calls.as_ref(),
            services: self.services.as_ref(),
            domain: self.domain.as_ref(),
            ui_flow: self.ui_flow.as_ref(),
            contracts: self.contracts.as_ref(),
            graphql: self.contracts.as_ref().and_then(|c| c.graphql.as_ref()),
            source_nodes: (!self.source_nodes.is_empty()).then_some(&self.source_nodes),
        }
    }

    fn resolve_seeds(
        &mut self,
        root: &Path,
        targets: &[ImpactTarget],
        base: Option<&str>,
    ) -> Result<SeedResolution, SveloError> {
        let u = self.universe();
        let mut seeds = resolve_targets(&u, targets)?;
        let mut gaps = Vec::new();
        let mut base_commit = None;
        if let Some(git_ref) = base {
            let diff = resolve_git_diff_seeds(root, git_ref, &u)?;
            base_commit = diff.base_commit;
            seeds.extend(diff.seeds);
            gaps.extend(diff.gaps);
        }
        seeds.sort();
        seeds.dedup();
        Ok(SeedResolution {
            seeds,
            gaps,
            base_commit,
        })
    }

    fn build_graph(&self) -> ImpactGraph {
        let mut out = ImpactGraph::new(self.project.clone());
        correlate_data_code_domain(
            &mut out,
            &DataCodeDomainInput {
                graph: self.graph.as_ref(),
                calls: self.calls.as_ref(),
                services: self.services.as_ref(),
                domain: self.domain.as_ref(),
                node_files: (!self.node_files.is_empty()).then_some(&self.node_files),
            },
        );
        correlate_service_contract_event(
            &mut out,
            &ServiceContractInput {
                services: self.services.as_ref(),
                domain: self.domain.as_ref(),
                ui_flow: self.ui_flow.as_ref(),
                contracts: self.contracts.as_ref(),
                graphql: self.contracts.as_ref().and_then(|c| c.graphql.as_ref()),
            },
        );
        correlate_ui_and_tests(
            &mut out,
            &UiTestInput {
                ui_flow: self.ui_flow.as_ref(),
                graph: self.graph.as_ref(),
                tests: self.tests.as_ref(),
            },
        );
        out
    }
}

fn load_calls(
    root: &Path,
    config: &svelo_core::Config,
    needed: bool,
    status: &mut BTreeMap<String, String>,
) -> Option<CallAnalysis> {
    if !needed {
        status.insert("calls".into(), "skipped".into());
        return None;
    }
    let calls = svelo_semantic::analyze_calls(root, config);
    status.insert("calls".into(), calls.status.clone());
    Some(calls)
}

fn load_services(
    root: &Path,
    needed: bool,
    status: &mut BTreeMap<String, String>,
) -> Result<Option<ServiceTopology>, SveloError> {
    if !needed {
        status.insert("services".into(), "skipped".into());
        return Ok(None);
    }
    let topo = svelo_services::analyze_services(root)?;
    let state = if topo.complete { "ready" } else { "partial" };
    status.insert("services".into(), state.into());
    Ok(Some(topo))
}

fn load_domain(
    root: &Path,
    needed: bool,
    status: &mut BTreeMap<String, String>,
) -> Result<Option<DomainModel>, SveloError> {
    if !needed {
        status.insert("domain".into(), "skipped".into());
        return Ok(None);
    }
    let model = crate::domain_model::analyze(root)?;
    let state = if model.complete { "ready" } else { "partial" };
    status.insert("domain".into(), state.into());
    Ok(Some(model))
}

fn load_ui_flow(
    root: &Path,
    needed: bool,
    status: &mut BTreeMap<String, String>,
) -> Result<Option<UiFlow>, SveloError> {
    if !needed {
        status.insert("ui_flow".into(), "skipped".into());
        return Ok(None);
    }
    let flow = crate::ui_flow::analyze(root)?;
    let state = if flow.complete { "ready" } else { "partial" };
    status.insert("ui_flow".into(), state.into());
    Ok(Some(flow))
}

fn load_contracts(
    root: &Path,
    services: Option<&ServiceTopology>,
    needed: bool,
    status: &mut BTreeMap<String, String>,
) -> Option<ApiContractReport> {
    if !needed {
        status.insert("contracts".into(), "skipped".into());
        return None;
    }
    let empty_topo = ServiceTopology::default();
    let report = read_api_contracts(root, services.unwrap_or(&empty_topo));
    let mapped = if report.status == "not_imported" {
        "not_applicable"
    } else {
        report.status.as_str()
    };
    status.insert("contracts".into(), mapped.into());
    Some(report)
}

fn load_tests(
    root: &Path,
    config: &svelo_core::Config,
    graph: Option<&Graph>,
    needed: bool,
    status: &mut BTreeMap<String, String>,
) -> Option<TestEvidenceReport> {
    if !needed {
        status.insert("tests".into(), "skipped".into());
        return None;
    }
    let Some(graph) = graph else {
        status.insert("tests".into(), "unavailable".into());
        return None;
    };
    let report = read_test_evidence(root, config, graph);
    status.insert("tests".into(), report.status.clone());
    Some(report)
}

fn build_source_maps(
    root: &Path,
    config: &svelo_core::Config,
    graph: &Graph,
    names: Option<&crate::pipeline::SourceNames>,
) -> Result<SourceMaps, SveloError> {
    let mut by_name = BTreeMap::<&str, Vec<NodeId>>::new();
    for node in graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::File && !n.name.ends_with("/*"))
    {
        by_name.entry(&node.name).or_default().push(node.id);
    }
    let mut source_nodes = BTreeMap::new();
    let mut node_files = BTreeMap::new();
    for file in crate::pipeline::walk_files(root, config)? {
        let entry = source_nodes
            .entry(file.rel_path.clone())
            .or_insert_with(Vec::new);
        let stripped = svelo_extract::strip_root(&file.rel_path, &config.project.source_roots);
        if let Some(name) = crate::pipeline::source_node_name(&file, &stripped, names, None)?
            && let Some(ids) = by_name.get(name.as_str())
        {
            entry.extend(ids);
            if ids.len() == 1 {
                node_files
                    .entry(ids[0])
                    .or_insert_with(|| file.rel_path.clone());
            }
        }
    }
    Ok((source_nodes, node_files))
}

fn intern_seeds(graph: &mut ImpactGraph, seeds: &[ResolvedSeed]) -> Vec<usize> {
    seeds
        .iter()
        .map(|s| graph.ensure_node(&s.id, s.kind, s.label.clone(), s.file.clone(), s.line))
        .collect()
}

fn unique_project_names(dirs: &[PathBuf]) -> Vec<String> {
    let mut counts = BTreeMap::<String, usize>::new();
    let mut out = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let base = dir
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("project")
            .to_string();
        let n = counts.entry(base.clone()).or_insert(0);
        *n += 1;
        out.push(if *n == 1 { base } else { format!("{base}-{n}") });
    }
    out
}

fn resolve_set_seeds(
    bundles: &[ProjectBundle],
    dirs: &[PathBuf],
    targets: &[ImpactTarget],
    base: Option<&str>,
) -> Result<SetSeedOutcome, SveloError> {
    let mut seed_ids = BTreeSet::new();
    for target in targets {
        resolve_set_target(bundles, target, &mut seed_ids)?;
    }
    let (gaps, base_commit) = match base {
        Some(git_ref) => resolve_set_diff(bundles, dirs, git_ref, &mut seed_ids),
        None => (Vec::new(), None),
    };
    Ok((seed_ids.into_iter().collect(), gaps, base_commit))
}

fn resolve_set_target(
    bundles: &[ProjectBundle],
    target: &ImpactTarget,
    seed_ids: &mut BTreeSet<String>,
) -> Result<(), SveloError> {
    let (scoped_proj, inner_target) = split_project_target(target);
    let mut matched = false;
    for bundle in bundles {
        let prefix = bundle.project.as_deref().unwrap_or("project");
        if scoped_proj.is_some_and(|p| p != prefix) {
            continue;
        }
        match resolve_targets(&bundle.universe(), std::slice::from_ref(&inner_target)) {
            Ok(resolved) => {
                for seed in resolved {
                    seed_ids.insert(format!("{prefix}::{}", seed.id));
                    matched = true;
                }
            }
            Err(e) if e.to_string().contains("ambiguous") => return Err(e),
            Err(_) => {}
        }
    }
    if matched {
        Ok(())
    } else {
        Err(SveloError::Analysis(format!(
            "unresolved impact target `{}` across project set",
            target.canonical_id()
        )))
    }
}

fn resolve_set_diff(
    bundles: &[ProjectBundle],
    dirs: &[PathBuf],
    git_ref: &str,
    seed_ids: &mut BTreeSet<String>,
) -> (Vec<ImpactGap>, Option<String>) {
    let mut gaps = Vec::new();
    let mut base_commit = None;
    for (bundle, dir) in bundles.iter().zip(dirs) {
        let Ok(diff) = resolve_git_diff_seeds(dir, git_ref, &bundle.universe()) else {
            continue;
        };
        if base_commit.is_none() {
            base_commit = diff.base_commit;
        }
        let prefix = bundle.project.as_deref().unwrap_or("project");
        for seed in diff.seeds {
            seed_ids.insert(format!("{prefix}::{}", seed.id));
        }
        for mut g in diff.gaps {
            g.project = Some(prefix.to_string());
            gaps.push(g);
        }
    }
    (gaps, base_commit)
}

fn split_project_target(target: &ImpactTarget) -> (Option<&str>, ImpactTarget) {
    if let ImpactTarget::Unprefixed(raw) = target
        && let Some((proj, rest)) = raw.split_once("::")
        && let Ok(inner) = ImpactTarget::parse(rest)
    {
        return (Some(proj), inner);
    }
    (None, target.clone())
}

fn merge_project_graphs(bundles: &[ProjectBundle]) -> (ImpactGraph, BTreeMap<String, String>) {
    let mut merged = ImpactGraph::new(None);
    let mut analyzers = BTreeMap::new();
    for bundle in bundles {
        let local = bundle.build_graph();
        let proj = bundle.project.as_deref().unwrap_or("project");
        for (k, v) in &bundle.analyzer_status {
            analyzers.insert(format!("{proj}.{k}"), v.clone());
        }
        copy_graph_into(&mut merged, &local);
    }
    (merged, analyzers)
}

fn copy_graph_into(dst: &mut ImpactGraph, src: &ImpactGraph) {
    let mut map = Vec::with_capacity(src.nodes.len());
    for n in &src.nodes {
        let idx = dst.ensure_node(&n.id, n.kind, n.label.clone(), n.file.clone(), n.line);
        dst.nodes[idx].project = n.project.clone();
        for (k, v) in &n.metadata {
            dst.set_metadata(idx, k.clone(), v.clone());
        }
        map.push(idx);
    }
    for e in &src.edges {
        let from = map[e.from];
        let to = map[e.to];
        if e.evidence.is_empty() {
            dst.add_edge(from, to, e.relation, e.provenance, None);
        } else {
            for ev in &e.evidence {
                dst.add_edge(from, to, e.relation, e.provenance, Some(ev.clone()));
            }
        }
    }
    for g in &src.gaps {
        dst.gaps.push(g.clone());
    }
}

/// Correlates project-qualified graphs across repo boundaries via shared
/// tables, integration events, HTTP/GraphQL/OpenAPI and ODCS contract keys.
pub fn link_cross_project(graph: &mut ImpactGraph) {
    let mut groups = BTreeMap::<String, Vec<usize>>::new();
    for (idx, node) in graph.nodes.iter().enumerate() {
        let Some((_, local_id)) = node.id.split_once("::") else {
            continue;
        };
        if matches!(
            node.kind,
            ImpactNodeKind::Table
                | ImpactNodeKind::Column
                | ImpactNodeKind::Event
                | ImpactNodeKind::Endpoint
                | ImpactNodeKind::DataContract
                | ImpactNodeKind::ApiContract
                | ImpactNodeKind::GraphqlOperation
        ) {
            groups.entry(local_id.to_string()).or_default().push(idx);
        }
    }
    for (local_id, members) in groups {
        if members.len() < 2 {
            continue;
        }
        link_shared_key(graph, &local_id, &members);
    }
}

fn link_shared_key(graph: &mut ImpactGraph, local_id: &str, members: &[usize]) {
    let (rel, prov) = match graph.nodes[members[0]].kind {
        ImpactNodeKind::Table | ImpactNodeKind::Column => {
            (ImpactEdgeRelation::DefinesSchema, EdgeProvenance::SqlDdl)
        }
        ImpactNodeKind::Event => (
            ImpactEdgeRelation::PublishesEvent,
            EdgeProvenance::EventChain,
        ),
        ImpactNodeKind::Endpoint => (
            ImpactEdgeRelation::CallsService,
            EdgeProvenance::ServiceRoute,
        ),
        ImpactNodeKind::DataContract => (
            ImpactEdgeRelation::ConsumesContract,
            EdgeProvenance::OdcsContract,
        ),
        ImpactNodeKind::GraphqlOperation => (
            ImpactEdgeRelation::ConsumesContract,
            EdgeProvenance::GraphqlContract,
        ),
        _ => (
            ImpactEdgeRelation::ConsumesContract,
            EdgeProvenance::ApiContract,
        ),
    };
    let anchor = members[0];
    for &other in &members[1..] {
        if graph.nodes[anchor].project == graph.nodes[other].project {
            continue;
        }
        let ev = Some(ImpactEvidence {
            file: format!("project-set:{local_id}"),
            line: None,
            detail: format!("cross-project correlation on `{local_id}`"),
            project: graph.nodes[other].project.clone(),
        });
        graph.add_edge(other, anchor, rel, prov, ev.clone());
        graph.add_edge(anchor, other, rel, prov, ev);
    }
}
