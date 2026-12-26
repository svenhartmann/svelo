//! Lazy evidence source adapters wired into `quality_goal_assessment`.
//!
//! Each adapter reads only existing Svelo snapshots or static/semantic
//! analyses already available for the repository, never runs external
//! scanners or compilers, never follows symlinks, and bounds advisory output.
//! Imports target sibling submodules directly (never `crate::*` re-exports
//! from `lib.rs`) to avoid closing a file cycle under `deny_cycles = "file"`.

use std::path::Path;

use svelo_core::{
    Config, EvidenceSource, GoalAdvisory, GoalKpi, Graph, HotspotArchetype, HotspotSeverity,
};

/// Upper bound on advisories emitted per evidence source to prevent unbounded
/// output amplification while keeping exact KPI counts.
const MAX_ADVISORIES: usize = 10_000;
/// Maximum UTF-8 byte length of any single `GoalAdvisory` field (`id`,
/// `package`, `severity`), preventing `O(|field| * |items|)` amplification.
const MAX_ADVISORY_FIELD_BYTES: usize = 256;
/// Maximum total UTF-8 bytes across all advisories emitted by one source.
const MAX_ADVISORY_TOTAL_BYTES: usize = 2 * 1024 * 1024;

pub(crate) type Snapshot = (String, Vec<GoalKpi>, Vec<GoalAdvisory>);

struct AdvisoryCollector {
    items: Vec<GoalAdvisory>,
    used_bytes: usize,
}

impl AdvisoryCollector {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            used_bytes: 0,
        }
    }

    fn is_full(&self) -> bool {
        self.items.len() >= MAX_ADVISORIES || self.used_bytes >= MAX_ADVISORY_TOTAL_BYTES
    }

    fn push_parts(&mut self, id_parts: &[&str], package: &str, severity: &str) {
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

    fn into_vec(self) -> Vec<GoalAdvisory> {
        self.items
    }
}

/// Reads one of the extended Svelo evidence sources on demand, returning
/// `None` for sources not handled by this module.
pub(crate) fn read_source(
    source: EvidenceSource,
    root: &Path,
    config: &Config,
    graph: &Graph,
) -> Option<Snapshot> {
    match source {
        EvidenceSource::TrustBoundaries => Some(trust_boundaries(root, config)),
        EvidenceSource::RuntimeProfile => Some(runtime_profile(root)),
        EvidenceSource::StaticPerformance => Some(static_performance(root, config, graph)),
        EvidenceSource::ApiContracts => Some(api_contracts(root)),
        EvidenceSource::DataContracts => Some(data_contracts(root)),
        EvidenceSource::HotspotProfiles => Some(hotspot_profiles(root, config, graph)),
        EvidenceSource::QualitySarif => Some(quality_sarif(root, config, graph)),
        _ => None,
    }
}

fn absent() -> Snapshot {
    ("absent".into(), Vec::new(), Vec::new())
}

fn kpi(name: &str, value: impl Into<f64>) -> GoalKpi {
    GoalKpi {
        name: name.into(),
        value: value.into(),
    }
}

fn count(value: usize) -> f64 {
    value as f64
}

