//! Deterministic `svelo preflight` orchestration (F1).
//!
//! Bundles six pre-change risk signals for explicit `targets`, a Git `base` ref,
//! or the Git `staged` index in one pass:
//! 1. `layers_and_rules` — affected layers, dependency/fitness rules, and violations
//! 2. `impact` — reverse file dependents and cross-layer impact nodes
//! 3. `tests` — impacted test recommendations from `.svelo/tests.json`
//! 4. `hotspots` — correlated 5D hotspot profiles for target files
//! 5. `reviewers` — exact CODEOWNERS matches for target files
//! 6. `security` — dependency vulnerabilities, hardcoded credentials, and boundary findings

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use svelo_analysis::{compute_metrics, find_sccs};
use svelo_core::{
    CanonicalPath, Config, ConfigSource, Cut, Finding, FindingKind, GitStatus, HotspotSeverity,
    ImpactNodeKind, LayerConfig, MAX_EXPLICIT_TARGETS, NodeId, NodeKind, PREFLIGHT_SCHEMA_VERSION,
    PreflightEvidenceStatus, PreflightReport, PreflightRiskLevel, PreflightScope, PreflightSection,
    ReviewSources, Severity, SveloError, aggregate,
};
use svelo_extract::{Lang, SourceFile, strip_root};

use crate::config::LoadedConfig;
use crate::effective::{AnalysisRun, analyze_run_quiet};
use crate::fitness::evaluate_fitness_rules;
use crate::hotspot_profiles::analyze_hotspot_profiles_with_graph;
use crate::impact::{ImpactOptions, analyze_impact};
use crate::knowledge_metrics::knowledge_metrics;
use crate::ownership::{OwnershipStatus, analyze_ownership};
use crate::pipeline::{Level, NamedGraph, source_node_name, walk_files};
use crate::preflight_layers::{declared_packages, visible_module_name};
use crate::review_sources::collect_review_sources;
use crate::security::{SecurityReport, read_security};
use crate::test_evidence::{TestEvidenceReport, read_test_evidence, test_impact};

const MAX_PREFLIGHT_TARGETS: usize = 256;
const MAX_SELECTOR_BYTES: usize = 1024;
const MAX_IMPACT_DEPTH: usize = 3;
const MAX_LAYER_ITEMS: usize = 100;
const GIT_OUTPUT_LIMIT: u64 = 64 * 1024 * 1024;

/// Input parameters for [`build_preflight`]. Exactly one mode must be active:
/// non-empty `targets`, `base = Some(...)`, or `staged = true`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightRequest {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub staged: bool,
}

/// Build a deterministic preflight risk report over `root` for `request`.
#[tracing::instrument(skip_all)]
pub fn build_preflight(
    root: &Path,
    config: &Config,
    request: &PreflightRequest,
) -> Result<PreflightReport, SveloError> {
    validate_request(request)?;
    let canonical = root.canonical()?;
    let raw_scope = resolve_raw_scope(&canonical, request)?;
    let loaded = declared_loaded(config);
    let run = analyze_run_quiet(&canonical, &loaded, Level::Module)?;
    let targets = TargetSet::map_to_graph(raw_scope, &canonical, &run)?;
    let sources = collect_review_sources(
        &canonical,
        &run.config,
        NamedGraph::from((&run.graph, &run.source_names)),
        &run.config.review.git_since,
    )?;

    let mut builder = PreflightBuilder::new(&canonical, &run, &targets);
    let layers_and_rules = builder.build_layers_and_rules()?;
    let impact = builder.build_impact();
    let tests = builder.build_tests();
    let hotspots = builder.build_hotspots(&sources)?;
    let reviewers = builder.build_reviewers(&sources)?;
    let security = builder.build_security();

    let evidence_status = BTreeMap::from([
        ("hotspots".into(), hotspots.status),
        ("impact".into(), impact.status),
        ("layers_and_rules".into(), layers_and_rules.status),
        ("reviewers".into(), reviewers.status),
        ("security".into(), security.status),
        ("tests".into(), tests.status),
    ]);
    let risk_level = builder.risk.level;
    let warnings = builder.warnings;

    Ok(PreflightReport {
        schema_version: PREFLIGHT_SCHEMA_VERSION,
        risk_level,
        scope: targets.scope,
        evidence_status,
        layers_and_rules,
        impact,
        tests,
        hotspots,
        reviewers,
        security,
        warnings,
    })
}

fn validate_request(request: &PreflightRequest) -> Result<(), SveloError> {
    let modes =
        (!request.targets.is_empty()) as u8 + request.base.is_some() as u8 + request.staged as u8;
    if modes != 1 {
        return Err(SveloError::Analysis(
            "preflight requires exactly one input mode: targets, base, or staged".into(),
        ));
    }
    if request.targets.len() > MAX_PREFLIGHT_TARGETS {
        return Err(SveloError::Analysis(format!(
            "preflight accepts at most {MAX_PREFLIGHT_TARGETS} explicit targets"
        )));
    }
    for target in &request.targets {
        if target.len() > MAX_SELECTOR_BYTES || !normal_path(target) {
            return Err(SveloError::Analysis(format!(
                "invalid preflight target path: {target:?}"
            )));
        }
    }
    if let Some(base) = &request.base
        && !valid_git_ref(base)
    {
        return Err(SveloError::Analysis(format!(
            "invalid Git base reference: {base:?}"
        )));
    }
    Ok(())
}

