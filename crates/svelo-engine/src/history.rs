//! Retroactive architecture history sampling pipeline (ADR 0029).
//!
//! Runs purely static import/syntax extraction over sampled historical commits
//! using the current effective policy, without compiler helpers (`semantic_status
//! = "unmeasured"`), without mutating the working tree, and with atomic per-point
//! caching and cancellation/resume support.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use svelo_analysis::{
    Scc, check_layer_pairs, cycle_hash, find_sccs, infer_layers, lakos_metrics_with_sccs,
    layer_assignment, suggest_depth,
};
use svelo_core::{
    Config, ConfigSource, Cut, Graph, HealthIndex, LayerConfig, LayerOrigin, SharedDatastoreScope,
    SveloError, aggregate,
};

use crate::comparison::{MAX_SNAPSHOT_BYTES, MAX_SNAPSHOT_FILES};
use crate::config::LoadedConfig;
use crate::history_cache::{
    HISTORY_FRAME_SCHEMA_VERSION, HISTORY_ORIGIN_GIT, HistoryFrame, HistoryFrameEdge,
    HistoryFrameNode, MAX_FRAME_BYTES, SEMANTIC_STATUS_UNMEASURED, history_config_hash,
    load_history_snapshot_index, write_history_frame, write_history_snapshot,
};
use crate::history_git::{
    CommitSamplingResult, DEFAULT_HISTORY_MAX_POINTS, GitHistoryEvidence, HARD_HISTORY_MAX_POINTS,
    HistoryStep, RepoContext, SampledCommit, TreeMaterializer,
};
use crate::kpi_payload::{FileScans, compute_review_kpis_historical};
use crate::pipeline;
use crate::snapshot::{HistoryServicesSummary, SNAPSHOT_SCHEMA_VERSION, Snapshot};

/// Maximum nodes/edges kept in a replay frame before truncating to stay under 4 MiB.
const MAX_FRAME_EDGES: usize = 10_000;
const VIEW_MIN: usize = 10;
const VIEW_MAX: usize = 100;

/// Options controlling retroactive architecture history sampling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryOptions {
    pub tip_ref: String,
    pub since: String,
    pub step: HistoryStep,
    pub max_points: usize,
    pub include_services: bool,
    pub use_cache: bool,
    pub persist_cache: bool,
    pub write_frames: bool,
}

impl Default for HistoryOptions {
    fn default() -> Self {
        Self {
            tip_ref: "HEAD".into(),
            since: "12.months".into(),
            step: HistoryStep::Month,
            max_points: DEFAULT_HISTORY_MAX_POINTS,
            include_services: false,
            use_cache: true,
            persist_cache: true,
            write_frames: true,
        }
    }
}

/// Progress notification emitted after each sampled commit point completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryProgress {
    pub current: usize,
    pub total: usize,
    pub commit_sha: String,
    pub short_sha: String,
    pub date: String,
    pub cache_hit: bool,
}

/// Status of one historical commit point in [`ArchitectureHistoryReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryPointStatus {
    Ok,
    Skipped,
}

/// Metrics and metadata captured for one historical commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub commit_sha: String,
    pub short_sha: String,
    pub timestamp: u64,
    pub date: String,
    pub commit_subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub status: HistoryPointStatus,
    pub cache_hit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    pub semantic_status: String,
    pub nodes: u32,
    pub edges: u32,
    pub sccs: u32,
    pub largest_scc: u32,
    pub cyclic_nodes: u32,
    pub acd: f64,
    pub nccd: f64,
    pub layer_violations: u32,
    pub cycle_hashes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthIndex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub services_summary: Option<HistoryServicesSummary>,
}

/// Complete report returned by [`sample_architecture_history`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchitectureHistoryReport {
    pub schema_version: u32,
    pub definition: String,
    pub tip_ref: String,
    pub tip_commit: String,
    pub since: String,
    pub step: HistoryStep,
    pub config_hash: String,
    pub module_depth: u32,
    pub include_services: bool,
    pub semantic_status: String,
    pub cancelled: bool,
    pub cached_points: usize,
    pub computed_points: usize,
    pub skipped_points: usize,
    pub points: Vec<HistoryPoint>,
    #[serde(rename = "git")]
    pub evidence: GitHistoryEvidence,
    pub limitations: Vec<String>,
}

