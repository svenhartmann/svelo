//! Static observability and PII-in-logs analyzer over repository sources,
//! manifests, and `ServiceTopology`.
//!
//! Reads files strictly through `svelo_flow_common::project_files::read_repo_file`
//! (no symlinks, bounded file size and file count) and scans sources in a single
//! linear pass without backtracking regexes.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;
use svelo_core::yaml_limit::too_many_flow_bytes;
use svelo_core::{Config, Excludes, QualitySubAttribute, ServiceTopology, Severity};
use svelo_flow_common::project_files::read_repo_file;
use svelo_flow_common::support::relative;

use crate::service_observability_scan::{PiiMatch, ScanLang, scan_source_file};

/// Maximum number of findings retained in a single [`ObservabilityReport`].
pub const MAX_FINDINGS: usize = 500;

const MAX_WALK_ENTRIES: usize = 50_000;
const MAX_SOURCE_FILES: usize = 10_000;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 32_000_000;
const MAX_DOCS_PER_FILE: usize = 2_000;
const MAX_LIST_ITEMS: usize = 2_000;

const RULE_MISSING_TELEMETRY: &str = "observability-missing-telemetry-evidence";
const RULE_PII_IN_LOGS: &str = "observability-pii-in-logs";

const BUILTIN_SENSITIVE_IDENTIFIERS: &[&str] = &[
    "password",
    "passwd",
    "secret_key",
    "access_token",
    "credit_card",
    "iban",
    "ssn",
];

/// One static observability finding with deterministic identity and ISO 25010 sub-attribute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservabilityFinding {
    pub id: String,
    pub rule: String,
    pub severity: Severity,
    pub service_or_file: String,
    pub message: String,
    pub sub_attribute: QualitySubAttribute,
    pub heuristic: bool,
}

impl Ord for ObservabilityFinding {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.severity,
            &self.rule,
            &self.service_or_file,
            &self.id,
            self.sub_attribute,
            self.heuristic,
            &self.message,
        )
            .cmp(&(
                other.severity,
                &other.rule,
                &other.service_or_file,
                &other.id,
                other.sub_attribute,
                other.heuristic,
                &other.message,
            ))
    }
}