fn normal_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('\0')
        && !value.contains('\\')
        && Path::new(value)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn valid_git_ref(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SELECTOR_BYTES
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

struct RawScope {
    mode: String,
    targets: Vec<String>,
    base: Option<String>,
    staged: bool,
    unresolved: Vec<String>,
}

fn resolve_raw_scope(root: &Path, request: &PreflightRequest) -> Result<RawScope, SveloError> {
    if let Some(base) = &request.base {
        let diff = crate::change_context::changed_files(root, base)?;
        let (mut targets, mut unresolved) = (Vec::new(), Vec::new());
        for (file, status) in diff.files {
            if status == "D" {
                unresolved.push(file);
            } else {
                targets.push(file);
            }
        }
        return Ok(RawScope {
            mode: "base".into(),
            targets,
            base: Some(base.clone()),
            staged: false,
            unresolved,
        });
    }
    if request.staged {
        let (targets, unresolved) = staged_files(root)?;
        return Ok(RawScope {
            mode: "staged".into(),
            targets,
            base: None,
            staged: true,
            unresolved,
        });
    }
    let targets: BTreeSet<String> = request.targets.iter().cloned().collect();
    Ok(RawScope {
        mode: "targets".into(),
        targets: targets.into_iter().collect(),
        base: None,
        staged: false,
        unresolved: Vec::new(),
    })
}

fn staged_files(root: &Path) -> Result<(Vec<String>, Vec<String>), SveloError> {
    let top = run_git_bounded(root, &["rev-parse", "--show-toplevel"])?;
    let top = std::str::from_utf8(&top).map_err(|e| SveloError::Analysis(e.to_string()))?;
    let repo = Path::new(top.trim_end_matches('\n')).canonical()?;
    let rel = root
        .strip_prefix(&repo)
        .map_err(|e| SveloError::Analysis(e.to_string()))?;
    let rel_str = rel
        .to_str()
        .ok_or_else(|| SveloError::Analysis("project path is not UTF-8".into()))?;
    let pathspec = if rel_str.is_empty() { "." } else { rel_str };
    let bytes = run_git_bounded(
        &repo,
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "--no-renames",
            "--",
            pathspec,
        ],
    )?;
    parse_staged_diff(&bytes, rel)
}

fn parse_staged_diff(bytes: &[u8], rel: &Path) -> Result<(Vec<String>, Vec<String>), SveloError> {
    if bytes.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    if !bytes.ends_with(&[0]) {
        return Err(SveloError::Analysis(
            "git staged diff output was not NUL-terminated".into(),
        ));
    }
    let fields: Vec<&str> = bytes[..bytes.len() - 1]
        .split(|b| *b == 0)
        .map(|s| std::str::from_utf8(s).map_err(|e| SveloError::Analysis(e.to_string())))
        .collect::<Result<_, _>>()?;
    if !fields.len().is_multiple_of(2) {
        return Err(SveloError::Analysis(
            "malformed NUL-delimited git staged diff".into(),
        ));
    }
    let (mut active, mut deleted) = (BTreeSet::new(), BTreeSet::new());
    for pair in fields.as_chunks::<2>().0 {
        let Some(within) = normalize_staged_entry(pair[1], rel)? else {
            continue;
        };
        if pair[0] == "D" {
            deleted.insert(within);
        } else {
            active.insert(within);
        }
    }
    Ok((active.into_iter().collect(), deleted.into_iter().collect()))
}

fn normalize_staged_entry(path: &str, rel: &Path) -> Result<Option<String>, SveloError> {
    if !normal_path(path) {
        return Err(SveloError::Analysis(
            "git staged diff returned a non-relative path".into(),
        ));
    }
    let within = Path::new(path)
        .strip_prefix(rel)
        .map_err(|e| SveloError::Analysis(e.to_string()))?;
    let within = within
        .to_str()
        .ok_or_else(|| SveloError::Analysis("staged path is not UTF-8".into()))?;
    if !normal_path(within)
        || within
            .split('/')
            .any(|part| part == ".svelo" || part == ".git")
    {
        return Ok(None);
    }
    Ok(Some(within.to_string()))
}

fn run_git_bounded(root: &Path, args: &[&str]) -> Result<Vec<u8>, SveloError> {
    let output = tempfile::NamedTempFile::new()?;
    let mut child = crate::git_cmd::git(root)
        .arg("--literal-pathspecs")
        .args(args)
        .stdout(output.reopen()?)
        .stderr(Stdio::null())
        .spawn()?;
    let status = svelo_flow_common::process::wait(
        &mut child,
        &[output.path()],
        Duration::from_secs(60),
        GIT_OUTPUT_LIMIT,
    )
    .map_err(|_| SveloError::Analysis("git preflight query timed out or failed".into()))?;
    if !status.success() {
        return Err(SveloError::Analysis(
            "could not inspect Git index for preflight".into(),
        ));
    }
    let mut file = output.into_file();
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(GIT_OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > GIT_OUTPUT_LIMIT {
        return Err(SveloError::Analysis(
            "git preflight output exceeded 64 MiB".into(),
        ));
    }
    Ok(bytes)
}

fn declared_loaded(config: &Config) -> LoadedConfig {
    let mut sources = BTreeMap::new();
    if config.project.languages != ["auto"] {
        sources.insert("project".into(), ConfigSource::Declared);
    }
    sources.insert("modules".into(), ConfigSource::Declared);
    if !config.layers.is_empty() || !config.derive_layers {
        sources.insert("layers".into(), ConfigSource::Declared);
    }
    LoadedConfig {
        config: config.clone(),
        sources,
    }
}

fn compile_globs(label: &str, patterns: &[String]) -> Result<GlobSet, SveloError> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob =
            Glob::new(pattern).map_err(|err| SveloError::Config(format!("{label}: {err}")))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|err| SveloError::Config(err.to_string()))
}