/// Extracted static graph and module-level view of one materialized commit.
pub(crate) struct StaticSnapshot {
    pub graph: Graph,
    pub view: Graph,
    pub sccs: Vec<Scc>,
    pub scans: FileScans,
}

/// Sample retroactive architecture history under the current effective policy.
pub fn sample_architecture_history(
    root: &Path,
    loaded: &LoadedConfig,
    options: &HistoryOptions,
) -> Result<ArchitectureHistoryReport, SveloError> {
    let cancel = AtomicBool::new(false);
    sample_architecture_history_cancellable(root, loaded, options, &cancel, &mut |_| {})
}

/// Cancellable variant of [`sample_architecture_history`] with per-commit progress callback.
pub fn sample_architecture_history_cancellable(
    root: &Path,
    loaded: &LoadedConfig,
    options: &HistoryOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(HistoryProgress),
) -> Result<ArchitectureHistoryReport, SveloError> {
    sample_with_limits(
        root,
        loaded,
        options,
        (MAX_SNAPSHOT_FILES, MAX_SNAPSHOT_BYTES),
        cancel,
        on_progress,
    )
}

pub(crate) fn sample_with_limits(
    root: &Path,
    loaded: &LoadedConfig,
    options: &HistoryOptions,
    limits: (usize, usize),
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(HistoryProgress),
) -> Result<ArchitectureHistoryReport, SveloError> {
    if options.max_points == 0 || options.max_points > HARD_HISTORY_MAX_POINTS {
        return Err(SveloError::Config(format!(
            "max_points must be between 1 and {HARD_HISTORY_MAX_POINTS}"
        )));
    }
    let repo = RepoContext::open(root)?;
    let config = resolve_static_effective_config(&repo.root, loaded)?;
    let config_hash = history_config_hash(&config, options.include_services);
    let sampled = repo.sample_commits(
        &options.tip_ref,
        &options.since,
        options.step,
        options.max_points,
    )?;
    let mut runner = HistoryRunner {
        repo: &repo,
        config: &config,
        config_hash,
        options,
        materializer: None,
        limits,
    };
    Ok(runner.run(sampled, cancel, on_progress))
}

struct HistoryRunner<'a> {
    repo: &'a RepoContext,
    config: &'a Config,
    config_hash: String,
    options: &'a HistoryOptions,
    materializer: Option<TreeMaterializer>,
    limits: (usize, usize),
}

