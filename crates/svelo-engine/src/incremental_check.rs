//! Fast incremental single-file check against cache v10 (ADR 0031 T06).
//!
//! Re-extracts only the changed source files, patches an in-memory copy of
//! `.svelo/cache.json`, runs structural analyses (`aggregate`, `find_sccs`,
//! `check_layer_pairs`, `check_dependency_rules`), and diffs against the unpatched
//! cached graph. Expensive phases (compiler calls, Git churn, review KPIs) are
//! skipped and explicitly reported via `scope` and `semantic_status`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use svelo_analysis::{
    check_dependency_rules, check_layer_pairs, cycle_hash, find_sccs, infer_layers, suggest_depth,
};
use svelo_core::{
    CanonicalPath, Config, ConfigSource, Cut, DenyCycles, Finding, FindingKind, Graph, LayerConfig,
    LayerOrigin, Severity, SveloError, aggregate,
};

use crate::cache;
use crate::config::LoadedConfig;
use crate::effective::analyze_run_quiet;
use crate::incremental_patch::patch_cached_graph;
use crate::pipeline::{Level, SourceNames};

/// Outcome state of an incremental check run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncrementalStatus {
    Pass,
    Fail,
    ColdCacheSkipped,
    BudgetExceeded,
    FullFallback,
}

/// Options controlling incremental check latency budget and fallback behaviour.
#[derive(Debug, Clone)]
pub struct IncrementalCheckOptions {
    /// Optional latency budget in milliseconds (e.g. `Some(300)` for hooks).
    pub budget_ms: Option<u64>,
    /// Allow falling back to full cached analysis when cache is cold or a
    /// manifest/config file changed.
    pub allow_full_fallback: bool,
}

impl Default for IncrementalCheckOptions {
    fn default() -> Self {
        Self {
            budget_ms: None,
            allow_full_fallback: true,
        }
    }
}

/// Non-fatal diagnostic reported alongside incremental findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncrementalDiagnostic {
    pub kind: String,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub message: String,
}

/// Result of checking one or more changed files incrementally.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncrementalCheckResult {
    pub status: IncrementalStatus,
    pub scope: String,
    pub semantic_status: String,
    pub changed_files: Vec<String>,
    pub new_findings: Vec<Finding>,
    pub touched_findings: Vec<Finding>,
    pub resolved_findings: Vec<Finding>,
    pub findings: Vec<Finding>,
    pub diagnostics: Vec<IncrementalDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub elapsed_ms: u64,
}

/// Returns `true` for build manifests or Svelo config files that require
/// full workspace resolution rather than single-file import patching.
pub fn is_manifest_or_config(rel_path: &str) -> bool {
    let norm = rel_path.replace('\\', "/");
    let base = norm.rsplit('/').next().unwrap_or(&norm);
    matches!(
        base,
        "Cargo.toml"
            | "composer.json"
            | "package.json"
            | "pom.xml"
            | "pyproject.toml"
            | "go.mod"
            | "svelo.toml"
            | "build.gradle"
            | "build.gradle.kts"
            | "build.sbt"
            | "CMakeLists.txt"
            | "compile_commands.json"
    ) || base.ends_with(".csproj")
        || base.ends_with(".sln")
}

/// Check `changed_files` incrementally against `.svelo/cache.json` (v10).
pub fn check_changed_files(
    root: &Path,
    loaded: &LoadedConfig,
    changed_files: &[PathBuf],
    options: &IncrementalCheckOptions,
) -> Result<IncrementalCheckResult, SveloError> {
    let started = Instant::now();
    crate::config::validate_config(&loaded.config)?;
    let rel_paths = normalize_paths(root, changed_files);

    if let Some(manifest) = rel_paths.iter().find(|p| is_manifest_or_config(p)) {
        let diag = IncrementalDiagnostic {
            kind: "manifest_change".into(),
            file: manifest.clone(),
            line: None,
            message: format!(
                "{manifest} affects project/dependency resolution; full analysis required"
            ),
        };
        if options.allow_full_fallback {
            return run_full_fallback(root, loaded, rel_paths, started, Some(diag));
        }
        return Ok(skipped_result(
            IncrementalStatus::ColdCacheSkipped,
            rel_paths,
            vec![diag],
            "Manifest or config changed; run `svelo scan` to refresh the cache.",
            started,
        ));
    }

    let Some(entry) = cache::load_for_incremental(root) else {
        if options.allow_full_fallback {
            return run_full_fallback(root, loaded, rel_paths, started, None);
        }
        let diag = IncrementalDiagnostic {
            kind: "cold_cache".into(),
            file: ".svelo/cache.json".into(),
            line: None,
            message: "no warm v10 graph cache found".into(),
        };
        return Ok(skipped_result(
            IncrementalStatus::ColdCacheSkipped,
            rel_paths,
            vec![diag],
            "No warm cache found; run `svelo scan` once to enable fast incremental checks.",
            started,
        ));
    };
    check_against_cache(root, loaded, &entry, rel_paths, options, started)
}