struct GraphFileIndex<'a> {
    by_name: BTreeMap<&'a str, NodeId>,
    file_to_node: BTreeMap<String, NodeId>,
    node_to_file: BTreeMap<NodeId, String>,
    /// Files whose language allows several namespaces per file.
    namespaced: Vec<(NodeId, SourceFile)>,
}

impl<'a> GraphFileIndex<'a> {
    fn build(root: &Path, run: &'a AnalysisRun) -> Result<Self, SveloError> {
        let by_name: BTreeMap<&'a str, NodeId> = run
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::File)
            .map(|n| (n.name.as_str(), n.id))
            .collect();
        let (mut file_to_node, mut node_to_file) = (BTreeMap::new(), BTreeMap::new());
        let mut namespaced = Vec::new();
        for file in walk_files(root, &run.config)? {
            let stripped = strip_root(&file.rel_path, &run.config.project.source_roots);
            if let Some(name) = source_node_name(&file, &stripped, Some(&run.source_names), None)?
                && let Some(&id) = by_name.get(name.as_str())
            {
                if matches!(file.lang, Lang::CSharp | Lang::Php) {
                    namespaced.push((id, file.clone()));
                }
                file_to_node.insert(file.rel_path.clone(), id);
                node_to_file.entry(id).or_insert(file.rel_path);
            }
        }
        Ok(Self {
            by_name,
            file_to_node,
            node_to_file,
            namespaced,
        })
    }

    fn lookup(&self, target: &str) -> Option<NodeId> {
        self.file_to_node
            .get(target)
            .copied()
            .or_else(|| self.by_name.get(target).copied())
    }
}

struct TargetSet {
    scope: PreflightScope,
    node_ids: BTreeSet<NodeId>,
    node_names: BTreeSet<String>,
    test_targets: BTreeSet<String>,
    view_nodes: BTreeSet<String>,
    declared_packages: BTreeSet<String>,
    files: BTreeSet<String>,
    node_to_file: BTreeMap<NodeId, String>,
}

impl TargetSet {
    fn map_to_graph(raw: RawScope, root: &Path, run: &AnalysisRun) -> Result<Self, SveloError> {
        let index = GraphFileIndex::build(root, run)?;
        let mut set = Self {
            scope: PreflightScope {
                mode: raw.mode,
                targets: raw.targets.clone(),
                base: raw.base,
                staged: raw.staged,
                unresolved_targets: raw.unresolved,
            },
            node_ids: BTreeSet::new(),
            node_names: BTreeSet::new(),
            test_targets: BTreeSet::new(),
            view_nodes: BTreeSet::new(),
            declared_packages: BTreeSet::new(),
            files: BTreeSet::new(),
            node_to_file: index.node_to_file.clone(),
        };
        for target in &raw.targets {
            set.register_target(target, root, run, &index);
        }
        let namespaced = index
            .namespaced
            .iter()
            .filter(|(id, _)| set.node_ids.contains(id));
        set.declared_packages = declared_packages(root, run, namespaced.map(|(_, file)| file));
        set.scope.unresolved_targets.sort();
        set.scope.unresolved_targets.dedup();
        Ok(set)
    }

    fn register_target(
        &mut self,
        target: &str,
        root: &Path,
        run: &AnalysisRun,
        index: &GraphFileIndex<'_>,
    ) {
        self.files.insert(target.to_string());
        if let Some(id) = index.lookup(target) {
            self.node_ids.insert(id);
            if let Some(name) = run.graph.node_name(id) {
                self.node_names.insert(name.to_string());
                self.test_targets.insert(name.to_string());
            } else {
                self.test_targets.insert(target.to_string());
            }
            if let Some(file) = self.node_to_file.get(&id) {
                self.files.insert(file.clone());
            }
            if let Some(view_name) =
                visible_module_name(&run.graph, id, run.config.modules.depth as usize)
            {
                self.view_nodes.insert(view_name);
            }
        } else {
            self.test_targets.insert(target.to_string());
            if !root
                .join(target)
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
            {
                self.scope.unresolved_targets.push(target.to_string());
            }
        }
    }

    fn matches_finding(&self, finding: &Finding) -> bool {
        if !finding.evidence.is_empty() {
            let evidence_hit = finding
                .evidence
                .iter()
                .any(|ev| self.files.contains(&ev.file) || self.node_names.contains(&ev.file));
            if evidence_hit {
                return true;
            }
            return finding.nodes.iter().any(|n| self.node_names.contains(n));
        }
        finding
            .nodes
            .iter()
            .any(|n| self.node_names.contains(n) || self.view_nodes.contains(n))
    }

    fn status_for_scope(&self) -> PreflightEvidenceStatus {
        if self.scope.unresolved_targets.is_empty() {
            PreflightEvidenceStatus::Ready
        } else {
            PreflightEvidenceStatus::Partial
        }
    }
}

struct RiskAccumulator {
    level: PreflightRiskLevel,
}

