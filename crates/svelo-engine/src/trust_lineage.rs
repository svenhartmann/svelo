//! Endpoint authentication correlation (`UiFlow`) and cycle-safe static PII
//! data-lineage derivation (ADR 0033).
//!
//! Purely static: reuses `ui_flow::analyze_with` and `UiFlow::effective_access`
//! without duplicating auth parsing, and never conflates `Declared` with
//! `HeuristicCandidate` classifications.

use std::collections::{BTreeMap, BTreeSet};

use svelo_core::display::one_line;
use svelo_core::{
    ANY_METHOD, AccessMode, AccessState, ClassificationEvidenceLevel, Condition, DataLineagePath,
    DataSensitivity, DiagnosticSeverity, EndpointAccess, EndpointAuthState, EndpointAuthSummary,
    LineageHop, LineageHopKind, NO_STATIC_AUTH_CAVEAT, SearchIndexUsage, ServiceDependencyKind,
    ServiceDiagnostic, ServiceEvidence, ServiceTopology, TrustZone, UiFlow, path_patterns_match,
};
use svelo_flow_common::support::owners;

const MAX_SERVICE_HOPS: usize = 4;
const MAX_LINEAGE_PATHS: usize = 512;
const STATIC_LINEAGE_CAVEAT: &str = "Static service/table reachability along configured edges; runtime data flow and field-level taint are not proven.";

/// Correlates `UiFlow` endpoint authentication and derives static PII lineage
/// paths onto `topology.trust_boundaries`.
pub fn augment_trust_lineage(topology: &mut ServiceTopology, flow: &UiFlow) {
    if topology.trust_boundaries.is_empty()
        && topology.services.is_empty()
        && topology.routes.is_empty()
    {
        return;
    }
    correlate_endpoints(topology, flow);
    derive_lineage(topology);
    topology.trust_boundaries.diagnostics.sort();
    topology.trust_boundaries.diagnostics.dedup();
    topology.trust_boundaries.recompute_summary();
}

/// Correlates `UiFlow` endpoints and `ServiceTopology.routes` to services.
fn correlate_endpoints(topology: &mut ServiceTopology, flow: &UiFlow) {
    let gap_files: BTreeSet<&str> = flow
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Gap)
        .map(|d| d.file.as_str())
        .collect();
    let mut summaries = Vec::new();
    let mut diags = Vec::new();
    for ep in &flow.endpoints {
        let matched = owners(topology, &ep.file);
        if matched.len() != 1 {
            diags.push(ServiceDiagnostic {
                file: ep.file.clone(),
                service: None,
                message: one_line(&format!(
                    "Endpoint {} {} at {}:{} could not be uniquely attributed to a service.",
                    ep.method, ep.path, ep.file, ep.line
                ))
                .into_owned(),
            });
            continue;
        }
        summaries.push(endpoint_summary(&matched[0], ep, flow, &gap_files));
    }
    append_uncovered_routes(topology, &mut summaries, &mut diags);
    summaries.sort_by(|a, b| {
        (&a.service, &a.path, &a.method, a.state).cmp(&(&b.service, &b.path, &b.method, b.state))
    });
    summaries.dedup();
    topology.trust_boundaries.endpoints = summaries;
    topology.trust_boundaries.diagnostics.extend(diags);
}

