//! Lazy evidence source adapters wired into `quality_goal_assessment`.
//!
//! Each adapter reads only existing Svelo snapshots or static/semantic
//! analyses already available for the repository, never runs external
//! scanners or compilers, never follows symlinks, and bounds advisory output.
//! Imports target sibling submodules directly (never `crate::*` re-exports
//! from `lib.rs`) to avoid closing a file cycle under `deny_cycles = "file"`.

use std::collections::HashSet;
use std::path::Path;

use svelo_core::{
    Config, EvidenceSource, Graph, HotspotArchetype, HotspotSeverity, NodeKind, ServiceTopology,
};
use svelo_flow_common::project_files;

const MAX_INLINE_TEST_FILE_BYTES: u64 = 1024 * 1024;
const MAX_INLINE_TEST_TOTAL_BYTES: usize = 32 * 1024 * 1024;

#[path = "quality_goals_static.rs"]
mod quality_goals_static;

use quality_goals_static::{
    AdvisoryCollector, MAX_ADVISORY_FIELD_BYTES, absent, cap_str, count, join_capped, kpi,
    observability_signals, portability_signals, resilience_signals, testability_signals,
};
pub(crate) use quality_goals_static::{Snapshot, SourceCtx, TopologyCache};

/// Reads one of the extended Svelo evidence sources on demand, returning
/// `None` for sources not handled by this module.
#[cfg(test)]
pub(crate) fn read_source(
    source: EvidenceSource,
    root: &Path,
    config: &Config,
    graph: &Graph,
) -> Option<Snapshot> {
    let ctx = SourceCtx {
        root,
        config,
        graph,
        findings: &[],
    };
    let mut topology = TopologyCache::new(source == EvidenceSource::TrustBoundaries);
    read_source_with(source, &ctx, &mut topology)
}

/// Reads one extended evidence source using shared assessment context and a
/// lazily populated single-extraction `ServiceTopology` cache.
pub(crate) fn read_source_with(
    source: EvidenceSource,
    ctx: &SourceCtx<'_>,
    topology: &mut TopologyCache,
) -> Option<Snapshot> {
    match source {
        EvidenceSource::TrustBoundaries => Some(trust_boundaries(ctx, topology)),
        EvidenceSource::RuntimeProfile => Some(runtime_profile(ctx.root)),
        EvidenceSource::StaticPerformance => {
            Some(static_performance(ctx.root, ctx.config, ctx.graph))
        }
        EvidenceSource::ApiContracts => Some(api_contracts(ctx, topology)),
        EvidenceSource::DataContracts => Some(data_contracts(ctx, topology)),
        EvidenceSource::HotspotProfiles => Some(hotspot_profiles(ctx.root, ctx.config, ctx.graph)),
        EvidenceSource::QualitySarif => Some(quality_sarif(ctx.root, ctx.config, ctx.graph)),
        EvidenceSource::ResilienceSignals => Some(with_topology(ctx, topology, resilience_signals)),
        EvidenceSource::ObservabilitySignals => {
            Some(with_topology(ctx, topology, observability_signals))
        }
        EvidenceSource::PortabilitySignals => {
            Some(with_topology(ctx, topology, portability_signals))
        }
        EvidenceSource::TestabilitySignals => {
            let inline_tested = collect_rust_inline_tests(ctx);
            Some(testability_signals(ctx.graph, ctx.findings, &inline_tested))
        }
        _ => None,
    }
}

fn with_topology(
    ctx: &SourceCtx<'_>,
    topology: &mut TopologyCache,
    run: fn(&SourceCtx<'_>, &ServiceTopology) -> Snapshot,
) -> Snapshot {
    let fallback = ServiceTopology::default();
    let topo = topology.get(ctx.root, ctx.config).unwrap_or(&fallback);
    run(ctx, topo)
}

fn trust_boundaries(ctx: &SourceCtx<'_>, topology: &mut TopologyCache) -> Snapshot {
    let Some(topology) = topology.get(ctx.root, ctx.config) else {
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

fn api_contracts(ctx: &SourceCtx<'_>, topology: &mut TopologyCache) -> Snapshot {
    let fallback = ServiceTopology::default();
    let topology = topology.get(ctx.root, ctx.config).unwrap_or(&fallback);
    let report = crate::api_contracts::read_api_contracts(ctx.root, topology);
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

fn data_contracts(ctx: &SourceCtx<'_>, topology: &mut TopologyCache) -> Snapshot {
    let fallback = ServiceTopology::default();
    let topology = topology.get(ctx.root, ctx.config).unwrap_or(&fallback);
    let odcs = svelo_services::compare_odcs_baseline(ctx.root, topology);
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
    let Ok((report, repo_contributors)) =
        crate::hotspot_profiles::analyze_hotspot_profiles_with_contributors(
            root,
            config,
            calls.as_ref(),
        )
    else {
        return absent();
    };
    let single_author_repo = repo_contributors.is_some_and(|n| n <= 1);
    let (mut bf1, mut bf_risk, mut chronic, mut unstable) = (0usize, 0usize, 0usize, 0usize);
    let mut advisories = AdvisoryCollector::new();
    for profile in &report.profiles {
        if !single_author_repo && profile.dimensions.bus_factor_50 == Some(1) {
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

fn collect_rust_inline_tests(ctx: &SourceCtx<'_>) -> HashSet<String> {
    let mut tested = HashSet::new();
    let mut budget = MAX_INLINE_TEST_TOTAL_BYTES;
    for node in &ctx.graph.nodes {
        if node.kind != NodeKind::File || !node.name.ends_with(".rs") || budget == 0 {
            continue;
        }
        let bytes = ctx
            .config
            .project
            .source_roots
            .iter()
            .filter(|r| !r.is_empty() && *r != ".")
            .map(|r| Path::new(r).join(&node.name))
            .chain(std::iter::once(Path::new(&node.name).to_path_buf()))
            .find_map(|rel| {
                project_files::read_repo_file(ctx.root, &rel, MAX_INLINE_TEST_FILE_BYTES).ok()
            });
        let Some(bytes) = bytes else { continue };
        budget = budget.saturating_sub(bytes.len());
        if has_rust_inline_cfg_test(&String::from_utf8_lossy(&bytes)) {
            tested.insert(node.name.clone());
        }
    }
    tested
}

fn has_rust_inline_cfg_test(text: &str) -> bool {
    let mut block_depth = 0usize;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if block_depth == 0
            && let Some(rest) = trimmed.strip_prefix("#[cfg(")
        {
            let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
            if compact.starts_with("test)")
                || compact.starts_with("all(test,")
                || compact.starts_with("any(test,")
            {
                return true;
            }
        }
        update_block_comment_depth(trimmed, &mut block_depth);
    }
    false
}

fn update_block_comment_depth(line: &str, depth: &mut usize) {
    let b = line.as_bytes();
    let mut i = 0usize;
    while i + 1 < b.len() {
        if *depth == 0 && b[i] == b'/' && b[i + 1] == b'/' {
            return;
        }
        if b[i] == b'/' && b[i + 1] == b'*' {
            *depth += 1;
            i += 2;
        } else if *depth > 0 && b[i] == b'*' && b[i + 1] == b'/' {
            *depth -= 1;
            i += 2;
        } else {
            i += 1;
        }
    }
}
