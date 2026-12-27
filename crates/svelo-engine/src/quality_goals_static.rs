//! Static quality-signal adapters (`ResilienceSignals`, `ObservabilitySignals`,
//! `PortabilitySignals`, `TestabilitySignals`), bounded `AdvisoryCollector`, and
//! single-extraction lazy `TopologyCache` for `quality_goal_assessment`.
//!
//! Kept as a sibling module under `quality_goals_sources.rs` to stay below the
//! per-module compactness ceiling without touching `lib.rs`. Imports target
//! external workspace crates or leaf sibling modules only (never `super::*` or
//! `crate::*` re-exports) so no file cycle is introduced under `deny_cycles = "file"`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use svelo_core::{
    Config, Excludes, Finding, FindingKind, GoalAdvisory, GoalKpi, Graph, Report, ServiceTopology,
    Severity, Status, Summary,
};

/// Upper bound on advisories emitted per evidence source to prevent unbounded
/// output amplification while keeping exact KPI counts.
pub(super) const MAX_ADVISORIES: usize = 10_000;
/// Maximum UTF-8 byte length of any single `GoalAdvisory` field (`id`,
/// `package`, `severity`), preventing `O(|field| * |items|)` amplification.
pub(super) const MAX_ADVISORY_FIELD_BYTES: usize = 256;
/// Maximum total UTF-8 bytes across all advisories emitted by one source.
pub(super) const MAX_ADVISORY_TOTAL_BYTES: usize = 2 * 1024 * 1024;

pub(crate) type Snapshot = (String, Vec<GoalKpi>, Vec<GoalAdvisory>);

/// Shared immutable inputs for evidence source adapters in one assessment pass.
pub(crate) struct SourceCtx<'a> {
    pub(crate) root: &'a Path,
    pub(crate) config: &'a Config,
    pub(crate) graph: &'a Graph,
    pub(crate) findings: &'a [Finding],
}

/// Lazily extracts `ServiceTopology` at most once per `quality_goal_assessment`
/// call and shares it across trust-boundary, static-signal, and contract adapters.
pub(crate) struct TopologyCache {
    with_trust: bool,
    loaded: bool,
    topology: Option<ServiceTopology>,
}

impl TopologyCache {
    pub(crate) fn new(with_trust: bool) -> Self {
        Self {
            with_trust,
            loaded: false,
            topology: None,
        }
    }

    pub(crate) fn get(&mut self, root: &Path, config: &Config) -> Option<&ServiceTopology> {
        if !self.loaded {
            self.loaded = true;
            self.topology = if self.with_trust {
                crate::security_boundaries::analyze_services_with_trust(root, config).ok()
            } else {
                svelo_services::analyze_services(root).ok()
            };
        }
        self.topology.as_ref()
    }
}

/// Bounded advisory collector enforcing per-field UTF-8 byte caps, total byte
/// budget, and advisory count ceiling.
pub(super) struct AdvisoryCollector {
    items: Vec<GoalAdvisory>,
    used_bytes: usize,
}

impl AdvisoryCollector {
    pub(super) fn new() -> Self {
        Self {
            items: Vec::new(),
            used_bytes: 0,
        }
    }

    pub(super) fn is_full(&self) -> bool {
        self.items.len() >= MAX_ADVISORIES || self.used_bytes >= MAX_ADVISORY_TOTAL_BYTES
    }

    pub(super) fn push_parts(&mut self, id_parts: &[&str], package: &str, severity: &str) {
        if self.is_full() {
            return;
        }
        let id = join_capped(id_parts, ':');
        let package = cap_str(package, MAX_ADVISORY_FIELD_BYTES).to_owned();
        let severity = cap_str(severity, MAX_ADVISORY_FIELD_BYTES).to_owned();
        let entry_bytes = id.len() + package.len() + severity.len();
        if self.used_bytes.saturating_add(entry_bytes) > MAX_ADVISORY_TOTAL_BYTES {
            self.used_bytes = MAX_ADVISORY_TOTAL_BYTES;
            return;
        }
        self.used_bytes += entry_bytes;
        self.items.push(GoalAdvisory {
            id,
            package,
            severity,
        });
    }

    pub(super) fn into_vec(self) -> Vec<GoalAdvisory> {
        self.items
    }
}

pub(super) fn absent() -> Snapshot {
    ("absent".into(), Vec::new(), Vec::new())
}