fn append_uncovered_routes(
    topology: &ServiceTopology,
    summaries: &mut Vec<EndpointAuthSummary>,
    diags: &mut Vec<ServiceDiagnostic>,
) {
    let known_services: BTreeSet<&str> = topology.services.iter().map(|s| s.id.as_str()).collect();
    for route in &topology.routes {
        if !known_services.contains(route.service.as_str()) {
            diags.push(ServiceDiagnostic {
                file: route.file.clone(),
                service: Some(route.service.clone()),
                message: one_line(&format!(
                    "Route {} {} references unknown service `{}`; auth state is unknown.",
                    route.method, route.path, route.service
                ))
                .into_owned(),
            });
            continue;
        }
        let covered = summaries.iter().any(|s| {
            s.service == route.service
                && methods_match(&s.method, &route.method)
                && path_patterns_match(&s.path, &route.path)
        });
        if !covered {
            summaries.push(EndpointAuthSummary {
                service: route.service.clone(),
                method: route.method.clone(),
                path: route.path.clone(),
                state: EndpointAuthState::NoStaticAuthEvidenceFound,
                condition: None,
                caveat: Some(NO_STATIC_AUTH_CAVEAT.into()),
                evidence: vec![ServiceEvidence {
                    file: route.file.clone(),
                    pointer: format!("{} {}", route.method, route.path),
                    line: Some(route.line),
                    description: one_line(
                        "HTTP route from service topology with no matched UiFlow auth declaration.",
                    )
                    .into_owned(),
                }],
            });
        }
    }
}

fn endpoint_summary(
    service: &str,
    ep: &EndpointAccess,
    flow: &UiFlow,
    gap_files: &BTreeSet<&str>,
) -> EndpointAuthSummary {
    let has_gap = gap_files.contains(ep.file.as_str());
    let (state, condition, caveat) = match flow.effective_access(ep) {
        AccessState::Protected(Condition::Unknown(text)) => (
            EndpointAuthState::Incomplete,
            Some(one_line(&text).into_owned()),
            Some(
                "Endpoint guard could not be fully evaluated statically; auth coverage is incomplete."
                    .into(),
            ),
        ),
        AccessState::Protected(cond) => (
            EndpointAuthState::DeclaredAuth,
            Some(one_line(&cond.text()).into_owned()),
            None,
        ),
        AccessState::Open => (EndpointAuthState::ExplicitlyOpen, None, None),
        AccessState::Undeclared if has_gap => (
            EndpointAuthState::Incomplete,
            None,
            Some(
                "UiFlow reported an extraction gap on this endpoint's source file; auth state is incomplete."
                    .into(),
            ),
        ),
        AccessState::Undeclared => (
            EndpointAuthState::NoStaticAuthEvidenceFound,
            None,
            Some(NO_STATIC_AUTH_CAVEAT.into()),
        ),
    };
    EndpointAuthSummary {
        service: service.to_string(),
        method: ep.method.clone(),
        path: ep.path.clone(),
        state,
        condition,
        caveat,
        evidence: vec![ServiceEvidence {
            file: ep.file.clone(),
            pointer: format!("{} {}", ep.method, ep.path),
            line: Some(ep.line),
            description: one_line(&format!(
                "UiFlow endpoint auth state `{}` ({}).",
                state.as_str(),
                ep.source
            ))
            .into_owned(),
        }],
    }
}

fn methods_match(a: &str, b: &str) -> bool {
    a == ANY_METHOD || b == ANY_METHOD || a.eq_ignore_ascii_case(b)
}

#[derive(Clone)]
struct PropEdge {
    to: String,
    detail: String,
    evidence: Vec<ServiceEvidence>,
}

struct TableGroup {
    table: String,
    level: ClassificationEvidenceLevel,
    sensitivity: DataSensitivity,
    fields: BTreeSet<String>,
    seed_services: BTreeSet<String>,
    evidence: Vec<ServiceEvidence>,
}

/// Derives bounded, cycle-safe static PII lineage paths for sensitive tables.
fn derive_lineage(topology: &mut ServiceTopology) {
    let groups = sensitive_table_groups(topology);
    if groups.is_empty() {
        return;
    }
    let walker = LineageWalker::build(topology);
    let mut paths = Vec::new();
    for group in &groups {
        walker.trace_group(group, &mut paths);
        if paths.len() >= MAX_LINEAGE_PATHS {
            break;
        }
    }
    paths.sort_by(|a, b| (&a.evidence_level, &a.id).cmp(&(&b.evidence_level, &b.id)));
    paths.dedup_by(|a, b| a.id == b.id);
    topology.trust_boundaries.lineage = paths;
}