impl PartialOrd for ObservabilityFinding {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Deterministic, bounded output of [`analyze_observability`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservabilityReport {
    pub findings: Vec<ObservabilityFinding>,
    pub truncated_findings: usize,
    pub diagnostics: Vec<String>,
}

/// Bounded max-heap keeping the smallest [`MAX_FINDINGS`] findings in `O(MAX_FINDINGS)` memory.
struct FindingCollector {
    heap: BinaryHeap<ObservabilityFinding>,
    truncated: usize,
}

impl FindingCollector {
    fn new() -> Self {
        Self {
            heap: BinaryHeap::with_capacity(MAX_FINDINGS.min(64)),
            truncated: 0,
        }
    }

    fn push(&mut self, finding: ObservabilityFinding) {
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

    fn finish(self, diagnostics: &mut Vec<String>) -> (Vec<ObservabilityFinding>, usize) {
        let findings = self.heap.into_sorted_vec();
        if self.truncated > 0 {
            diagnostics.push(format!(
                "Observability findings capped at {MAX_FINDINGS}; {} additional findings omitted.",
                self.truncated
            ));
        }
        (findings, self.truncated)
    }
}

struct ServiceEntry {
    id: String,
    name: String,
    source_prefix: Option<String>,
    has_telemetry: bool,
}

impl ServiceEntry {
    fn owns_file(&self, rel: &str) -> bool {
        let Some(prefix) = self.source_prefix.as_deref() else {
            return false;
        };
        prefix.is_empty()
            || rel == prefix
            || (rel.len() > prefix.len()
                && rel.starts_with(prefix)
                && rel.as_bytes()[prefix.len()] == b'/')
    }
}

/// Tracks static telemetry evidence across all services in a `ServiceTopology`.
struct TelemetryIndex {
    services: Vec<ServiceEntry>,
}

impl TelemetryIndex {
    fn from_topology(topology: &ServiceTopology) -> Self {
        let mut seen = HashSet::new();
        let mut services = Vec::new();
        for svc in &topology.services {
            if !seen.insert(svc.id.clone()) {
                continue;
            }
            let prefix = svc
                .build_context
                .as_deref()
                .or_else(|| {
                    svc.project.as_deref().and_then(|proj_id| {
                        topology
                            .projects
                            .iter()
                            .find(|p| p.id == proj_id)
                            .map(|p| p.path.as_str())
                    })
                })
                .map(normalize_rel_prefix);
            services.push(ServiceEntry {
                id: svc.id.clone(),
                name: svc.name.clone(),
                source_prefix: prefix,
                has_telemetry: false,
            });
        }
        Self { services }
    }

    fn is_empty(&self) -> bool {
        self.services.is_empty()
    }

    fn needs_telemetry_for(&self, rel: &str) -> bool {
        self.services
            .iter()
            .any(|s| !s.has_telemetry && s.owns_file(rel))
    }

    fn mark_file_telemetry(&mut self, rel: &str) {
        for svc in &mut self.services {
            if !svc.has_telemetry && svc.owns_file(rel) {
                svc.has_telemetry = true;
            }
        }
    }

    fn mark_service(&mut self, name: &str) {
        for svc in &mut self.services {
            if svc.id == name || svc.name == name {
                svc.has_telemetry = true;
            }
        }
    }

    fn inspect_yaml(&mut self, rel: &str, text: &str, diagnostics: &mut Vec<String>) {
        if too_many_flow_bytes(text) {
            diagnostics.push(format!(
                "{rel}: YAML manifest skipped because flow-collection limit was exceeded"
            ));
            return;
        }
        for doc in serde_yaml_ng::Deserializer::from_str(text).take(MAX_DOCS_PER_FILE) {
            match Value::deserialize(doc) {
                Ok(value) => self.apply_yaml_doc(&value),
                Err(_) => {
                    diagnostics.push(format!("{rel}: malformed or unrendered YAML skipped"));
                    break;
                }
            }
        }
    }

    fn apply_yaml_doc(&mut self, doc: &Value) {
        if let Some(svc_map) = doc.get("services").and_then(Value::as_mapping) {
            for (key, val) in svc_map {
                let Some(name) = key.as_str() else { continue };
                if compose_service_has_telemetry(val) {
                    self.mark_service(name);
                }
            }
        }
        if doc.get("kind").and_then(Value::as_str) == Some("List")
            && let Some(items) = doc.get("items").and_then(Value::as_sequence)
        {
            for item in items.iter().take(MAX_LIST_ITEMS) {
                self.apply_k8s_workload(item);
            }
            return;
        }
        self.apply_k8s_workload(doc);
    }

    fn apply_k8s_workload(&mut self, doc: &Value) {
        if !k8s_doc_has_telemetry(doc) {
            return;
        }
        if let Some(name) = doc
            .get("metadata")
            .and_then(|m| m.get("name"))
            .and_then(Value::as_str)
        {
            self.mark_service(name);
        }
        for container in k8s_containers(doc) {
            if let Some(name) = container.get("name").and_then(Value::as_str) {
                self.mark_service(name);
            }
        }
    }

    fn emit_missing(&self, collector: &mut FindingCollector) {
        for svc in &self.services {
            if svc.has_telemetry {
                continue;
            }
            collector.push(ObservabilityFinding {
                id: format!("obs:missing-telemetry:{}", svc.id),
                rule: RULE_MISSING_TELEMETRY.to_string(),
                severity: Severity::Info,
                service_or_file: svc.id.clone(),
                message: format!(
                    "Heuristic: no static telemetry evidence (OTLP/Prometheus/metrics manifest config or tracing/metrics import) found for service `{}`.",
                    svc.id
                ),
                sub_attribute: QualitySubAttribute::Operability,
                heuristic: true,
            });
        }
    }
}

struct WorkspaceScanner<'a> {
    root: &'a Path,
    sensitive: HashSet<String>,
    telemetry: TelemetryIndex,
    collector: FindingCollector,
    diagnostics: Vec<String>,
}

impl<'a> WorkspaceScanner<'a> {
    fn scan(&mut self, excludes: &Excludes) {
        let mut scanned_files = 0usize;
        let mut total_bytes = 0usize;

        for (idx, entry_result) in walk_project(self.root, excludes).enumerate() {
            if idx >= MAX_WALK_ENTRIES {
                self.diagnostics
                    .push("Observability walk entry limit reached.".to_string());
                break;
            }
            let Ok(entry) = entry_result else {
                self.diagnostics
                    .push("Observability walk encountered an unreadable entry.".to_string());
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
            let lang = ext.and_then(ScanLang::from_extension);
            let is_yaml = ext.is_some_and(is_yaml_ext);
            if lang.is_none() && (!is_yaml || self.telemetry.is_empty()) {
                continue;
            }
            if scanned_files >= MAX_SOURCE_FILES || total_bytes >= MAX_TOTAL_BYTES {
                self.diagnostics.push(format!(
                    "{rel}: observability file or byte budget reached; remaining files skipped"
                ));
                break;
            }
            let Ok(rel_path) = entry.path().strip_prefix(self.root) else {
                continue;
            };
            scanned_files += 1;
            total_bytes = total_bytes.saturating_add(self.inspect_file(rel_path, &rel, lang));
        }
    }

    fn inspect_file(&mut self, rel_path: &Path, rel: &str, lang: Option<ScanLang>) -> usize {
        if rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            self.diagnostics
                .push(format!("{rel}: skipped non-normal path"));
            return 0;
        }
        let bytes = match read_repo_file(self.root, rel_path, MAX_FILE_BYTES) {
            Ok(b) => b,
            Err(_) => {
                self.diagnostics.push(format!(
                    "{rel}: skipped file (exceeds size limit or unreadable within safe bounds)"
                ));
                return 0;
            }
        };
        let len = bytes.len();
        let Ok(text) = String::from_utf8(bytes) else {
            self.diagnostics
                .push(format!("{rel}: skipped non-UTF-8 file"));
            return len;
        };
        if let Some(scan_lang) = lang {
            self.inspect_source(rel, &text, scan_lang);
        } else {
            self.telemetry
                .inspect_yaml(rel, &text, &mut self.diagnostics);
        }
        len
    }

    fn inspect_source(&mut self, rel: &str, text: &str, lang: ScanLang) {
        let check_telemetry = self.telemetry.needs_telemetry_for(rel);
        let scanned = scan_source_file(text, lang, &self.sensitive, check_telemetry);
        if scanned.has_telemetry_import {
            self.telemetry.mark_file_telemetry(rel);
        }
        self.record_pii_hits(rel, scanned.pii_matches);
    }

    fn record_pii_hits(&mut self, rel: &str, hits: Vec<PiiMatch>) {
        for hit in hits {
            let joined = hit.identifiers.join(", ");
            self.collector.push(ObservabilityFinding {
                id: format!("obs:pii-in-logs:{rel}:{}:{}", hit.line, hit.col),
                rule: RULE_PII_IN_LOGS.to_string(),
                severity: Severity::Warning,
                service_or_file: rel.to_string(),
                message: format!(
                    "Log call `{}` at line {} references sensitive identifier(s): {joined}.",
                    hit.sink, hit.line
                ),
                sub_attribute: QualitySubAttribute::Confidentiality,
                heuristic: false,
            });
        }
    }
}

/// Analyze repository files and `ServiceTopology` for static observability gaps
/// and potential PII exposure in log calls.
#[tracing::instrument(skip_all)]
pub fn analyze_observability(
    root: &Path,
    topology: &ServiceTopology,
    config: &Config,
) -> ObservabilityReport {
    let mut diagnostics = Vec::new();
    let excludes = match Excludes::new(&config.project.exclude) {
        Ok(ex) => ex,
        Err(err) => {
            diagnostics.push(format!("Invalid project.exclude configuration: {err}"));
            Excludes::new(&[]).expect("empty excludes")
        }
    };
    let mut scanner = WorkspaceScanner {
        root,
        sensitive: build_sensitive_identifiers(config),
        telemetry: TelemetryIndex::from_topology(topology),
        collector: FindingCollector::new(),
        diagnostics,
    };

    scanner.scan(&excludes);
    scanner.telemetry.emit_missing(&mut scanner.collector);

    scanner.diagnostics.sort();
    let (findings, truncated_findings) = scanner.collector.finish(&mut scanner.diagnostics);
    ObservabilityReport {
        findings,
        truncated_findings,
        diagnostics: scanner.diagnostics,
    }
}

fn build_sensitive_identifiers(config: &Config) -> HashSet<String> {
    let mut set: HashSet<String> = BUILTIN_SENSITIVE_IDENTIFIERS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let dc = &config.security.data_classification;
    for table in &dc.tables {
        if table.classification.is_sensitive() {
            for col in &table.columns {
                let cleaned = col.trim().to_ascii_lowercase();
                if !cleaned.is_empty() {
                    set.insert(cleaned);
                }
            }
        }
    }
    for index in &dc.indices {
        if index.classification.is_sensitive() {
            for field in &index.fields {
                let cleaned = field.trim().to_ascii_lowercase();
                if !cleaned.is_empty() {
                    set.insert(cleaned);
                }
            }
        }
    }
    set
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

fn compose_service_has_telemetry(svc: &Value) -> bool {
    let has_env = svc
        .get("environment")
        .is_some_and(|v| kv_block_matches(v, is_telemetry_env_key));
    let has_labels = svc
        .get("labels")
        .is_some_and(|v| kv_block_matches(v, is_telemetry_annotation_key));
    let has_ports = svc
        .get("ports")
        .and_then(Value::as_sequence)
        .is_some_and(|ports| ports.iter().any(compose_port_is_telemetry));
    has_env || has_labels || has_ports
}

fn k8s_doc_has_telemetry(doc: &Value) -> bool {
    let top_ann = doc
        .get("metadata")
        .and_then(|m| m.get("annotations"))
        .is_some_and(|v| kv_block_matches(v, is_telemetry_annotation_key));
    let tpl_ann = doc
        .get("spec")
        .and_then(|s| s.get("template"))
        .and_then(|t| t.get("metadata"))
        .and_then(|m| m.get("annotations"))
        .is_some_and(|v| kv_block_matches(v, is_telemetry_annotation_key));
    if top_ann || tpl_ann {
        return true;
    }
    k8s_containers(doc).into_iter().any(|container| {
        let has_env = container
            .get("env")
            .and_then(Value::as_sequence)
            .is_some_and(|envs| {
                envs.iter().any(|e| {
                    e.get("name")
                        .and_then(Value::as_str)
                        .is_some_and(is_telemetry_env_key)
                })
            });
        let has_port = container
            .get("ports")
            .and_then(Value::as_sequence)
            .is_some_and(|ports| ports.iter().any(k8s_port_is_telemetry));
        has_env || has_port
    })
}

fn k8s_containers(doc: &Value) -> Vec<&Value> {
    let seq = doc
        .get("spec")
        .and_then(|s| s.get("template"))
        .and_then(|t| t.get("spec"))
        .and_then(|s| s.get("containers"))
        .and_then(Value::as_sequence)
        .or_else(|| {
            doc.get("spec")
                .and_then(|s| s.get("containers"))
                .and_then(Value::as_sequence)
        });
    seq.map(|items| items.iter().collect()).unwrap_or_default()
}

fn kv_block_matches(val: &Value, pred: fn(&str) -> bool) -> bool {
    if let Some(map) = val.as_mapping() {
        return map.keys().filter_map(Value::as_str).any(pred);
    }
    if let Some(seq) = val.as_sequence() {
        return seq.iter().filter_map(Value::as_str).any(|entry| {
            let key = entry.split('=').next().unwrap_or(entry).trim();
            pred(key)
        });
    }
    false
}

fn compose_port_is_telemetry(port: &Value) -> bool {
    if let Some(raw) = port.as_str() {
        return raw
            .split([':', '/'])
            .any(|tok| matches!(tok.trim(), "4317" | "4318" | "9464"))
            || raw.to_ascii_lowercase().contains("metrics");
    }
    port.get("target")
        .and_then(Value::as_u64)
        .is_some_and(|p| matches!(p, 4317 | 4318 | 9464))
}

fn k8s_port_is_telemetry(port: &Value) -> bool {
    let named = port
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains("metrics")
                || lower.contains("prometheus")
                || lower.contains("otlp")
                || lower.contains("otel")
        });
    let num = port
        .get("containerPort")
        .and_then(Value::as_u64)
        .is_some_and(|p| matches!(p, 4317 | 4318 | 9464));
    named || num
}

fn is_telemetry_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "OTEL_",
        "OTLP_",
        "PROMETHEUS_",
        "METRICS_",
        "JAEGER_",
        "ZIPKIN_",
        "DD_AGENT_HOST",
        "DATADOG_",
        "NEW_RELIC_",
        "SENTRY_DSN",
    ]
    .iter()
    .any(|prefix| upper.starts_with(prefix))
}

fn is_telemetry_annotation_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("prometheus.io/")
        || lower.starts_with("instrumentation.opentelemetry.io/")
        || lower.starts_with("ad.datadoghq.com/")
}

fn normalize_rel_prefix(raw: &str) -> String {
    let mut s = raw.replace('\\', "/");
    while let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_string();
    }
    let trimmed = s.trim_matches('/');
    if trimmed == "." {
        String::new()
    } else {
        trimmed.to_string()
    }
}

fn is_yaml_ext(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
}

fn is_vcs_or_build_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".svelo" | "target" | "node_modules" | "dist" | "build" | "__pycache__" | ".venv"
    )
}