impl HistoryRunner<'_> {
    fn run(
        &mut self,
        mut sampled: CommitSamplingResult,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(HistoryProgress),
    ) -> ArchitectureHistoryReport {
        let cached_index = if self.options.use_cache {
            load_history_snapshot_index(&self.repo.root, &self.config_hash)
        } else {
            BTreeMap::new()
        };
        let total = sampled.commits.len();
        let mut points = Vec::with_capacity(total);
        let mut counts = (0usize, 0usize, 0usize); // cached, computed, skipped
        let mut cancelled = false;
        for (idx, commit) in sampled.commits.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let (point, hit) = self.process_one(commit, &cached_index, &mut sampled.evidence);
            match (point.status, hit) {
                (HistoryPointStatus::Skipped, _) => counts.2 += 1,
                (HistoryPointStatus::Ok, true) => counts.0 += 1,
                (HistoryPointStatus::Ok, false) => counts.1 += 1,
            }
            points.push(point);
            on_progress(HistoryProgress {
                current: idx + 1,
                total,
                commit_sha: commit.sha.clone(),
                short_sha: commit.short_sha.clone(),
                date: commit.date.clone(),
                cache_hit: hit,
            });
        }
        ArchitectureHistoryReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            definition: "architecture-history/v1".into(),
            tip_ref: self.options.tip_ref.clone(),
            tip_commit: sampled.tip_commit,
            since: self.options.since.clone(),
            step: self.options.step,
            config_hash: self.config_hash.clone(),
            module_depth: self.config.modules.depth,
            include_services: self.options.include_services,
            semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
            cancelled,
            cached_points: counts.0,
            computed_points: counts.1,
            skipped_points: counts.2,
            points,
            evidence: sampled.evidence,
            limitations: history_limitations(),
        }
    }

    fn process_one(
        &mut self,
        commit: &SampledCommit,
        cached_index: &BTreeMap<String, Snapshot>,
        evidence: &mut GitHistoryEvidence,
    ) -> (HistoryPoint, bool) {
        if let Some(snap) = cached_index.get(&commit.sha) {
            return (point_from_snapshot(commit, snap), true);
        }
        match self.evaluate_commit(commit) {
            Ok((point, snapshot, frame)) => {
                if self.options.persist_cache {
                    self.persist_point(&snapshot, &frame, &mut evidence.diagnostics);
                }
                (point, false)
            }
            Err(err) => {
                let reason = err.to_string();
                evidence
                    .diagnostics
                    .push(format!("skipped commit {}: {reason}", commit.short_sha));
                (skipped_point(commit, reason), false)
            }
        }
    }

    fn evaluate_commit(
        &mut self,
        commit: &SampledCommit,
    ) -> Result<(HistoryPoint, Snapshot, HistoryFrame), SveloError> {
        let work_root = {
            let mat = self.ensure_materializer()?;
            mat.checkout(&commit.sha)?;
            mat.work_root()
        };
        let snap = extract_static_snapshot(&work_root, self.config)?;
        let kpis = compute_review_kpis_historical(
            self.config,
            &snap.graph,
            snap.scans,
            &snap.view,
            &snap.sccs,
        );
        let (_ccd, acd, nccd) = lakos_metrics_with_sccs(&snap.view, &snap.sccs);
        let layer_pairs = check_layer_pairs(&snap.view, &self.config.layers)?;
        let (sccs_count, largest_scc, cyclic_nodes, cycle_hashes) =
            cycle_stats(&snap.view, &snap.sccs);
        let services_summary = if self.options.include_services {
            Some(summarize_services(&work_root)?)
        } else {
            None
        };
        let health = kpis.health.clone();
        let point = HistoryPoint {
            commit_sha: commit.sha.clone(),
            short_sha: commit.short_sha.clone(),
            timestamp: commit.timestamp,
            date: commit.date.clone(),
            commit_subject: commit.subject.clone(),
            tag: commit.tag.clone(),
            status: HistoryPointStatus::Ok,
            cache_hit: false,
            diagnostic: None,
            semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
            nodes: snap.view.nodes.len() as u32,
            edges: snap.view.edges.len() as u32,
            sccs: sccs_count,
            largest_scc,
            cyclic_nodes,
            acd,
            nccd,
            layer_violations: layer_pairs.len() as u32,
            cycle_hashes,
            health: health.clone(),
            services_summary,
        };
        let snapshot = self.build_snapshot(&point, kpis);
        let frame = build_history_frame(
            commit,
            &self.config_hash,
            self.config,
            &snap.view,
            &snap.sccs,
            (&layer_pairs, health.as_ref().and_then(|h| h.score)),
        );
        Ok((point, snapshot, frame))
    }

    fn build_snapshot(&self, point: &HistoryPoint, kpis: svelo_core::ReviewKpis) -> Snapshot {
        Snapshot {
            analysis_scope: Some(crate::snapshot::snapshot_scope(self.config)),
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            timestamp: point.timestamp,
            git_sha: point.short_sha.clone(),
            tag: point.tag.clone(),
            nodes: point.nodes,
            edges: point.edges,
            sccs: point.sccs,
            largest_scc: point.largest_scc,
            acd: point.acd,
            nccd: point.nccd,
            cycle_hashes: point.cycle_hashes.clone(),
            review_kpis: Some(kpis),
            origin: Some(HISTORY_ORIGIN_GIT.into()),
            commit_sha: Some(point.commit_sha.clone()),
            config_hash: Some(self.config_hash.clone()),
            cyclic_nodes: Some(point.cyclic_nodes),
            layer_violations: Some(point.layer_violations),
            semantic_status: Some(SEMANTIC_STATUS_UNMEASURED.into()),
            commit_subject: Some(point.commit_subject.clone()),
            services_summary: point.services_summary.clone(),
        }
    }

    fn persist_point(
        &self,
        snapshot: &Snapshot,
        frame: &HistoryFrame,
        diagnostics: &mut Vec<String>,
    ) {
        if let Err(err) = write_history_snapshot(&self.repo.root, snapshot) {
            diagnostics.push(format!(
                "history snapshot cache not written for {}: {err}",
                snapshot.git_sha
            ));
        }
        if self.options.write_frames
            && let Err(err) = write_history_frame(&self.repo.root, frame)
        {
            diagnostics.push(format!(
                "history replay frame not written for {}: {err}",
                frame.short_sha
            ));
        }
    }

    fn ensure_materializer(&mut self) -> Result<&mut TreeMaterializer, SveloError> {
        if self.materializer.is_none() {
            let (max_files, max_bytes) = self.limits;
            self.materializer = Some(TreeMaterializer::new_with_limits(
                self.repo, max_files, max_bytes,
            )?);
        }
        Ok(self
            .materializer
            .as_mut()
            .expect("materializer initialized"))
    }
}