impl RiskAccumulator {
    fn new() -> Self {
        Self {
            level: PreflightRiskLevel::Low,
        }
    }

    fn raise(&mut self, candidate: PreflightRiskLevel) {
        if candidate > self.level {
            self.level = candidate;
        }
    }

    fn record_severity(&mut self, severity: Severity) {
        match severity {
            Severity::Error => self.raise(PreflightRiskLevel::High),
            Severity::Warning => self.raise(PreflightRiskLevel::Medium),
            Severity::Info => {}
        }
    }

    fn record_security_severity(&mut self, severity: &str) {
        match severity.to_ascii_lowercase().as_str() {
            "critical" => self.raise(PreflightRiskLevel::Critical),
            "high" => self.raise(PreflightRiskLevel::High),
            "medium" | "moderate" => self.raise(PreflightRiskLevel::Medium),
            _ => {}
        }
    }

    fn record_hotspot(&mut self, severity: HotspotSeverity) {
        match severity {
            HotspotSeverity::Critical | HotspotSeverity::High => {
                self.raise(PreflightRiskLevel::High);
            }
            HotspotSeverity::Medium => self.raise(PreflightRiskLevel::Medium),
            HotspotSeverity::Low => {}
        }
    }
}

struct PreflightBuilder<'a> {
    root: &'a Path,
    run: &'a AnalysisRun,
    targets: &'a TargetSet,
    risk: RiskAccumulator,
    warnings: Vec<String>,
}

impl<'a> PreflightBuilder<'a> {
    fn new(root: &'a Path, run: &'a AnalysisRun, targets: &'a TargetSet) -> Self {
        Self {
            root,
            run,
            targets,
            risk: RiskAccumulator::new(),
            warnings: Vec::new(),
        }
    }

    fn build_layers_and_rules(&mut self) -> Result<PreflightSection, SveloError> {
        let matched_layers = self.matched_layers()?;
        let (mut items, violation_count) = self.collect_rule_findings()?;
        self.append_layer_and_dep_policies(&matched_layers, &mut items)?;
        let layer_list = if matched_layers.is_empty() {
            "unconstrained".to_string()
        } else {
            matched_layers.into_iter().collect::<Vec<_>>().join(", ")
        };
        Ok(PreflightSection {
            status: self.targets.status_for_scope(),
            summary: format!("{violation_count} rule finding(s); layers: {layer_list}"),
            count: Some(violation_count),
            items,
        })
    }

    fn matched_layers(&self) -> Result<BTreeSet<String>, SveloError> {
        let sets: Vec<GlobSet> = self
            .run
            .config
            .layers
            .iter()
            .map(|l| compile_globs(&format!("layers[{}].contains", l.name), &l.contains))
            .collect::<Result<_, _>>()?;
        let mut matched = BTreeSet::new();
        for name in self
            .targets
            .node_names
            .iter()
            .chain(&self.targets.view_nodes)
        {
            if let Some(layer) = layer_for_name(&self.run.config.layers, &sets, name) {
                matched.insert(layer.name.clone());
            }
        }
        Ok(matched)
    }

    fn collect_rule_findings(&mut self) -> Result<(Vec<String>, usize), SveloError> {
        let mut findings = self.run.report.findings.clone();
        match evaluate_fitness_rules(
            self.root,
            &self.run.config,
            &self.run.graph,
            &self.run.report,
        ) {
            Ok(extra) => findings.extend(extra),
            Err(err) => self.warnings.push(format!("fitness rules skipped: {err}")),
        }
        let mut items = BTreeSet::new();
        let mut count = 0usize;
        // The report's layer findings are capped samples; `violations` replaces them.
        for finding in findings.iter().filter(|f| {
            !matches!(
                f.kind,
                FindingKind::LayerUnranked | FindingKind::LayerViolation
            ) && self.targets.matches_finding(f)
        }) {
            count += 1;
            self.risk.record_severity(finding.severity);
            items.insert(format_finding(finding));
        }
        let layer = crate::preflight_layers::violations(
            self.run,
            &self.targets.node_ids,
            &self.targets.declared_packages,
        )?;
        for (index, finding) in layer.iter().enumerate() {
            count += 1;
            self.risk.record_severity(finding.severity);
            if index < MAX_LAYER_ITEMS {
                items.insert(format_finding(finding));
            }
        }
        if let Some(rest @ 1..) = layer.len().checked_sub(MAX_LAYER_ITEMS) {
            items.insert(format!("{rest} more layer violation(s) not listed"));
        }
        Ok((items.into_iter().collect(), count))
    }

    fn append_layer_and_dep_policies(
        &self,
        matched_layers: &BTreeSet<String>,
        items: &mut Vec<String>,
    ) -> Result<(), SveloError> {
        for layer_name in matched_layers {
            if let Some(layer) = self
                .run
                .config
                .layers
                .iter()
                .find(|l| &l.name == layer_name)
            {
                let allowed = if layer.may_depend_on.is_empty() {
                    "none".to_string()
                } else {
                    layer.may_depend_on.join(", ")
                };
                items.push(format!("layer {layer_name} (may_depend_on: {allowed})"));
            }
        }
        let candidates: Vec<&str> = self
            .targets
            .node_names
            .iter()
            .chain(&self.targets.view_nodes)
            .map(String::as_str)
            .collect();
        for rule in &self.run.config.dependency_rules {
            let from = compile_globs("dependency_rules.from", &rule.from)?;
            let to = compile_globs("dependency_rules.to", &rule.to)?;
            if candidates
                .iter()
                .any(|c| from.is_match(c) || to.is_match(c))
            {
                items.push(format!("dependency_rule {}", rule.name));
            }
        }
        Ok(())
    }