fn sensitive_table_groups(topology: &ServiceTopology) -> Vec<TableGroup> {
    let mut map: BTreeMap<(String, ClassificationEvidenceLevel), TableGroup> = BTreeMap::new();
    for c in &topology.trust_boundaries.classifications {
        if c.target_kind != "table" || !c.classification.is_sensitive() {
            continue;
        }
        let table = c.target.to_ascii_lowercase();
        let entry = map
            .entry((table.clone(), c.evidence_level))
            .or_insert_with(|| TableGroup {
                table,
                level: c.evidence_level,
                sensitivity: c.classification,
                fields: BTreeSet::new(),
                seed_services: BTreeSet::new(),
                evidence: Vec::new(),
            });
        if c.classification < entry.sensitivity {
            entry.sensitivity = c.classification;
        }
        if let Some(f) = &c.field {
            entry.fields.insert(f.clone());
        }
        if let Some(s) = &c.service {
            entry.seed_services.insert(s.clone());
        }
        entry.evidence.extend(c.evidence.iter().cloned());
    }
    map.into_values().collect()
}

struct DfsState<'b> {
    hops: Vec<LineageHop>,
    visited: BTreeSet<String>,
    out: &'b mut Vec<DataLineagePath>,
}

struct LineageWalker<'a> {
    topology: &'a ServiceTopology,
    zones: BTreeMap<&'a str, TrustZone>,
    auth_by_service: BTreeMap<&'a str, EndpointAuthState>,
    es_writes: BTreeMap<&'a str, Vec<&'a SearchIndexUsage>>,
    adj: BTreeMap<String, Vec<PropEdge>>,
}

impl<'a> LineageWalker<'a> {
    fn build(topology: &'a ServiceTopology) -> Self {
        let zones = topology
            .trust_boundaries
            .zones
            .iter()
            .map(|z| (z.service.as_str(), z.zone))
            .collect();
        let mut auth_by_service: BTreeMap<&'a str, EndpointAuthState> = BTreeMap::new();
        for ep in &topology.trust_boundaries.endpoints {
            let entry = auth_by_service
                .entry(ep.service.as_str())
                .or_insert(ep.state);
            if auth_risk_rank(ep.state) > auth_risk_rank(*entry) {
                *entry = ep.state;
            }
        }
        let mut es_writes: BTreeMap<&'a str, Vec<&'a SearchIndexUsage>> = BTreeMap::new();
        for usage in &topology.elasticsearch.usages {
            if usage.access == "write" {
                es_writes
                    .entry(usage.service.as_str())
                    .or_default()
                    .push(usage);
            }
        }
        let adj = build_propagation_graph(topology);
        Self {
            topology,
            zones,
            auth_by_service,
            es_writes,
            adj,
        }
    }

    fn trace_group(&self, group: &TableGroup, out: &mut Vec<DataLineagePath>) {
        let seeds = self.table_seeds(group);
        for (svc, hop_kind, ev) in seeds {
            let mut state = DfsState {
                hops: vec![
                    LineageHop {
                        kind: LineageHopKind::DatastoreTable,
                        node: group.table.clone(),
                        detail: Some(group.sensitivity.as_str().into()),
                        evidence: group.evidence.iter().take(2).cloned().collect(),
                    },
                    LineageHop {
                        kind: hop_kind,
                        node: svc.clone(),
                        detail: None,
                        evidence: ev,
                    },
                ],
                visited: BTreeSet::from([svc.clone()]),
                out,
            };
            self.dfs(group, &svc, 0, &mut state);
        }
    }