/// Derive the effective policy on `root` using static-only extraction (no compiler helpers).
pub(crate) fn resolve_static_effective_config(
    root: &Path,
    loaded: &LoadedConfig,
) -> Result<Config, SveloError> {
    crate::config::validate_config(&loaded.config)?;
    let mut config = loaded.config.clone();
    let project_set = matches!(
        loaded.sources.get("project"),
        Some(ConfigSource::Declared | ConfigSource::Derived)
    );
    if !project_set {
        let (roots, languages) = crate::effective::derive_project_hints(root)?;
        config.project.source_roots = roots;
        config.project.languages = languages;
    }
    let modules_set = matches!(
        loaded.sources.get("modules"),
        Some(ConfigSource::Declared | ConfigSource::Derived)
    );
    let layers_set = matches!(
        loaded.sources.get("layers"),
        Some(ConfigSource::Declared | ConfigSource::Derived | ConfigSource::Mixed)
    );
    if !modules_set || (config.derive_layers && !layers_set) {
        let files = pipeline::walk_files(root, &config)?;
        let (graph, _, _) = pipeline::build_graph_named(root, &files, &config)?;
        if !modules_set {
            config.modules.depth = suggest_depth(&graph, VIEW_MIN, VIEW_MAX);
        }
        if config.derive_layers && !layers_set {
            let view = aggregate(
                &graph,
                &Cut::at_depth(&graph, config.modules.depth as usize),
            );
            let sccs = find_sccs(&view);
            apply_static_layers(&mut config, infer_layers(&view, &sccs).layers);
        }
    }
    crate::config::validate_layer_targets(&config)?;
    Ok(config)
}

/// Run static-only extraction on a materialized commit directory (no compiler helpers).
pub(crate) fn extract_static_snapshot(
    work_root: &Path,
    config: &Config,
) -> Result<StaticSnapshot, SveloError> {
    let files = pipeline::walk_files(work_root, config)?;
    let (graph, _, _) = pipeline::build_graph_named(work_root, &files, config)?;
    let scans = FileScans::collect(&files, &config.project.source_roots);
    let view = aggregate(
        &graph,
        &Cut::at_depth(&graph, config.modules.depth as usize),
    );
    let sccs = find_sccs(&view);
    Ok(StaticSnapshot {
        graph,
        view,
        sccs,
        scans,
    })
}