    fn build_impact(&mut self) -> PreflightSection {
        let mut reverse = BTreeMap::<NodeId, Vec<NodeId>>::new();
        for edge in &self.run.graph.edges {
            reverse.entry(edge.to).or_default().push(edge.from);
        }
        let mut visited = self.targets.node_ids.clone();
        let mut queue: VecDeque<(NodeId, usize)> =
            self.targets.node_ids.iter().map(|id| (*id, 0)).collect();
        let mut dependents = BTreeSet::new();
        while let Some((node, depth)) = queue.pop_front() {
            if depth >= MAX_IMPACT_DEPTH {
                continue;
            }
            for &caller in reverse.get(&node).into_iter().flatten() {
                if visited.insert(caller) {
                    let label = self.display_node(caller);
                    dependents.insert(format!("dependent (code, hop {}): {label}", depth + 1));
                    queue.push_back((caller, depth + 1));
                }
            }
        }
        let cross_layer = self.collect_cross_layer_impact(&mut dependents);
        if cross_layer || dependents.len() >= 5 {
            self.risk.raise(PreflightRiskLevel::Medium);
        }
        let items: Vec<String> = dependents.into_iter().collect();
        PreflightSection {
            status: self.targets.status_for_scope(),
            summary: format!("{} impacted dependent/artifact(s)", items.len()),
            count: Some(items.len()),
            items,
        }
    }

    fn display_node(&self, id: NodeId) -> String {
        self.targets
            .node_to_file
            .get(&id)
            .cloned()
            .or_else(|| self.run.graph.node_name(id).map(str::to_string))
            .unwrap_or_else(|| format!("node:{}", id.0))
    }

    fn collect_cross_layer_impact(&self, items: &mut BTreeSet<String>) -> bool {
        let file_targets: Vec<String> = self
            .targets
            .node_ids
            .iter()
            .filter_map(|id| self.targets.node_to_file.get(id))
            .take(MAX_EXPLICIT_TARGETS)
            .map(|f| format!("file:{f}"))
            .collect();
        if file_targets.is_empty() {
            return false;
        }
        let opts = ImpactOptions {
            targets: file_targets,
            max_depth: MAX_IMPACT_DEPTH,
            ..Default::default()
        };
        let Ok(report) = analyze_impact(self.root, &opts) else {
            return false;
        };
        let mut cross_layer = false;
        for node in &report.nodes {
            if matches!(
                node.kind,
                ImpactNodeKind::File | ImpactNodeKind::Symbol | ImpactNodeKind::Test
            ) {
                continue;
            }
            cross_layer = true;
            items.insert(format!(
                "cross-layer ({}): {}",
                node.layer.as_str(),
                node.id
            ));
        }
        cross_layer
    }

    fn build_tests(&mut self) -> PreflightSection {
        let evidence = read_test_evidence(self.root, &self.run.config, &self.run.graph);
        match evidence.status.as_str() {
            "not_imported" => PreflightSection {
                status: PreflightEvidenceStatus::NotImported,
                summary: "Test evidence not imported (.svelo/tests.json missing).".into(),
                count: None,
                items: Vec::new(),
            },
            "ready" | "partial" | "stale" => self.build_test_impact_section(&evidence),
            _ => PreflightSection {
                status: PreflightEvidenceStatus::Unavailable,
                summary: "Test evidence unavailable or unreadable.".into(),
                count: None,
                items: Vec::new(),
            },
        }
    }

    fn build_test_impact_section(&mut self, evidence: &TestEvidenceReport) -> PreflightSection {
        let test_targets: Vec<String> = self
            .targets
            .test_targets
            .iter()
            .take(MAX_PREFLIGHT_TARGETS + 1)
            .cloned()
            .collect();
        let impact = test_impact(&self.run.graph, evidence, &test_targets);
        if impact.status == "unavailable" {
            let reason = impact
                .diagnostics
                .last()
                .cloned()
                .unwrap_or_else(|| "test impact analysis unavailable".into());
            self.warnings.push(format!("tests: {reason}"));
            return PreflightSection {
                status: PreflightEvidenceStatus::Unavailable,
                summary: format!("Test impact unavailable: {reason}"),
                count: None,
                items: Vec::new(),
            };
        }
        let items: Vec<String> = impact
            .selected
            .iter()
            .map(|m| format!("{} ({}, {})", m.name, m.reason, m.outcome))
            .collect();
        if evidence.status == "stale" {
            return PreflightSection {
                status: PreflightEvidenceStatus::Stale,
                summary: format!(
                    "Test evidence is stale ({} mapped source(s) changed since import).",
                    impact.stale_tests
                ),
                count: (!items.is_empty()).then_some(items.len()),
                items,
            };
        }
        let status = if impact.status == "ready"
            || (impact.status == "not_requested"
                && evidence.status == "ready"
                && self.targets.scope.unresolved_targets.is_empty())
        {
            PreflightEvidenceStatus::Ready
        } else {
            PreflightEvidenceStatus::Partial
        };
        PreflightSection {
            status,
            summary: format!("{} recommended test(s) from imported mappings", items.len()),
            count: Some(items.len()),
            items,
        }
    }