    fn table_seeds(
        &self,
        group: &TableGroup,
    ) -> Vec<(String, LineageHopKind, Vec<ServiceEvidence>)> {
        let mut seeds: BTreeMap<String, (LineageHopKind, Vec<ServiceEvidence>)> = BTreeMap::new();
        for access in &self.topology.datastores.accesses {
            if !access.table.eq_ignore_ascii_case(&group.table) {
                continue;
            }
            let kind = match access.mode {
                AccessMode::Read => LineageHopKind::ServiceRead,
                AccessMode::Write => LineageHopKind::ServiceWrite,
            };
            seeds
                .entry(access.service.clone())
                .or_insert_with(|| (kind, access.evidence.iter().take(2).cloned().collect()));
        }
        for table in &self.topology.datastores.tables {
            if table.name.eq_ignore_ascii_case(&group.table) {
                seeds.entry(table.service.clone()).or_insert_with(|| {
                    (
                        LineageHopKind::ServiceRead,
                        table.evidence.iter().take(2).cloned().collect(),
                    )
                });
            }
        }
        for svc in &group.seed_services {
            seeds
                .entry(svc.clone())
                .or_insert_with(|| (LineageHopKind::ServiceRead, Vec::new()));
        }
        seeds.into_iter().map(|(s, (k, e))| (s, k, e)).collect()
    }

    fn dfs(&self, group: &TableGroup, current: &str, depth: usize, state: &mut DfsState<'_>) {
        if state.out.len() >= MAX_LINEAGE_PATHS {
            return;
        }
        self.emit_search_branches(group, current, &state.hops, state.out);
        let next_edges: Vec<&PropEdge> = self
            .adj
            .get(current)
            .into_iter()
            .flatten()
            .filter(|e| !state.visited.contains(&e.to))
            .collect();
        let zone = self
            .zones
            .get(current)
            .copied()
            .unwrap_or(TrustZone::Unknown);
        let auth = self.auth_by_service.get(current).copied();
        let is_boundary = matches!(zone, TrustZone::PublicInternet | TrustZone::EdgeDmz);
        if is_boundary || auth.is_some() || next_edges.is_empty() || depth >= MAX_SERVICE_HOPS {
            state
                .out
                .push(self.build_boundary_path(group, current, zone, auth, &state.hops));
        }
        if depth >= MAX_SERVICE_HOPS {
            return;
        }
        for edge in next_edges {
            if state.out.len() >= MAX_LINEAGE_PATHS {
                break;
            }
            state.visited.insert(edge.to.clone());
            state.hops.push(LineageHop {
                kind: LineageHopKind::ServiceDependency,
                node: edge.to.clone(),
                detail: Some(edge.detail.clone()),
                evidence: edge.evidence.clone(),
            });
            self.dfs(group, &edge.to, depth + 1, state);
            state.hops.pop();
            state.visited.remove(&edge.to);
        }
    }

    fn emit_search_branches(
        &self,
        group: &TableGroup,
        service: &str,
        hops: &[LineageHop],
        out: &mut Vec<DataLineagePath>,
    ) {
        let Some(usages) = self.es_writes.get(service) else {
            return;
        };
        let zone = self
            .zones
            .get(service)
            .copied()
            .unwrap_or(TrustZone::Unknown);
        for usage in usages {
            if out.len() >= MAX_LINEAGE_PATHS {
                break;
            }
            let mut branch = hops.to_vec();
            branch.push(LineageHop {
                kind: LineageHopKind::SearchIndexWrite,
                node: usage.index.clone(),
                detail: Some("elasticsearch write".into()),
                evidence: usage.evidence.iter().take(2).cloned().collect(),
            });
            out.push(DataLineagePath {
                id: lineage_id(group, &branch),
                source_table: group.table.clone(),
                fields: group.fields.iter().cloned().collect(),
                classification: group.sensitivity,
                evidence_level: group.level,
                hops: branch,
                boundary_zone: zone,
                boundary_auth: None,
                caveat: Some(STATIC_LINEAGE_CAVEAT.into()),
            });
        }
    }