pub(super) fn kpi(name: &str, value: impl Into<f64>) -> GoalKpi {
    GoalKpi {
        name: name.into(),
        value: value.into(),
    }
}

pub(super) fn count(value: usize) -> f64 {
    value as f64
}

pub(super) fn cap_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(super) fn join_capped(parts: &[&str], sep: char) -> String {
    let mut out = String::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            if out.len() + sep.len_utf8() > MAX_ADVISORY_FIELD_BYTES {
                break;
            }
            out.push(sep);
        }
        let rem = MAX_ADVISORY_FIELD_BYTES.saturating_sub(out.len());
        let slice = cap_str(part, rem);
        out.push_str(slice);
        if slice.len() < part.len() {
            break;
        }
    }
    out
}

fn severity_str(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

fn excludes_for(config: &Config) -> Excludes {
    Excludes::new(&config.project.exclude)
        .unwrap_or_else(|_| Excludes::new(&[]).expect("empty excludes"))
}

fn normalize_dir_prefix(raw: &str) -> &str {
    raw.trim()
        .trim_start_matches("./")
        .trim_start_matches('/')
        .trim_end_matches('/')
}

/// Maps each service id/name to a repo-relative path for goal scope matching.
fn service_scope_map(topology: &ServiceTopology) -> HashMap<&str, String> {
    let projects: HashMap<&str, &str> = topology
        .projects
        .iter()
        .map(|p| (p.id.as_str(), p.path.as_str()))
        .collect();
    let mut map = HashMap::with_capacity(topology.services.len() * 2);
    for svc in &topology.services {
        let path = svc
            .build_context
            .as_deref()
            .or_else(|| {
                svc.project
                    .as_deref()
                    .and_then(|id| projects.get(id).copied())
            })
            .map(normalize_dir_prefix)
            .filter(|p| !p.is_empty() && *p != ".")
            .map(|p| format!("{p}/{}", svc.id))
            .or_else(|| {
                svc.compose_file
                    .contains('/')
                    .then(|| svc.compose_file.clone())
            });
        if let Some(resolved) = path {
            map.insert(svc.id.as_str(), resolved.clone());
            map.entry(svc.name.as_str()).or_insert(resolved);
        }
    }
    map
}

pub(super) fn resilience_signals(ctx: &SourceCtx<'_>, topology: &ServiceTopology) -> Snapshot {
    let excludes = excludes_for(ctx.config);
    let report = svelo_services::analyze_resilience(ctx.root, topology, &excludes);
    let has_evidence = !topology.services.is_empty()
        || !topology.datastores.nodes.is_empty()
        || !report.findings.is_empty()
        || !report.diagnostics.is_empty();
    if !has_evidence {
        return absent();
    }
    let scope_map = service_scope_map(topology);
    let (mut single, mut probes, mut limits, mut chains, mut shared) = (0, 0, 0, 0, 0);
    let mut advisories = AdvisoryCollector::new();
    for f in &report.findings {
        match f.rule.as_str() {
            "resilience-single-replica" => single += 1,
            "resilience-missing-probes" => probes += 1,
            "resilience-missing-resource-limits" => limits += 1,
            "resilience-cascading-sync-chain" => chains += 1,
            "resilience-shared-fate-datastore" => shared += 1,
            _ => {}
        }
        if !advisories.is_full() {
            let pkg = scope_map
                .get(f.service_or_file.as_str())
                .map(String::as_str)
                .unwrap_or(&f.service_or_file);
            advisories.push_parts(&[&f.id], pkg, severity_str(f.severity));
        }
    }
    let total = report
        .findings
        .len()
        .saturating_add(report.truncated_findings);
    let kpis = vec![
        kpi("findings", count(total)),
        kpi("single_replica", count(single)),
        kpi("missing_probes", count(probes)),
        kpi("missing_resource_limits", count(limits)),
        kpi("cascading_sync_chain", count(chains)),
        kpi("shared_fate_datastore", count(shared)),
    ];
    let status = if report.truncated_findings > 0 || !report.diagnostics.is_empty() {
        "partial"
    } else {
        "ready"
    };
    (status.into(), kpis, advisories.into_vec())
}

pub(super) fn observability_signals(ctx: &SourceCtx<'_>, topology: &ServiceTopology) -> Snapshot {
    let report = svelo_services::analyze_observability(ctx.root, topology, ctx.config);
    if topology.services.is_empty() && report.findings.is_empty() && report.diagnostics.is_empty() {
        return absent();
    }
    let scope_map = service_scope_map(topology);
    let (mut missing, mut pii) = (0usize, 0usize);
    let mut advisories = AdvisoryCollector::new();
    for f in &report.findings {
        match f.rule.as_str() {
            "observability-missing-telemetry-evidence" => missing += 1,
            "observability-pii-in-logs" => pii += 1,
            _ => {}
        }
        if !advisories.is_full() {
            let suffix =
                f.id.strip_prefix("obs:missing-telemetry:")
                    .or_else(|| f.id.strip_prefix("obs:pii-in-logs:"))
                    .unwrap_or(&f.service_or_file);
            let pkg = scope_map
                .get(f.service_or_file.as_str())
                .map(String::as_str)
                .unwrap_or(&f.service_or_file);
            advisories.push_parts(&[&f.rule, suffix], pkg, severity_str(f.severity));
        }
    }
    let total = report
        .findings
        .len()
        .saturating_add(report.truncated_findings);
    let kpis = vec![
        kpi("findings", count(total)),
        kpi("missing_telemetry_evidence", count(missing)),
        kpi("pii_in_logs", count(pii)),
        kpi("services_checked", count(topology.services.len())),
    ];
    let status = if report.truncated_findings > 0 || !report.diagnostics.is_empty() {
        "partial"
    } else {
        "ready"
    };
    (status.into(), kpis, advisories.into_vec())
}

pub(super) fn portability_signals(ctx: &SourceCtx<'_>, topology: &ServiceTopology) -> Snapshot {
    let report = svelo_services::analyze_portability(ctx.root, ctx.graph, topology, ctx.config);
    let has_evidence = !topology.services.is_empty()
        || !ctx.graph.nodes.is_empty()
        || !report.findings.is_empty()
        || report.unpinned_images > 0
        || report.cloud_sdk_in_domain > 0
        || report.terraform_cloud_providers > 0
        || !report.diagnostics.is_empty();
    if !has_evidence {
        return absent();
    }
    let mut advisories = AdvisoryCollector::new();
    for f in &report.findings {
        if advisories.is_full() {
            break;
        }
        let pkg = if f.rule == "portability-single-cloud-terraform"
            && f.service_or_file != "."
            && !f.service_or_file.ends_with('/')
        {
            Cow::Owned(format!("{}/", f.service_or_file))
        } else {
            Cow::Borrowed(f.service_or_file.as_str())
        };
        advisories.push_parts(&[&f.id], &pkg, severity_str(f.severity));
    }
    let kpis = vec![
        kpi("unpinned_images", count(report.unpinned_images)),
        kpi("cloud_sdk_in_domain", count(report.cloud_sdk_in_domain)),
        kpi(
            "terraform_cloud_providers",
            count(report.terraform_cloud_providers),
        ),
    ];
    let status = if report.truncated_findings > 0 || !report.diagnostics.is_empty() {
        "partial"
    } else {
        "ready"
    };
    (status.into(), kpis, advisories.into_vec())
}

pub(super) fn testability_signals(
    graph: &Graph,
    findings: &[Finding],
    inline_tested: &HashSet<String>,
) -> Snapshot {
    if graph.nodes.is_empty() {
        return absent();
    }
    let cycle_report = Report {
        schema_version: 1,
        summary: Summary {
            nodes: graph.nodes.len() as u32,
            edges: graph.edges.len() as u32,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: BTreeMap::new(),
        findings: findings
            .iter()
            .filter(|f| f.kind == FindingKind::Cycle)
            .cloned()
            .collect(),
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: None,
    };
    let report =
        svelo_analysis::analyze_testability_with_inline_tests(graph, &cycle_report, inline_tested);
    if report.production_modules == 0 && report.findings.is_empty() {
        return absent();
    }
    let mut advisories = AdvisoryCollector::new();
    for f in &report.findings {
        if advisories.is_full() {
            break;
        }
        advisories.push_parts(&[&f.id], &f.node, severity_str(f.severity));
    }
    let kpis = vec![
        kpi("production_modules", count(report.production_modules)),
        kpi("modules_with_tests", count(report.modules_with_tests)),
        kpi("untested_high_fan_in", count(report.untested_high_fan_in)),
        kpi("high_concrete_fan_out", count(report.high_concrete_fan_out)),
    ];
    ("ready".into(), kpis, advisories.into_vec())
}