    fn build_hotspots(&mut self, sources: &ReviewSources) -> Result<PreflightSection, SveloError> {
        let knowledge = knowledge_metrics(
            self.root,
            &self.run.config,
            NamedGraph::from((&self.run.graph, &self.run.source_names)),
        )?;
        let file_view = aggregate(&self.run.graph, &Cut::at_depth(&self.run.graph, usize::MAX));
        let sccs = find_sccs(&file_view);
        let metrics = compute_metrics(&file_view, &sccs);
        let thresholds = self
            .run
            .config
            .review
            .hotspot_thresholds
            .clone()
            .unwrap_or_default();
        let report = analyze_hotspot_profiles_with_graph(
            &self.run.graph,
            sources,
            &knowledge,
            &metrics,
            None,
            &thresholds,
        );
        let mut items = Vec::new();
        for profile in report
            .profiles
            .iter()
            .filter(|p| self.targets.node_names.contains(&p.node))
        {
            self.risk.record_hotspot(profile.severity);
            let sev = hotspot_severity_label(profile.severity);
            items.push(format!(
                "{} ({sev}, score {:.2})",
                profile.node, profile.score
            ));
        }
        let git_ok = sources.git.status == GitStatus::Available;
        if !git_ok && items.is_empty() {
            return Ok(PreflightSection {
                status: PreflightEvidenceStatus::Unavailable,
                summary: "Git history unavailable; 5D hotspot metrics unmeasured.".into(),
                count: None,
                items,
            });
        }
        let status = if git_ok && report.unmeasured_dimensions.is_empty() {
            PreflightEvidenceStatus::Ready
        } else {
            PreflightEvidenceStatus::Partial
        };
        Ok(PreflightSection {
            status,
            summary: format!("{} target hotspot(s) identified", items.len()),
            count: Some(items.len()),
            items,
        })
    }

    fn build_reviewers(&mut self, sources: &ReviewSources) -> Result<PreflightSection, SveloError> {
        let ownership = analyze_ownership(
            self.root,
            &self.run.graph,
            sources,
            &self.run.config.ownership_rules,
        )?;
        if ownership.status != OwnershipStatus::Available {
            return Ok(PreflightSection {
                status: PreflightEvidenceStatus::Unavailable,
                summary: "CODEOWNERS unavailable; reviewers unknown.".into(),
                count: None,
                items: Vec::new(),
            });
        }
        let mut by_owner = BTreeMap::<String, BTreeSet<String>>::new();
        for assignment in &ownership.assignments {
            let matched = self.targets.node_ids.contains(&assignment.node_id)
                || assignment
                    .path
                    .as_deref()
                    .is_some_and(|path| self.targets.files.contains(path));
            if !matched {
                continue;
            }
            let label = assignment
                .path
                .clone()
                .unwrap_or_else(|| assignment.name.clone());
            for owner in &assignment.owners {
                by_owner
                    .entry(owner.clone())
                    .or_default()
                    .insert(label.clone());
            }
        }
        for finding in ownership
            .findings
            .iter()
            .filter(|f| self.targets.matches_finding(f))
        {
            self.risk.record_severity(finding.severity);
        }
        let items: Vec<String> = by_owner
            .into_iter()
            .map(|(owner, files)| {
                let list: Vec<String> = files.into_iter().collect();
                format!("{owner} ({})", list.join(", "))
            })
            .collect();
        Ok(PreflightSection {
            status: self.targets.status_for_scope(),
            summary: format!("{} CODEOWNERS reviewer(s) matched", items.len()),
            count: Some(items.len()),
            items,
        })
    }

    fn build_security(&mut self) -> PreflightSection {
        let report = read_security(self.root, &self.run.config);
        let mut items = BTreeSet::new();
        self.collect_security_items(&report, &mut items);
        security_section_from_status(&report.status, items.into_iter().collect())
    }

    fn collect_security_items(&mut self, report: &SecurityReport, items: &mut BTreeSet<String>) {
        for finding in &report.findings {
            let matched: Vec<&str> = finding
                .targets
                .iter()
                .filter(|t| self.targets.files.contains(t.as_str()))
                .map(String::as_str)
                .collect();
            if !matched.is_empty() {
                self.risk.record_security_severity(&finding.severity);
                items.insert(format!(
                    "[{}] {} ({}@{} in {})",
                    finding.severity,
                    finding.id,
                    finding.package,
                    finding.installed_version,
                    matched.join(", ")
                ));
            }
        }
        for cfg in &report.configuration {
            if self.targets.files.contains(&cfg.file) {
                self.risk.record_security_severity(&cfg.severity);
                items.insert(format!(
                    "[{}] {} at {}:{}",
                    cfg.severity, cfg.rule, cfg.file, cfg.line
                ));
            }
        }
        for bf in &report.boundary_findings {
            let hit = bf.evidence.iter().any(|ev| {
                self.targets.files.contains(&ev.file) || self.targets.node_names.contains(&ev.file)
            });
            if hit {
                self.risk.record_security_severity(&bf.severity);
                items.insert(format!(
                    "[{}] {} ({}): {}",
                    bf.severity, bf.rule, bf.subject, bf.message
                ));
            }
        }
    }
}

