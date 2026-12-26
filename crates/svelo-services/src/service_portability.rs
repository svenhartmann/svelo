//! Static portability and cloud lock-in analyzer over container manifests,
//! layered domain/core source files, and Terraform configurations.
//!
//! Reads files strictly through `svelo_flow_common::project_files::read_repo_file`
//! (no symlinks, bounded file size and file count), guards libyaml with
//! `too_many_flow_bytes`, and scans sources in a single linear pass.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use svelo_analysis::{find_sccs, infer_layers, layer_assignment};
use svelo_core::{
    Config, Cut, Excludes, Graph, LayerConfig, NodeKind, QualitySubAttribute, ServiceTopology,
    Severity, aggregate,
};
use svelo_flow_common::project_files::read_repo_file;
use svelo_flow_common::support::relative;

use crate::service_portability_scan::{
    ScanLang, scan_cloud_sdk_imports, scan_tf_providers, scan_yaml_unpinned_images,
};

/// Maximum number of findings retained in a single [`PortabilityReport`].
pub const MAX_FINDINGS: usize = 500;

const MAX_WALK_ENTRIES: usize = 50_000;
const MAX_SCANNED_FILES: usize = 10_000;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 32_000_000;

const RULE_UNPINNED_IMAGE: &str = "portability-unpinned-image";
const RULE_CLOUD_SDK_IN_DOMAIN: &str = "portability-cloud-sdk-in-domain";
const RULE_SINGLE_CLOUD_TF: &str = "portability-single-cloud-terraform";

/// One static portability finding with deterministic identity and ISO 25010 sub-attribute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortabilityFinding {
    pub id: String,
    pub rule: String,
    pub severity: Severity,
    pub service_or_file: String,
    pub message: String,
    pub sub_attribute: QualitySubAttribute,
}