/// Summarize static service topology and shared tables for one materialized commit.
pub(crate) fn summarize_services(work_root: &Path) -> Result<HistoryServicesSummary, SveloError> {
    let topo = svelo_services::analyze_services(work_root)?;
    let mut tables = BTreeSet::new();
    for shared in &topo.datastores.shared {
        if shared.scope == SharedDatastoreScope::Table {
            for table in &shared.tables {
                tables.insert(table.clone());
            }
        }
    }
    Ok(HistoryServicesSummary {
        services: topo.services.len() as u32,
        service_edges: topo.dependencies.len() as u32,
        shared_tables: tables.len() as u32,
        shared_table_names: tables.into_iter().collect(),
    })
}

fn apply_static_layers(config: &mut Config, derived: Vec<LayerConfig>) {
    let mut merged: Vec<LayerConfig> = config
        .layers
        .iter()
        .map(|entry| LayerConfig {
            origin: LayerOrigin::Declared,
            ..entry.clone()
        })
        .collect();
    let names: BTreeSet<String> = merged.iter().map(|entry| entry.name.clone()).collect();
    merged.extend(derived.into_iter().filter(|e| !names.contains(&e.name)));
    config.layers = merged;
}

fn cycle_stats(view: &Graph, sccs: &[Scc]) -> (u32, u32, u32, Vec<String>) {
    let names: BTreeMap<_, _> = view.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
    let mut count = 0u32;
    let mut largest = 0u32;
    let mut cyclic_nodes = 0u32;
    let mut hashes = BTreeSet::new();
    for scc in sccs.iter().filter(|s| s.node_ids.len() > 1) {
        count += 1;
        let size = scc.node_ids.len() as u32;
        largest = largest.max(size);
        cyclic_nodes += size;
        let members: Vec<String> = scc
            .node_ids
            .iter()
            .filter_map(|id| names.get(id).map(|n| (*n).to_string()))
            .collect();
        hashes.insert(cycle_hash(&members));
    }
    (count, largest, cyclic_nodes, hashes.into_iter().collect())
}

fn build_history_frame(
    commit: &SampledCommit,
    config_hash: &str,
    config: &Config,
    view: &Graph,
    sccs: &[Scc],
    meta: (&[svelo_core::Finding], Option<f64>),
) -> HistoryFrame {
    let (layer_pairs, health_score) = meta;
    let (scc_by_node, cycle_hashes) = scc_membership(view, sccs);
    let assigned = layer_assignment(view, &config.layers).unwrap_or_default();
    let bad_pairs: BTreeSet<(&str, &str)> = layer_pairs
        .iter()
        .filter(|f| f.nodes.len() >= 2)
        .map(|f| (f.nodes[0].as_str(), f.nodes[1].as_str()))
        .collect();
    let names: BTreeMap<_, _> = view.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
    let nodes: Vec<HistoryFrameNode> = view
        .nodes
        .iter()
        .map(|n| HistoryFrameNode {
            name: n.name.clone(),
            scc_id: scc_by_node.get(&n.id).cloned(),
            layer: assigned
                .get(&n.id)
                .and_then(|&idx| config.layers.get(idx))
                .map(|layer| layer.name.clone()),
        })
        .collect();
    let mut edges: Vec<HistoryFrameEdge> = view
        .edges
        .iter()
        .filter_map(|e| {
            let from = names.get(&e.from)?;
            let to = names.get(&e.to)?;
            let cyclic = scc_by_node.contains_key(&e.from)
                && scc_by_node.get(&e.from) == scc_by_node.get(&e.to);
            Some(HistoryFrameEdge {
                from: (*from).to_string(),
                to: (*to).to_string(),
                weight: e.count.unwrap_or(e.refs.len() as u64).min(u32::MAX as u64) as u32,
                cyclic,
                layer_violation: bad_pairs.contains(&(*from, *to)),
            })
        })
        .collect();
    let mut truncated = edges.len() > MAX_FRAME_EDGES;
    if truncated {
        edges.truncate(MAX_FRAME_EDGES);
    }
    let mut frame = HistoryFrame {
        schema_version: HISTORY_FRAME_SCHEMA_VERSION,
        commit_sha: commit.sha.clone(),
        short_sha: commit.short_sha.clone(),
        timestamp: commit.timestamp,
        date: commit.date.clone(),
        config_hash: config_hash.to_string(),
        semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
        commit_subject: Some(commit.subject.clone()),
        health_score,
        sccs: cycle_hashes.len() as u32,
        layer_violations: layer_pairs.len() as u32,
        nodes,
        edges,
        cycle_hashes,
        truncated,
    };
    if serde_json::to_vec(&frame).is_ok_and(|b| b.len() > MAX_FRAME_BYTES) {
        frame.edges.clear();
        truncated = true;
        frame.truncated = truncated;
    }
    frame
}