fn format_finding(finding: &Finding) -> String {
    let detail = finding
        .message
        .as_deref()
        .filter(|m| !m.is_empty())
        .map(|m| format!(" — {m}"))
        .unwrap_or_default();
    format!(
        "[{}] {}: {}{detail}",
        severity_label(finding.severity),
        finding.id,
        finding.nodes.join(" -> ")
    )
}

fn security_section_from_status(raw_status: &str, items: Vec<String>) -> PreflightSection {
    match raw_status {
        "stale" => PreflightSection {
            status: PreflightEvidenceStatus::Stale,
            summary: "Dependency security snapshot is stale; re-run svelo security.".into(),
            count: (!items.is_empty()).then_some(items.len()),
            items,
        },
        "not_scanned" if items.is_empty() => PreflightSection {
            status: PreflightEvidenceStatus::NotImported,
            summary: "Dependency security scan not imported (.svelo/security.json missing).".into(),
            count: None,
            items,
        },
        "not_scanned" => PreflightSection {
            status: PreflightEvidenceStatus::Partial,
            summary: format!(
                "{} static security finding(s); dependency scan not imported",
                items.len()
            ),
            count: Some(items.len()),
            items,
        },
        "ready" => PreflightSection {
            status: PreflightEvidenceStatus::Ready,
            summary: format!("{} target security finding(s)", items.len()),
            count: Some(items.len()),
            items,
        },
        "partial" => PreflightSection {
            status: PreflightEvidenceStatus::Partial,
            summary: format!("{} target security finding(s) (partial scan)", items.len()),
            count: Some(items.len()),
            items,
        },
        _ if items.is_empty() => PreflightSection {
            status: PreflightEvidenceStatus::Unavailable,
            summary: "Security evidence unavailable or unreadable.".into(),
            count: None,
            items,
        },
        _ => PreflightSection {
            status: PreflightEvidenceStatus::Partial,
            summary: format!(
                "{} static security finding(s); snapshot unavailable",
                items.len()
            ),
            count: Some(items.len()),
            items,
        },
    }
}

fn layer_for_name<'a>(
    layers: &'a [LayerConfig],
    sets: &[GlobSet],
    name: &str,
) -> Option<&'a LayerConfig> {
    sets.iter()
        .position(|set| set.is_match(name))
        .map(|idx| &layers[idx])
}

fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

fn hotspot_severity_label(severity: HotspotSeverity) -> &'static str {
    match severity {
        HotspotSeverity::Critical => "critical",
        HotspotSeverity::High => "high",
        HotspotSeverity::Medium => "medium",
        HotspotSeverity::Low => "low",
    }
}

#[cfg(test)]
mod decoupling_tests;

#[cfg(test)]
mod characterization_tests {
    use std::fs;
    use std::path::Path;

    use svelo_core::{Config, LayerConfig, PreflightEvidenceStatus, PreflightRiskLevel};
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    use super::{PreflightRequest, build_preflight};