fn cap_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn join_capped(parts: &[&str], sep: char) -> String {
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

fn trust_boundaries(root: &Path, config: &Config) -> Snapshot {
    let Ok(topology) = crate::security_boundaries::analyze_services_with_trust(root, config) else {
        return absent();
    };
    if topology.services.is_empty() && topology.trust_boundaries.is_empty() {
        return absent();
    }
    let tb = &topology.trust_boundaries;
    let status = if topology.complete {
        "ready"
    } else {
        "partial"
    };
    let kpis = vec![
        kpi("zones", count(tb.zones.len())),
        kpi("public_datastores", count(tb.summary.public_datastores)),
        kpi("lineage_paths", count(tb.summary.lineage_paths)),
        kpi("findings", count(tb.findings.len())),
    ];
    let mut advisories = AdvisoryCollector::new();
    for f in &tb.findings {
        if advisories.is_full() {
            break;
        }
        let pkg = f.services.first().map(String::as_str).unwrap_or(&f.subject);
        advisories.push_parts(&[&f.id], pkg, &f.severity);
    }
    (status.into(), kpis, advisories.into_vec())
}

fn runtime_profile(root: &Path) -> Snapshot {
    let Some(profile) = crate::runtime_traces::runtime_profile(root, None) else {
        return absent();
    };
    if profile.spans == 0 && !profile.complete {
        return ("error".into(), Vec::new(), Vec::new());
    }
    let (mut n_plus_one, mut chatty, mut slow) = (0usize, 0usize, 0usize);
    let mut advisories = AdvisoryCollector::new();
    for f in &profile.findings {
        match f.kind.as_str() {
            "n_plus_one" => n_plus_one += 1,
            "chatty_endpoint" => chatty += 1,
            "slow_statement" => slow += 1,
            _ => {}
        }
        if !advisories.is_full() {
            let pkg = f
                .call_site
                .as_ref()
                .and_then(|s| s.file.as_deref())
                .unwrap_or(&f.service);
            advisories.push_parts(
                &["runtime", &f.kind, &f.service, &f.subject],
                pkg,
                "warning",
            );
        }
    }
    let mut kpis = vec![
        kpi("n_plus_one", count(n_plus_one)),
        kpi("chatty_endpoint", count(chatty)),
        kpi("slow_statement", count(slow)),
        kpi("spans", profile.spans as f64),
    ];
    if let Some(p95) = profile
        .endpoints
        .iter()
        .map(|e| e.duration_ms.p95)
        .filter(|v| v.is_finite())
        .reduce(f64::max)
    {
        kpis.push(kpi("p95_latency_ms", p95));
    }
    let status = if profile.complete { "ready" } else { "partial" };
    (status.into(), kpis, advisories.into_vec())
}

fn static_performance(root: &Path, config: &Config, graph: &Graph) -> Snapshot {
    let Some(sem) = graph.semantic.as_ref() else {
        return absent();
    };
    if !matches!(sem.status.as_str(), "ready" | "partial") {
        return absent();
    }
    let Ok(report) = crate::loop_depth::analyze_loops_and_n_plus_one(root, config) else {
        return absent();
    };
    let candidates = report.n_plus_one_candidates.len();
    let mut advisories = AdvisoryCollector::new();
    for c in &report.n_plus_one_candidates {
        if advisories.is_full() {
            break;
        }
        let line = c.line.to_string();
        advisories.push_parts(
            &["static-n-plus-one", &c.file, &line, &c.target],
            &c.file,
            "warning",
        );
    }
    let kpis = vec![
        kpi("static_n_plus_one_candidates", count(candidates)),
        kpi("n_plus_one", count(candidates)),
        kpi(
            "nested_loop_hotspots",
            count(report.nested_loop_hotspots.len()),
        ),
    ];
    let status =
        if sem.status == "ready" && report.language_coverage.iter().all(|l| l.status == "ready") {
            "ready"
        } else {
            "partial"
        };
    (status.into(), kpis, advisories.into_vec())
}

fn api_contracts(root: &Path) -> Snapshot {
    let topology = svelo_services::analyze_services(root).unwrap_or_default();
    let report = crate::api_contracts::read_api_contracts(root, &topology);
    let openapi_ok = matches!(report.status.as_str(), "ready" | "partial" | "stale");
    let graphql_ok = report
        .graphql
        .as_ref()
        .is_some_and(|g| matches!(g.status.as_str(), "ready" | "partial"));
    if !openapi_ok && !graphql_ok {
        return absent();
    }
    let mut advisories = AdvisoryCollector::new();
    let mut breaking = 0usize;
    if openapi_ok {
        breaking += collect_openapi_breaking(&report.contracts, &mut advisories);
    }
    let mut contracts_count = if openapi_ok {
        report.contracts.len()
    } else {
        0
    };
    if let Some(gql) = report.graphql.as_ref().filter(|_| graphql_ok) {
        contracts_count += gql.schemas.len();
        breaking += collect_graphql_breaking(&gql.changes, &mut advisories);
    }
    let status = combined_api_status(&report.status, report.graphql.as_ref());
    let kpis = vec![
        kpi("breaking_changes", count(breaking)),
        kpi("contracts", count(contracts_count)),
    ];
    (status.into(), kpis, advisories.into_vec())
}

fn collect_openapi_breaking(
    contracts: &[crate::api_contracts::ApiContract],
    out: &mut AdvisoryCollector,
) -> usize {
    let mut breaking = 0usize;
    for contract in contracts {
        for change in &contract.changes {
            if change.severity != "breaking" {
                continue;
            }
            breaking += 1;
            out.push_parts(
                &[
                    "openapi",
                    &contract.provider,
                    &change.kind,
                    &change.operation,
                ],
                &contract.provider,
                "error",
            );
        }
    }
    breaking
}

fn collect_graphql_breaking(
    changes: &[svelo_services::GraphqlChange],
    out: &mut AdvisoryCollector,
) -> usize {
    let mut breaking = 0usize;
    for change in changes {
        if change.severity != "breaking" {
            continue;
        }
        breaking += 1;
        let pkg = change.consumers.first().map(String::as_str).unwrap_or("");
        out.push_parts(&["graphql", &change.kind, &change.operation], pkg, "error");
    }
    breaking
}

fn combined_api_status(
    openapi_status: &str,
    graphql: Option<&svelo_services::GraphqlReport>,
) -> &'static str {
    if openapi_status == "stale" {
        "stale"
    } else if matches!(openapi_status, "partial" | "error")
        || graphql.is_some_and(|g| matches!(g.status.as_str(), "partial" | "error"))
    {
        "partial"
    } else {
        "ready"
    }
}