impl Ord for PortabilityFinding {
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

impl PartialOrd for PortabilityFinding {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Deterministic, bounded output of [`analyze_portability`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortabilityReport {
    pub findings: Vec<PortabilityFinding>,
    pub truncated_findings: usize,
    pub unpinned_images: usize,
    pub cloud_sdk_in_domain: usize,
    pub terraform_cloud_providers: usize,
    pub diagnostics: Vec<String>,
}

/// Bounded max-heap keeping the smallest [`MAX_FINDINGS`] findings in `O(MAX_FINDINGS)` memory.
struct FindingCollector {
    heap: BinaryHeap<PortabilityFinding>,
    truncated: usize,
}

impl FindingCollector {
    fn new() -> Self {
        Self {
            heap: BinaryHeap::with_capacity(MAX_FINDINGS.min(64)),
            truncated: 0,
        }
    }

    fn push(&mut self, finding: PortabilityFinding) {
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

    fn finish(self, diagnostics: &mut Vec<String>) -> (Vec<PortabilityFinding>, usize) {
        let findings = self.heap.into_sorted_vec();
        if self.truncated > 0 {
            diagnostics.push(format!(
                "Portability findings capped at {MAX_FINDINGS}; {} additional findings omitted.",
                self.truncated
            ));
        }
        (findings, self.truncated)
    }
}

struct PortabilityScanner<'a> {
    root: &'a Path,
    collector: FindingCollector,
    diagnostics: Vec<String>,
    unpinned_images: usize,
    cloud_sdk_in_domain: usize,
    tf_modules: BTreeMap<String, BTreeSet<&'static str>>,
    all_tf_providers: BTreeSet<&'static str>,
}

impl<'a> PortabilityScanner<'a> {
    fn new(root: &'a Path, diagnostics: Vec<String>) -> Self {
        Self {
            root,
            collector: FindingCollector::new(),
            diagnostics,
            unpinned_images: 0,
            cloud_sdk_in_domain: 0,
            tf_modules: BTreeMap::new(),
            all_tf_providers: BTreeSet::new(),
        }
    }

    fn scan_manifests_and_terraform(&mut self, excludes: &Excludes) {
        let mut scanned_files = 0usize;
        let mut total_bytes = 0usize;

        for (idx, entry_result) in walk_project(self.root, excludes).enumerate() {
            if idx >= MAX_WALK_ENTRIES {
                self.diagnostics
                    .push("Portability walk entry limit reached.".to_string());
                break;
            }
            let Ok(entry) = entry_result else {
                self.diagnostics
                    .push("Portability walk encountered an unreadable entry.".to_string());
                continue;
            };
            if entry.depth() == 0 {
                continue;
            }
            let rel = relative(self.root, entry.path());
            if entry.file_type().is_some_and(|t| t.is_symlink()) {
                self.diagnostics.push(format!(
                    "{rel}: refused symlink (symlinks are never followed)"
                ));
                continue;
            }
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let ext = entry.path().extension().and_then(|e| e.to_str());
            let is_yaml = ext.is_some_and(is_yaml_ext);
            let is_tf = ext.is_some_and(|e| e.eq_ignore_ascii_case("tf"));
            if !is_yaml && !is_tf {
                continue;
            }
            if scanned_files >= MAX_SCANNED_FILES || total_bytes >= MAX_TOTAL_BYTES {
                self.diagnostics.push(format!(
                    "{rel}: portability file or byte budget reached; remaining files skipped"
                ));
                break;
            }
            let Ok(rel_path) = entry.path().strip_prefix(self.root) else {
                continue;
            };
            scanned_files += 1;
            let len = self.inspect_infra_file(rel_path, &rel, is_yaml);
            total_bytes = total_bytes.saturating_add(len);
        }
    }

    fn inspect_infra_file(&mut self, rel_path: &Path, rel: &str, is_yaml: bool) -> usize {
        let Some((text, len)) = self.read_safe_utf8(rel_path, rel) else {
            return 0;
        };
        if is_yaml {
            for hit in scan_yaml_unpinned_images(rel, &text, &mut self.diagnostics) {
                self.unpinned_images += 1;
                self.collector.push(PortabilityFinding {
                    id: format!("portability:unpinned-image:{rel}:{}", hit.key),
                    rule: RULE_UNPINNED_IMAGE.to_string(),
                    severity: Severity::Warning,
                    service_or_file: rel.to_string(),
                    message: format!(
                        "{} uses unpinned container image `{}`; pin to an immutable tag or @sha256 digest.",
                        hit.context, hit.image
                    ),
                    sub_attribute: QualitySubAttribute::Adaptability,
                });
            }
        } else {
            let providers = scan_tf_providers(rel, &text, &mut self.diagnostics);
            if !providers.is_empty() {
                let dir = parent_module_dir(rel);
                self.all_tf_providers.extend(providers.iter().copied());
                self.tf_modules.entry(dir).or_default().extend(providers);
            }
        }
        len
    }

    fn emit_terraform_findings(&mut self) {
        for (module_dir, providers) in &self.tf_modules {
            if is_separated_tf_module(module_dir) {
                continue;
            }
            let display = if module_dir.is_empty() {
                "."
            } else {
                module_dir.as_str()
            };
            for &provider in providers {
                self.collector.push(PortabilityFinding {
                    id: format!("portability:single-cloud-terraform:{display}:{provider}"),
                    rule: RULE_SINGLE_CLOUD_TF.to_string(),
                    severity: Severity::Warning,
                    service_or_file: display.to_string(),
                    message: format!(
                        "Terraform module `{display}` directly uses proprietary cloud provider `{provider}` outside an infra/adapter module."
                    ),
                    sub_attribute: QualitySubAttribute::Replaceability,
                });
            }
        }
    }

    fn scan_domain_cloud_sdks(&mut self, graph: &Graph, config: &Config, excludes: &Excludes) {
        let layers = resolve_effective_layers(graph, config);
        if layers.is_empty() {
            return;
        }
        let assignment = match layer_assignment(graph, &layers) {
            Ok(map) => map,
            Err(err) => {
                self.diagnostics
                    .push(format!("Invalid layer configuration: {err}"));
                return;
            }
        };
        let mut total_bytes = 0usize;
        let mut scanned = 0usize;

        for node in &graph.nodes {
            if node.kind != NodeKind::File {
                continue;
            }
            let Some(&layer_idx) = assignment.get(&node.id) else {
                continue;
            };
            let layer_name = &layers[layer_idx].name;
            if !is_domain_or_core_layer(layer_name) {
                continue;
            }
            let rel = node.name.as_str();
            if excludes.is_match(rel, false) {
                continue;
            }
            let Some(lang) = Path::new(rel)
                .extension()
                .and_then(|e| e.to_str())
                .and_then(ScanLang::from_extension)
            else {
                continue;
            };
            if scanned >= MAX_SCANNED_FILES || total_bytes >= MAX_TOTAL_BYTES {
                self.diagnostics.push(format!(
                    "{rel}: portability source budget reached; remaining domain files skipped"
                ));
                break;
            }
            scanned += 1;
            let len = self.inspect_domain_file(rel, layer_name, lang);
            total_bytes = total_bytes.saturating_add(len);
        }
    }

    fn inspect_domain_file(&mut self, rel: &str, layer_name: &str, lang: ScanLang) -> usize {
        let Some((text, len)) = self.read_safe_utf8(Path::new(rel), rel) else {
            return 0;
        };
        let sdks = scan_cloud_sdk_imports(&text, lang);
        if !sdks.is_empty() {
            self.cloud_sdk_in_domain += 1;
            let joined = sdks.join(", ");
            self.collector.push(PortabilityFinding {
                id: format!("portability:cloud-sdk-in-domain:{rel}"),
                rule: RULE_CLOUD_SDK_IN_DOMAIN.to_string(),
                severity: Severity::Warning,
                service_or_file: rel.to_string(),
                message: format!(
                    "File `{rel}` in `{layer_name}` layer imports proprietary cloud SDK(s): {joined}."
                ),
                sub_attribute: QualitySubAttribute::Replaceability,
            });
        }
        len
    }

    fn read_safe_utf8(&mut self, rel_path: &Path, rel: &str) -> Option<(String, usize)> {
        if rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            self.diagnostics
                .push(format!("{rel}: skipped non-normal path"));
            return None;
        }
        let bytes = match read_repo_file(self.root, rel_path, MAX_FILE_BYTES) {
            Ok(b) => b,
            Err(_) => {
                self.diagnostics.push(format!(
                    "{rel}: skipped file (exceeds size limit, symlink, or unreadable within safe bounds)"
                ));
                return None;
            }
        };
        let len = bytes.len();
        match String::from_utf8(bytes) {
            Ok(text) => Some((text, len)),
            Err(_) => {
                self.diagnostics
                    .push(format!("{rel}: skipped non-UTF-8 file"));
                None
            }
        }
    }
}

/// Analyze repository manifests, domain/core source files, and Terraform modules
/// for static portability and vendor lock-in risks.
#[tracing::instrument(skip_all)]
pub fn analyze_portability(
    root: &Path,
    graph: &Graph,
    _topology: &ServiceTopology,
    config: &Config,
) -> PortabilityReport {
    let mut diagnostics = Vec::new();
    let excludes = match Excludes::new(&config.project.exclude) {
        Ok(ex) => ex,
        Err(err) => {
            diagnostics.push(format!("Invalid project.exclude configuration: {err}"));
            Excludes::new(&[]).expect("empty excludes")
        }
    };
    let mut scanner = PortabilityScanner::new(root, diagnostics);
    scanner.scan_manifests_and_terraform(&excludes);
    scanner.emit_terraform_findings();
    scanner.scan_domain_cloud_sdks(graph, config, &excludes);

    scanner.diagnostics.sort();
    scanner.diagnostics.dedup();
    let (findings, truncated_findings) = scanner.collector.finish(&mut scanner.diagnostics);
    PortabilityReport {
        findings,
        truncated_findings,
        unpinned_images: scanner.unpinned_images,
        cloud_sdk_in_domain: scanner.cloud_sdk_in_domain,
        terraform_cloud_providers: scanner.all_tf_providers.len(),
        diagnostics: scanner.diagnostics,
    }
}

fn resolve_effective_layers(graph: &Graph, config: &Config) -> Vec<LayerConfig> {
    let mut merged = config.layers.clone();
    if !config.derive_layers {
        return merged;
    }
    let Some(min_parent_depth) = min_file_parent_module_depth(graph) else {
        return merged;
    };
    let depth = (config.modules.depth as usize).min(min_parent_depth);
    let view = aggregate(graph, &Cut::at_depth(graph, depth));
    let sccs = find_sccs(&view);
    let derived = infer_layers(&view, &sccs).layers;
    let existing: BTreeSet<String> = merged.iter().map(|l| l.name.clone()).collect();
    for layer in derived {
        if !existing.contains(&layer.name) {
            merged.push(layer);
        }
    }
    merged
}

fn min_file_parent_module_depth(graph: &Graph) -> Option<usize> {
    let parents: BTreeMap<_, _> = graph.nodes.iter().map(|n| (n.id, n.parent)).collect();
    let mut best: Option<usize> = None;
    for node in &graph.nodes {
        if node.kind != NodeKind::File {
            continue;
        }
        let Some(mut cur) = node.parent else {
            continue;
        };
        let mut depth = 0usize;
        while let Some(Some(next)) = parents.get(&cur)
            && depth < 64
        {
            cur = *next;
            depth += 1;
        }
        best = Some(best.map_or(depth, |b| b.min(depth)));
    }
    best
}

fn walk_project(root: &Path, excludes: &Excludes) -> ignore::Walk {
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

fn is_domain_or_core_layer(name: &str) -> bool {
    name.eq_ignore_ascii_case("domain") || name.eq_ignore_ascii_case("core")
}

fn is_separated_tf_module(module_dir: &str) -> bool {
    module_dir.split('/').any(|seg| {
        matches!(
            seg.to_ascii_lowercase().as_str(),
            "infra" | "infrastructure" | "adapter" | "adapters" | "cloud" | "providers"
        )
    })
}

fn parent_module_dir(rel: &str) -> String {
    Path::new(rel)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or("")
        .to_string()
}

fn is_yaml_ext(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
}

fn is_vcs_or_build_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".svelo"
            | ".terraform"
            | "target"
            | "node_modules"
            | "dist"
            | "build"
            | "__pycache__"
            | ".venv"
    )
}