    fn build_boundary_path(
        &self,
        group: &TableGroup,
        service: &str,
        zone: TrustZone,
        auth: Option<EndpointAuthState>,
        hops: &[LineageHop],
    ) -> DataLineagePath {
        let mut full = hops.to_vec();
        if matches!(zone, TrustZone::PublicInternet | TrustZone::EdgeDmz) || auth.is_some() {
            let auth_text = auth.map_or("no_endpoint_observed", EndpointAuthState::as_str);
            full.push(LineageHop {
                kind: LineageHopKind::PublicBoundary,
                node: format!("{service}@{}", zone.as_str()),
                detail: Some(format!("zone={}, auth={auth_text}", zone.as_str())),
                evidence: Vec::new(),
            });
        }
        let caveat = if auth == Some(EndpointAuthState::NoStaticAuthEvidenceFound) {
            format!("{STATIC_LINEAGE_CAVEAT} {NO_STATIC_AUTH_CAVEAT}")
        } else {
            STATIC_LINEAGE_CAVEAT.to_string()
        };
        DataLineagePath {
            id: lineage_id(group, &full),
            source_table: group.table.clone(),
            fields: group.fields.iter().cloned().collect(),
            classification: group.sensitivity,
            evidence_level: group.level,
            hops: full,
            boundary_zone: zone,
            boundary_auth: auth,
            caveat: Some(caveat),
        }
    }
}

fn build_propagation_graph(topology: &ServiceTopology) -> BTreeMap<String, Vec<PropEdge>> {
    let mut adj: BTreeMap<String, Vec<PropEdge>> = BTreeMap::new();
    for dep in &topology.dependencies {
        if dep.kind == ServiceDependencyKind::Startup || dep.from == dep.to {
            continue;
        }
        let ev: Vec<ServiceEvidence> = dep.evidence.iter().take(2).cloned().collect();
        if dep.kind == ServiceDependencyKind::Event {
            adj.entry(dep.from.clone()).or_default().push(PropEdge {
                to: dep.to.clone(),
                detail: "event".into(),
                evidence: ev,
            });
        } else {
            // Caller reaches callee's data (`to -> from`) and may forward data (`from -> to`).
            adj.entry(dep.to.clone()).or_default().push(PropEdge {
                to: dep.from.clone(),
                detail: format!("called_by ({:?})", dep.kind),
                evidence: ev.clone(),
            });
            adj.entry(dep.from.clone()).or_default().push(PropEdge {
                to: dep.to.clone(),
                detail: format!("calls ({:?})", dep.kind),
                evidence: ev,
            });
        }
    }
    for route in &topology.routes {
        for step in &route.steps {
            if step.to == route.service {
                continue;
            }
            let ev = vec![ServiceEvidence {
                file: route.file.clone(),
                pointer: format!("{} {}", route.method, route.path),
                line: Some(step.line),
                description: one_line(&format!(
                    "Route {} {} calls `{}`.",
                    route.method, route.path, step.to
                ))
                .into_owned(),
            }];
            adj.entry(step.to.clone()).or_default().push(PropEdge {
                to: route.service.clone(),
                detail: format!("route {} {}", route.method, route.path),
                evidence: ev,
            });
        }
    }
    for edges in adj.values_mut() {
        edges.sort_by(|a, b| (&a.to, &a.detail).cmp(&(&b.to, &b.detail)));
        edges.dedup_by(|a, b| a.to == b.to);
    }
    adj
}

fn lineage_id(group: &TableGroup, hops: &[LineageHop]) -> String {
    let nodes: Vec<&str> = hops.iter().map(|h| h.node.as_str()).collect();
    format!(
        "lineage:{}:{}:{}",
        group.level.as_str(),
        group.table,
        nodes.join("->")
    )
}

fn auth_risk_rank(state: EndpointAuthState) -> u8 {
    match state {
        EndpointAuthState::ExplicitlyOpen => 4,
        EndpointAuthState::NoStaticAuthEvidenceFound => 3,
        EndpointAuthState::Incomplete => 2,
        EndpointAuthState::DeclaredAuth => 1,
    }
}