    fn write_file(root: &Path, rel: &str, contents: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn ts_config(layers: Vec<LayerConfig>) -> Config {
        let mut cfg = Config {
            derive_layers: false,
            layers,
            ..Config::default()
        };
        cfg.project.source_roots = vec!["src".into()];
        cfg.project.languages = vec!["ts".into()];
        cfg.modules.depth = 1;
        cfg
    }

    fn setup_nm_preflight_repo(root: &Path, n_apps: usize, m_domains: usize) -> Config {
        for j in 0..m_domains {
            write_file(
                root,
                &format!("src/domain/d_{j}.ts"),
                &format!("export const dom_{j} = () => {j};\n"),
            );
        }
        for i in 0..n_apps {
            let mut body = String::new();
            for j in 0..m_domains {
                body.push_str(&format!("import {{ dom_{j} }} from '../domain/d_{j}';\n"));
            }
            body.push_str(&format!("export const app_{i} = () => dom_0() + {i};\n"));
            write_file(root, &format!("src/app/a_{i}.ts"), &body);
        }
        ts_config(vec![
            LayerConfig {
                name: "app".into(),
                contains: vec!["app/**".into()],
                may_depend_on: vec!["domain".into()],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "domain".into(),
                contains: vec!["domain/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
        ])
    }

    // SPEC: R6
    #[test]
    fn preflight_characterization_preserves_layers_impact_reviewers_utf8_and_rejects_bad_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let utf8_app = "src/app/café_€_🦀.ts";
        write_file(
            dir.path(),
            utf8_app,
            "import { money } from '../domain/money';\nimport { secret } from '../forbidden/secret';\nexport const run = () => money() + secret();\n",
        );
        write_file(
            dir.path(),
            "src/domain/money.ts",
            "export const money = () => 42;\n",
        );
        write_file(
            dir.path(),
            "src/forbidden/secret.ts",
            "export const secret = () => 99;\n",
        );
        write_file(
            dir.path(),
            "src/other/money_lookalike.ts",
            "export const money = () => 0;\n",
        );
        write_file(
            dir.path(),
            ".github/CODEOWNERS",
            "src/domain/** @team-domain\nsrc/other/** @team-other\n",
        );
        let cfg = ts_config(vec![
            LayerConfig {
                name: "app".into(),
                contains: vec!["app/**".into()],
                may_depend_on: vec!["domain".into()],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "domain".into(),
                contains: vec!["domain/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "forbidden".into(),
                contains: vec!["forbidden/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "other".into(),
                contains: vec!["other/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
        ]);

        let app_req = PreflightRequest {
            targets: vec![utf8_app.into()],
            base: None,
            staged: false,
        };
        let app_report = build_preflight(dir.path(), &cfg, &app_req).unwrap();
        let app_repeat = build_preflight(dir.path(), &cfg, &app_req).unwrap();
        assert_eq!(
            serde_json::to_string(&app_report).unwrap(),
            serde_json::to_string(&app_repeat).unwrap()
        );
        assert!(app_report.risk_level >= PreflightRiskLevel::High);
        assert_eq!(
            app_report.layers_and_rules.status,
            PreflightEvidenceStatus::Ready
        );
        assert_eq!(
            app_report.tests.status,
            PreflightEvidenceStatus::NotImported
        );
        assert_eq!(
            app_report.security.status,
            PreflightEvidenceStatus::NotImported
        );
        assert!(
            !app_report
                .reviewers
                .items
                .iter()
                .any(|item| item.contains("@team-other"))
        );

        let domain_req = PreflightRequest {
            targets: vec!["src/domain/money.ts".into()],
            base: None,
            staged: false,
        };
        let domain_report = build_preflight(dir.path(), &cfg, &domain_req).unwrap();
        assert!(
            domain_report
                .impact
                .items
                .iter()
                .any(|item| item.contains("café_€_🦀.ts")),
            "reverse dependent UTF-8 file must appear in impact: {:?}",
            domain_report.impact
        );
        assert_eq!(
            domain_report.reviewers.status,
            PreflightEvidenceStatus::Ready
        );
        assert!(
            domain_report
                .reviewers
                .items
                .iter()
                .any(|item| item.contains("@team-domain"))
        );
        assert!(
            !domain_report
                .reviewers
                .items
                .iter()
                .any(|item| item.contains("@team-other")),
            "lookalike owner must not leak into reviewers"
        );

        let oversized = format!("src/{}.ts", "a".repeat(1025));
        for bad_target in [
            "../outside.ts",
            "/etc/passwd",
            "src/a\0b.ts",
            "",
            oversized.as_str(),
        ] {
            let req = PreflightRequest {
                targets: vec![bad_target.into()],
                base: None,
                staged: false,
            };
            assert!(build_preflight(dir.path(), &cfg, &req).is_err());
        }
        assert!(
            build_preflight(
                dir.path(),
                &cfg,
                &PreflightRequest {
                    targets: vec![],
                    base: Some("--upload-pack=id".into()),
                    staged: false,
                }
            )
            .is_err()
        );
        assert!(build_preflight(dir.path(), &cfg, &PreflightRequest::default()).is_err());
        assert!(
            build_preflight(
                dir.path(),
                &cfg,
                &PreflightRequest {
                    targets: vec!["src/domain/money.ts".into()],
                    base: None,
                    staged: true,
                }
            )
            .is_err()
        );
    }

    // SPEC: R6
    #[test]
    fn preflight_scales_linearly_on_graph_size_and_target_path_length() {
        let dir_small = tempfile::tempdir().unwrap();
        let dir_large = tempfile::tempdir().unwrap();
        let cfg_small = setup_nm_preflight_repo(dir_small.path(), 8, 4);
        let cfg_large = setup_nm_preflight_repo(dir_large.path(), 16, 4);
        let req = PreflightRequest {
            targets: vec!["src/domain/d_0.ts".into()],
            base: None,
            staged: false,
        };
        let (nm_small, nm_large) = fastest_pair(
            3,
            || {
                let r = build_preflight(dir_small.path(), &cfg_small, &req).unwrap();
                std::hint::black_box(r.impact.items.len());
            },
            || {
                let r = build_preflight(dir_large.path(), &cfg_large, &req).unwrap();
                std::hint::black_box(r.impact.items.len());
            },
        );
        assert!(nm_small >= MIN_SMALL_SECS, "N*M small={nm_small}s");
        let nm_ratio = nm_large / nm_small;
        assert!(
            nm_ratio < 3.5,
            "preflight N*M scaling ratio={nm_ratio:.2} >= 3.5 (small={nm_small:.4}s, large={nm_large:.4}s)"
        );

        let dir_l1 = tempfile::tempdir().unwrap();
        let dir_l2 = tempfile::tempdir().unwrap();
        let p1 = format!("src/{}/entry.ts", "q".repeat(120));
        let p2 = format!("src/{}/entry.ts", "q".repeat(240));
        write_file(dir_l1.path(), &p1, "export const x = 1;\n");
        write_file(dir_l2.path(), &p2, "export const x = 1;\n");
        let cfg = ts_config(vec![]);
        let r1 = PreflightRequest {
            targets: vec![p1],
            base: None,
            staged: false,
        };
        let r2 = PreflightRequest {
            targets: vec![p2],
            base: None,
            staged: false,
        };
        let (l_small, l_large) = fastest_pair(
            3,
            || {
                let r = build_preflight(dir_l1.path(), &cfg, &r1).unwrap();
                std::hint::black_box(r.scope.targets.len());
            },
            || {
                let r = build_preflight(dir_l2.path(), &cfg, &r2).unwrap();
                std::hint::black_box(r.scope.targets.len());
            },
        );
        assert!(l_small >= MIN_SMALL_SECS, "L small={l_small}s");
        let l_ratio = l_large / l_small;
        assert!(
            l_ratio < 3.5,
            "preflight path-length scaling ratio={l_ratio:.2} >= 3.5 (small={l_small:.4}s, large={l_large:.4}s)"
        );
    }
}