fn scc_membership(
    view: &Graph,
    sccs: &[Scc],
) -> (BTreeMap<svelo_core::NodeId, String>, Vec<String>) {
    let names: BTreeMap<_, _> = view.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
    let mut map = BTreeMap::new();
    let mut hashes = BTreeSet::new();
    for (idx, scc) in sccs.iter().filter(|s| s.node_ids.len() > 1).enumerate() {
        let id = format!("scc-{}", idx + 1);
        let mut members = Vec::with_capacity(scc.node_ids.len());
        for node_id in &scc.node_ids {
            map.insert(*node_id, id.clone());
            if let Some(name) = names.get(node_id) {
                members.push((*name).to_string());
            }
        }
        hashes.insert(cycle_hash(&members));
    }
    (map, hashes.into_iter().collect())
}

fn point_from_snapshot(commit: &SampledCommit, snap: &Snapshot) -> HistoryPoint {
    HistoryPoint {
        commit_sha: commit.sha.clone(),
        short_sha: commit.short_sha.clone(),
        timestamp: commit.timestamp,
        date: commit.date.clone(),
        commit_subject: snap
            .commit_subject
            .clone()
            .unwrap_or_else(|| commit.subject.clone()),
        tag: commit.tag.clone().or_else(|| snap.tag.clone()),
        status: HistoryPointStatus::Ok,
        cache_hit: true,
        diagnostic: None,
        semantic_status: snap
            .semantic_status
            .clone()
            .unwrap_or_else(|| SEMANTIC_STATUS_UNMEASURED.into()),
        nodes: snap.nodes,
        edges: snap.edges,
        sccs: snap.sccs,
        largest_scc: snap.largest_scc,
        cyclic_nodes: snap.cyclic_nodes.unwrap_or(0),
        acd: snap.acd,
        nccd: snap.nccd,
        layer_violations: snap.layer_violations.unwrap_or(0),
        cycle_hashes: snap.cycle_hashes.clone(),
        health: snap.review_kpis.as_ref().and_then(|k| k.health.clone()),
        services_summary: snap.services_summary.clone(),
    }
}

fn skipped_point(commit: &SampledCommit, reason: String) -> HistoryPoint {
    HistoryPoint {
        commit_sha: commit.sha.clone(),
        short_sha: commit.short_sha.clone(),
        timestamp: commit.timestamp,
        date: commit.date.clone(),
        commit_subject: commit.subject.clone(),
        tag: commit.tag.clone(),
        status: HistoryPointStatus::Skipped,
        cache_hit: false,
        diagnostic: Some(reason),
        semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
        nodes: 0,
        edges: 0,
        sccs: 0,
        largest_scc: 0,
        cyclic_nodes: 0,
        acd: 0.0,
        nccd: 0.0,
        layer_violations: 0,
        cycle_hashes: Vec::new(),
        health: None,
        services_summary: None,
    }
}

fn history_limitations() -> Vec<String> {
    vec![
        "Historical points use static import/syntax extraction only (semantic_status = unmeasured); compiler call and supertype edges are omitted and zero detected cycles do not prove absence of call-graph cycles.".into(),
        "All sampled commits are evaluated under the current effective policy (modules.depth and declared/derived layers) for apples-to-apples trend comparability.".into(),
        "HealthIndex in historical mode is computed deterministically from static structural metrics (tangledness, hub Gini, SDP); Martin A/I zones, nested Git churn, and imported coverage are unmeasured.".into(),
    ]
}