fn check_against_cache(
    root: &Path,
    loaded: &LoadedConfig,
    entry: &cache::CacheEntry,
    rel_paths: Vec<String>,
    options: &IncrementalCheckOptions,
    started: Instant,
) -> Result<IncrementalCheckResult, SveloError> {
    if exceeded_budget(started, options.budget_ms) {
        return Ok(budget_exceeded_result(rel_paths, started));
    }
    let source_roots = effective_source_roots(loaded, &entry.source_names);
    let mut cfg = loaded.config.clone();
    if loaded.sources.get("modules") != Some(&ConfigSource::Declared) {
        cfg.modules.depth = suggest_depth(&entry.graph, 10, 100);
    }
    let deadline = options
        .budget_ms
        .map(|ms| started + Duration::from_millis(ms));
    let Some(patched) = patch_cached_graph(root, entry, &source_roots, &rel_paths, deadline)?
    else {
        return Ok(budget_exceeded_result(rel_paths, started));
    };
    if exceeded_budget(started, options.budget_ms) {
        return Ok(budget_exceeded_result(rel_paths, started));
    }
    let base_findings = structural_findings(&entry.graph, &cfg)?;
    let patched_findings = structural_findings(&patched.graph, &cfg)?;
    let (new_findings, touched_findings, resolved_findings) = diff_findings(
        &base_findings,
        &patched_findings,
        &patched.touched_nodes,
        &rel_paths,
    );
    let mut findings: Vec<Finding> = new_findings
        .iter()
        .chain(touched_findings.iter())
        .cloned()
        .collect();
    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
    let diagnostics = patched
        .diagnostics
        .into_iter()
        .map(|d| IncrementalDiagnostic {
            kind: "incomplete_resolution".into(),
            file: d.file,
            line: d.line,
            message: d.message,
        })
        .collect();
    let status = if findings.iter().any(|f| f.severity == Severity::Error) {
        IncrementalStatus::Fail
    } else {
        IncrementalStatus::Pass
    };
    Ok(IncrementalCheckResult {
        status,
        scope: "incremental_imports_only".into(),
        semantic_status: "skipped_fast_hook".into(),
        changed_files: rel_paths,
        new_findings,
        touched_findings,
        resolved_findings,
        findings,
        diagnostics,
        hint: None,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn normalize_paths(root: &Path, changed_files: &[PathBuf]) -> Vec<String> {
    let canonical_root = root.canonical().ok();
    let mut out = Vec::with_capacity(changed_files.len());
    for file in changed_files {
        let rel = file
            .strip_prefix(root)
            .ok()
            .or_else(|| {
                canonical_root
                    .as_deref()
                    .and_then(|cr| file.strip_prefix(cr).ok())
            })
            .unwrap_or(file.as_path());
        let norm = rel
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

fn effective_source_roots(loaded: &LoadedConfig, source_names: &SourceNames) -> Vec<String> {
    if loaded.sources.get("project") == Some(&ConfigSource::Declared) {
        return loaded.config.project.source_roots.clone();
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (rel, node_name) in source_names {
        if let Some(prefix) = rel.strip_suffix(node_name) {
            let trimmed = prefix.trim_end_matches('/');
            if !trimmed.is_empty() {
                *counts.entry(trimmed.to_string()).or_default() += 1;
            }
        }
    }
    if counts.is_empty() {
        return loaded.config.project.source_roots.clone();
    }
    let mut roots: Vec<(String, usize)> = counts.into_iter().collect();
    roots.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    roots.into_iter().take(3).map(|(r, _)| r).collect()
}

fn structural_findings(graph: &Graph, config: &Config) -> Result<Vec<Finding>, SveloError> {
    let depth = config.modules.depth as usize;
    let view = aggregate(graph, &Cut::at_depth(graph, depth));
    let sccs = find_sccs(&view);
    let mod_sev = if config.rules.deny_cycles == DenyCycles::Module {
        Severity::Error
    } else {
        Severity::Warning
    };
    let mut findings = cycle_findings_for(&view, &sccs, mod_sev, "");
    if config.rules.deny_cycles == DenyCycles::File {
        let file_view = aggregate(graph, &Cut::at_depth(graph, usize::MAX));
        let file_sccs = find_sccs(&file_view);
        findings.extend(cycle_findings_for(
            &file_view,
            &file_sccs,
            Severity::Error,
            "file-",
        ));
    }
    let layers = merge_effective_layers(config, &view, &sccs);
    findings.extend(check_layer_pairs(&view, &layers)?);
    findings.extend(check_dependency_rules(graph, &config.dependency_rules)?);
    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
    Ok(findings)
}

fn cycle_findings_for(
    view: &Graph,
    sccs: &[svelo_analysis::Scc],
    severity: Severity,
    prefix: &str,
) -> Vec<Finding> {
    sccs.iter()
        .map(|scc| Finding {
            message: None,
            evidence: Vec::new(),
            kind: FindingKind::Cycle,
            id: format!("{prefix}{}", scc.id),
            severity,
            nodes: scc
                .node_ids
                .iter()
                .filter_map(|id| view.node_name(*id).map(str::to_owned))
                .collect(),
            edge_count: scc.edges.len() as u32,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
        })
        .collect()
}

fn merge_effective_layers(
    config: &Config,
    view: &Graph,
    sccs: &[svelo_analysis::Scc],
) -> Vec<LayerConfig> {
    let mut merged = config.layers.clone();
    if !config.derive_layers {
        return merged;
    }
    let derived = infer_layers(view, sccs);
    let existing: BTreeSet<String> = merged.iter().map(|l| l.name.clone()).collect();
    for layer in derived.layers {
        if layer.origin == LayerOrigin::Derived && !existing.contains(&layer.name) {
            merged.push(layer);
        }
    }
    merged
}

fn diff_findings(
    base: &[Finding],
    patched: &[Finding],
    touched_nodes: &BTreeSet<String>,
    rel_paths: &[String],
) -> (Vec<Finding>, Vec<Finding>, Vec<Finding>) {
    let base_ids: BTreeSet<String> = base.iter().map(finding_identity).collect();
    let patched_ids: BTreeSet<String> = patched.iter().map(finding_identity).collect();
    let mut new_findings = Vec::new();
    let mut touched_findings = Vec::new();
    for f in patched {
        if !base_ids.contains(&finding_identity(f)) {
            new_findings.push(f.clone());
        } else if finding_touches(f, touched_nodes, rel_paths) {
            touched_findings.push(f.clone());
        }
    }
    let resolved_findings = base
        .iter()
        .filter(|f| !patched_ids.contains(&finding_identity(f)))
        .cloned()
        .collect();
    (new_findings, touched_findings, resolved_findings)
}

fn finding_identity(f: &Finding) -> String {
    match f.kind {
        FindingKind::Cycle => {
            let prefix = if f.id.starts_with("file-") {
                "file:"
            } else {
                "mod:"
            };
            format!("cycle:{prefix}{}", cycle_hash(&f.nodes))
        }
        FindingKind::LayerViolation => {
            if f.id.starts_with("layer-pair:") {
                f.id.clone()
            } else {
                format!("layer:{}", f.nodes.join("->"))
            }
        }
        FindingKind::DependencyRule => format!("dep:{}:{}", f.id, f.nodes.join("->")),
        _ => format!("other:{}", f.id),
    }
}

fn finding_touches(
    finding: &Finding,
    touched_nodes: &BTreeSet<String>,
    rel_paths: &[String],
) -> bool {
    let touches_node = finding.nodes.iter().any(|n| {
        touched_nodes
            .iter()
            .any(|t| t == n || t.starts_with(&format!("{n}/")) || n.starts_with(&format!("{t}/")))
    });
    if touches_node {
        return true;
    }
    finding.evidence.iter().any(|r| {
        rel_paths
            .iter()
            .any(|p| p == &r.file || p.ends_with(&format!("/{}", r.file)))
    })
}

fn run_full_fallback(
    root: &Path,
    loaded: &LoadedConfig,
    rel_paths: Vec<String>,
    started: Instant,
    diag: Option<IncrementalDiagnostic>,
) -> Result<IncrementalCheckResult, SveloError> {
    let run = analyze_run_quiet(root, loaded, Level::Module)?;
    let findings = run.report.findings;
    let status = if findings.iter().any(|f| f.severity == Severity::Error) {
        IncrementalStatus::Fail
    } else {
        IncrementalStatus::Pass
    };
    Ok(IncrementalCheckResult {
        status,
        scope: "full_fallback".into(),
        semantic_status: "full_analysis".into(),
        changed_files: rel_paths,
        new_findings: findings.clone(),
        touched_findings: Vec::new(),
        resolved_findings: Vec::new(),
        findings,
        diagnostics: diag.into_iter().collect(),
        hint: None,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn exceeded_budget(started: Instant, budget_ms: Option<u64>) -> bool {
    budget_ms.is_some_and(|b| started.elapsed().as_millis() as u64 >= b)
}

fn budget_exceeded_result(rel_paths: Vec<String>, started: Instant) -> IncrementalCheckResult {
    skipped_result(
        IncrementalStatus::BudgetExceeded,
        rel_paths,
        vec![IncrementalDiagnostic {
            kind: "budget_exceeded".into(),
            file: ".svelo/cache.json".into(),
            line: None,
            message: "incremental check exceeded configured latency budget".into(),
        }],
        "Incremental check exceeded budget; run `svelo scan` to refresh cache.",
        started,
    )
}

fn skipped_result(
    status: IncrementalStatus,
    rel_paths: Vec<String>,
    diagnostics: Vec<IncrementalDiagnostic>,
    hint: &str,
    started: Instant,
) -> IncrementalCheckResult {
    IncrementalCheckResult {
        status,
        scope: "incremental_imports_only".into(),
        semantic_status: "skipped_fast_hook".into(),
        changed_files: rel_paths,
        new_findings: Vec::new(),
        touched_findings: Vec::new(),
        resolved_findings: Vec::new(),
        findings: Vec::new(),
        diagnostics,
        hint: Some(hint.into()),
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}