fn data_contracts(root: &Path) -> Snapshot {
    let topology = svelo_services::analyze_services(root).unwrap_or_default();
    let odcs = svelo_services::compare_odcs_baseline(root, &topology);
    let no_evidence = odcs.contracts.is_empty()
        && odcs.findings.is_empty()
        && odcs.changes.is_empty()
        && matches!(
            odcs.comparison_status.as_str(),
            "no_baseline" | "invalid_baseline"
        );
    if no_evidence {
        return absent();
    }
    let mut advisories = AdvisoryCollector::new();
    let mut breaking = 0usize;
    for c in &odcs.changes {
        if c.severity != "breaking" {
            continue;
        }
        breaking += 1;
        if advisories.is_full() {
            continue;
        }
        let target = match c.property.as_deref() {
            Some(prop) if !prop.is_empty() => join_capped(&[&c.object, prop], '.'),
            _ => cap_str(&c.object, MAX_ADVISORY_FIELD_BYTES).to_owned(),
        };
        let pkg = c
            .consumers
            .first()
            .map(String::as_str)
            .unwrap_or(&c.contract_id);
        advisories.push_parts(&["odcs", &c.contract_id, &c.kind, &target], pkg, "error");
    }
    for f in &odcs.findings {
        if advisories.is_full() {
            break;
        }
        let pkg = f
            .services
            .first()
            .map(String::as_str)
            .unwrap_or(&f.contract_id);
        advisories.push_parts(
            &["odcs-finding", &f.contract_id, &f.kind, &f.subject],
            pkg,
            "warning",
        );
    }
    let status = if odcs.comparison_status == "invalid_baseline" || !odcs.diagnostics.is_empty() {
        "partial"
    } else {
        "ready"
    };
    let kpis = vec![
        kpi("breaking_changes", count(breaking)),
        kpi("findings", count(odcs.findings.len())),
        kpi("contracts", count(odcs.contracts.len())),
    ];
    (status.into(), kpis, advisories.into_vec())
}

fn hotspot_profiles(root: &Path, config: &Config, graph: &Graph) -> Snapshot {
    if graph.nodes.is_empty() {
        return absent();
    }
    let calls = graph
        .semantic
        .as_ref()
        .is_some_and(|s| matches!(s.status.as_str(), "ready" | "partial"))
        .then(|| svelo_semantic::analyze_calls(root, config));
    let Ok(report) =
        crate::hotspot_profiles::analyze_hotspot_profiles(root, config, calls.as_ref())
    else {
        return absent();
    };
    let (mut bf1, mut bf_risk, mut chronic, mut unstable) = (0usize, 0usize, 0usize, 0usize);
    let mut advisories = AdvisoryCollector::new();
    for profile in &report.profiles {
        if profile.dimensions.bus_factor_50 == Some(1) {
            bf1 += 1;
        }
        let sev = hotspot_severity(profile.severity);
        for &arch in &profile.archetypes {
            let slug = match arch {
                HotspotArchetype::BusFactorRisk => {
                    bf_risk += 1;
                    "bus_factor_risk"
                }
                HotspotArchetype::ChronicHotspot => {
                    chronic += 1;
                    "chronic_hotspot"
                }
                HotspotArchetype::UnstableModule => {
                    unstable += 1;
                    "unstable_module"
                }
            };
            advisories.push_parts(&["hotspot", slug, &profile.node], &profile.node, sev);
        }
    }
    let status = if report.unmeasured_dimensions.is_empty() {
        "ready"
    } else {
        "partial"
    };
    let kpis = vec![
        kpi("bus_factor_1_hotspots", count(bf1)),
        kpi("bus_factor_risk", count(bf_risk)),
        kpi("chronic_hotspot", count(chronic)),
        kpi("unstable_module", count(unstable)),
        kpi("hotspots", count(report.profiles.len())),
    ];
    (status.into(), kpis, advisories.into_vec())
}

fn hotspot_severity(severity: HotspotSeverity) -> &'static str {
    match severity {
        HotspotSeverity::Critical | HotspotSeverity::High => "error",
        HotspotSeverity::Medium => "warning",
        HotspotSeverity::Low => "info",
    }
}

fn quality_sarif(root: &Path, config: &Config, graph: &Graph) -> Snapshot {
    let report = crate::quality_findings::read_quality_findings(root, config, graph);
    if !matches!(report.status.as_str(), "ready" | "partial" | "stale") {
        return (report.status, Vec::new(), Vec::new());
    }
    let (mut active, mut suppressed) = (0usize, 0usize);
    let mut advisories = AdvisoryCollector::new();
    for f in &report.findings {
        if f.suppressed {
            suppressed += 1;
            continue;
        }
        if f.baseline_state.as_deref() == Some("absent") {
            continue;
        }
        active += 1;
        if !advisories.is_full() {
            let pkg = f.node.as_deref().or(f.path.as_deref()).unwrap_or("");
            advisories.push_parts(
                &["sarif", &f.tool, &f.rule_id, &f.id],
                pkg,
                sarif_severity(&f.level),
            );
        }
    }
    let kpis = vec![
        kpi("active_findings", count(active)),
        kpi("suppressed_findings", count(suppressed)),
        kpi("total_findings", count(report.findings.len())),
    ];
    (report.status, kpis, advisories.into_vec())
}

fn sarif_severity(level: &str) -> &'static str {
    match level {
        "error" => "error",
        "warning" => "warning",
        _ => "info",
    }
}
