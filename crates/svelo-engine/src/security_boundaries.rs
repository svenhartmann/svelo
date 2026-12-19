//! Deterministic static trust-boundary and PII-lineage findings (ADR 0033).
//!
//! Evaluates the 4 canonical `BOUNDARY_RULES` against an enriched
//! [`ServiceTopology`], feeds `SecurityReport` on every read/scan (never
//! written into `.svelo/security.json`), and provides opt-in
//! `FindingKind::Convention` gate findings when `[security.trust_boundaries] check = true`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use svelo_core::display::one_line;
use svelo_core::{
    BoundaryFinding, ClassificationEvidenceLevel, Config, DataClassification, DatastoreExposure,
    EndpointAuthState, Finding, FindingKind, LineageHopKind, NO_STATIC_AUTH_CAVEAT, Ref,
    SearchIndexingPolicy, ServiceTopology, Severity, SveloError, TrustBoundariesConfig,
    TrustBoundarySummary, TrustZone,
};
use svelo_flow_common::extract_ctx::ExtractContext;
use svelo_flow_common::repo_file::read_repo_file;

use crate::trust_classification::apply_config_classifications;
use crate::trust_lineage::augment_trust_lineage;
use crate::ui_flow;

const MAX_PIPELINE_BYTES: u64 = 256 * 1024;
const REDACTION_PROCESSORS: &[&str] = &["remove", "redact", "drop", "fingerprint"];
const STATIC_REACHABILITY_CAVEAT: &str = "Static service/table reachability observation; runtime request filtering or field-level masking is not proven.";

/// Evaluates the 4 canonical trust-boundary rules against `topology`.
pub fn evaluate_boundaries(
    topology: &ServiceTopology,
    cfg: &TrustBoundariesConfig,
) -> Vec<BoundaryFinding> {
    evaluate_boundaries_in(None, topology, cfg)
}

/// Evaluates the 4 canonical trust-boundary rules, optionally reading referenced
/// Elasticsearch ingest-pipeline files under `root` to detect redaction processors.
pub fn evaluate_boundaries_in(
    root: Option<&Path>,
    topology: &ServiceTopology,
    cfg: &TrustBoundariesConfig,
) -> Vec<BoundaryFinding> {
    if topology.trust_boundaries.is_empty() {
        return Vec::new();
    }
    let disabled: BTreeSet<&str> = cfg.disabled.iter().map(String::as_str).collect();
    let eval = BoundaryEvaluator {
        root,
        topology,
        disabled: &disabled,
    };
    let mut out = Vec::new();
    eval.check_public_datastores(&mut out);
    eval.check_public_endpoints(&mut out);
    eval.check_uncontracted_crossings(&mut out);
    eval.check_unpolicied_search(&mut out);
    out.sort_by(|a, b| {
        (
            severity_rank(&a.severity),
            a.evidence_level,
            &a.rule,
            &a.subject,
            &a.id,
        )
            .cmp(&(
                severity_rank(&b.severity),
                b.evidence_level,
                &b.rule,
                &b.subject,
                &b.id,
            ))
    });
    out.dedup_by(|a, b| a.id == b.id);
    out
}

/// Runs static service topology analysis enriched with `[security]` config
/// classifications, `UiFlow` endpoint auth correlation, PII lineage paths,
/// and deterministic trust-boundary findings (ADR 0033).
pub fn analyze_services_with_trust(
    root: &Path,
    config: &Config,
) -> Result<ServiceTopology, SveloError> {
    let mut topology = svelo_services::analyze_services(root)?;
    apply_config_classifications(root, &mut topology, &config.security.data_classification);
    let ctx = ExtractContext::new(root, config);
    let flow = ui_flow::analyze_with(&ctx)?;
    augment_trust_lineage(&mut topology, &flow);
    if !topology.trust_boundaries.is_empty() {
        topology.trust_boundaries.findings =
            evaluate_boundaries_in(Some(root), &topology, &config.security.trust_boundaries);
        topology.trust_boundaries.recompute_summary();
    }
    Ok(topology)
}

/// Evaluates static trust boundaries for a repository root (used by `read_security`/`scan_security`).
pub fn evaluate_repo(
    root: &Path,
    config: &Config,
) -> (Vec<BoundaryFinding>, Option<TrustBoundarySummary>) {
    let Ok(topology) = analyze_services_with_trust(root, config) else {
        return (Vec::new(), None);
    };
    let summary = (!topology.trust_boundaries.summary.is_empty())
        .then_some(topology.trust_boundaries.summary.clone());
    (topology.trust_boundaries.findings, summary)
}

/// Evaluates `[security.trust_boundaries]` as opt-in `svelo check` findings.
/// Callers must check `config.security.trust_boundaries.check` before invoking.
pub fn gate_findings(root: &Path, config: &Config) -> Vec<Finding> {
    if !config.security.trust_boundaries.check {
        return Vec::new();
    }
    let Ok(topology) = analyze_services_with_trust(root, config) else {
        return Vec::new();
    };
    to_gate_findings(
        &topology.trust_boundaries.findings,
        &config.security.trust_boundaries,
    )
}

/// Converts [`BoundaryFinding`] entries into `check_gate` [`Finding`]s (`FindingKind::Convention`).
pub fn to_gate_findings(findings: &[BoundaryFinding], cfg: &TrustBoundariesConfig) -> Vec<Finding> {
    findings
        .iter()
        .filter(|f| {
            cfg.include_heuristic_in_gate
                || f.evidence_level == ClassificationEvidenceLevel::Declared
        })
        .map(|f| {
            let severity = if cfg.errors.iter().any(|e| e == &f.rule) {
                Severity::Error
            } else {
                Severity::Warning
            };
            let evidence = f
                .evidence
                .iter()
                .take(5)
                .map(|ev| Ref {
                    file: ev.file.clone(),
                    line: ev.line.unwrap_or(0),
                    raw: one_line(&ev.description).into_owned(),
                })
                .collect();
            let msg = match &f.caveat {
                Some(cav) => one_line(&format!("[{}] {} ({cav})", f.rule, f.message)).into_owned(),
                None => one_line(&format!("[{}] {}", f.rule, f.message)).into_owned(),
            };
            Finding {
                kind: FindingKind::Convention,
                id: f.id.clone(),
                severity,
                nodes: f.services.clone(),
                edge_count: 0,
                cycles_sampled: 0,
                sampling: None,
                suggested_cuts: Vec::new(),
                message: Some(msg),
                evidence,
            }
        })
        .collect()
}

struct BoundaryEvaluator<'a> {
    root: Option<&'a Path>,
    topology: &'a ServiceTopology,
    disabled: &'a BTreeSet<&'a str>,
}

impl<'a> BoundaryEvaluator<'a> {
    /// Rule 1: `public_datastore_exposure`.
    fn check_public_datastores(&self, out: &mut Vec<BoundaryFinding>) {
        let rule = "public_datastore_exposure";
        if self.disabled.contains(rule) {
            return;
        }
        for z in &self.topology.trust_boundaries.zones {
            if z.zone != TrustZone::Datastore
                || z.datastore_exposure != Some(DatastoreExposure::Public)
            {
                continue;
            }
            let declared_sensitive = self.datastore_has_declared_sensitive(&z.service);
            let severity = if declared_sensitive {
                "critical"
            } else {
                "high"
            };
            let subject = one_line(&z.service).into_owned();
            let message = if declared_sensitive {
                format!(
                    "Datastore `{subject}` carrying declared classified data is publicly exposed in static deployment config."
                )
            } else {
                format!(
                    "Datastore `{subject}` is publicly exposed in static deployment configuration."
                )
            };
            out.push(BoundaryFinding {
                id: format!("trust-boundary:{rule}:{subject}"),
                rule: rule.into(),
                severity: severity.into(),
                evidence_level: ClassificationEvidenceLevel::Declared,
                subject: subject.clone(),
                message: one_line(&message).into_owned(),
                caveat: Some(
                    "Static deployment exposure observation; external firewall or private VPC routing is not verified."
                        .into(),
                ),
                services: vec![subject],
                lineage: Vec::new(),
                evidence: z.evidence.clone(),
            });
        }
    }

    fn datastore_has_declared_sensitive(&self, datastore_id: &str) -> bool {
        let mut tables: BTreeSet<String> = BTreeSet::new();
        let mut users: BTreeSet<&str> = BTreeSet::new();
        for usage in &self.topology.datastores.usages {
            if usage.datastore == datastore_id {
                users.insert(usage.service.as_str());
                for t in &usage.tables {
                    tables.insert(t.to_ascii_lowercase());
                }
            }
        }
        for t in &self.topology.datastores.tables {
            if users.contains(t.service.as_str()) {
                tables.insert(t.name.to_ascii_lowercase());
            }
        }
        self.topology
            .trust_boundaries
            .classifications
            .iter()
            .any(|c| {
                c.evidence_level == ClassificationEvidenceLevel::Declared
                    && c.classification.is_sensitive()
                    && (tables.contains(&c.target.to_ascii_lowercase())
                        || c.service.as_deref().is_some_and(|s| users.contains(s)))
            })
    }

    /// Rule 2: `public_endpoint_reaches_classified_store_without_auth_evidence`.
    fn check_public_endpoints(&self, out: &mut Vec<BoundaryFinding>) {
        let rule = "public_endpoint_reaches_classified_store_without_auth_evidence";
        if self.disabled.contains(rule) {
            return;
        }
        for path in &self.topology.trust_boundaries.lineage {
            if !path.classification.is_sensitive()
                || !matches!(
                    path.boundary_zone,
                    TrustZone::PublicInternet | TrustZone::EdgeDmz
                )
            {
                continue;
            }
            if !matches!(
                path.boundary_auth,
                Some(
                    EndpointAuthState::ExplicitlyOpen
                        | EndpointAuthState::NoStaticAuthEvidenceFound
                )
            ) {
                continue;
            }
            let services = path_services(&path.hops);
            let terminal = services
                .last()
                .cloned()
                .unwrap_or_else(|| path.source_table.clone());
            let subject = one_line(&format!("{}->{terminal}", path.source_table)).into_owned();
            let severity = if path.evidence_level == ClassificationEvidenceLevel::Declared {
                "high"
            } else {
                "medium"
            };
            let auth_desc = match path.boundary_auth {
                Some(EndpointAuthState::ExplicitlyOpen) => "explicitly open endpoint",
                _ => "endpoint without static auth evidence",
            };
            let caveat = if path.boundary_auth == Some(EndpointAuthState::NoStaticAuthEvidenceFound)
            {
                format!("{NO_STATIC_AUTH_CAVEAT} {STATIC_REACHABILITY_CAVEAT}")
            } else {
                STATIC_REACHABILITY_CAVEAT.to_string()
            };
            out.push(BoundaryFinding {
                id: format!("trust-boundary:{rule}:{}:{}", path.evidence_level.as_str(), subject),
                rule: rule.into(),
                severity: severity.into(),
                evidence_level: path.evidence_level,
                subject,
                message: one_line(&format!(
                    "Service `{terminal}` in `{}` exposes an {auth_desc} statically reaching `{}` table `{}`.",
                    path.boundary_zone.as_str(),
                    path.classification.as_str(),
                    path.source_table
                ))
                .into_owned(),
                caveat: Some(one_line(&caveat).into_owned()),
                services,
                lineage: format_lineage_hops(&path.hops),
                evidence: collect_hop_evidence(&path.hops),
            });
        }
    }

    /// Rule 3: `classified_data_crosses_service_boundary_uncontracted`.
    fn check_uncontracted_crossings(&self, out: &mut Vec<BoundaryFinding>) {
        let rule = "classified_data_crosses_service_boundary_uncontracted";
        if self.disabled.contains(rule) {
            return;
        }
        let mut groups: BTreeMap<(String, ClassificationEvidenceLevel), Vec<&DataClassification>> =
            BTreeMap::new();
        for c in &self.topology.trust_boundaries.classifications {
            if c.target_kind == "table" && c.classification.is_sensitive() {
                groups
                    .entry((c.target.to_ascii_lowercase(), c.evidence_level))
                    .or_default()
                    .push(c);
            }
        }
        for ((table, level), entries) in groups {
            if self.table_has_active_contract(&table, &entries) {
                continue;
            }
            let cross = self.crossing_services(&table, level);
            if cross.services.len() < 2 {
                continue;
            }
            let severity = if level == ClassificationEvidenceLevel::Declared {
                "medium"
            } else {
                "low"
            };
            let subject = one_line(&table).into_owned();
            let mut evidence: Vec<_> = entries
                .iter()
                .flat_map(|e| e.evidence.iter().cloned())
                .take(3)
                .collect();
            evidence.extend(cross.evidence);
            out.push(BoundaryFinding {
                id: format!("trust-boundary:{rule}:{}:{subject}", level.as_str()),
                rule: rule.into(),
                severity: severity.into(),
                evidence_level: level,
                subject: subject.clone(),
                message: one_line(&format!(
                    "Classified table `{subject}` crosses service boundaries ({}) without a covering active ODCS contract or contract_ref.",
                    cross.services.join(", ")
                ))
                .into_owned(),
                caveat: Some(STATIC_REACHABILITY_CAVEAT.into()),
                services: cross.services,
                lineage: cross.lineage,
                evidence,
            });
        }
    }

    fn table_has_active_contract(&self, table: &str, entries: &[&DataClassification]) -> bool {
        let has_config_contract = self
            .topology
            .trust_boundaries
            .classifications
            .iter()
            .any(|c| {
                c.target_kind == "table"
                    && c.target.eq_ignore_ascii_case(table)
                    && c.evidence_level == ClassificationEvidenceLevel::Declared
                    && c.contract_ref
                        .as_deref()
                        .is_some_and(|r| !r.trim().is_empty())
            });
        if has_config_contract
            || entries.iter().any(|e| {
                e.contract_ref
                    .as_deref()
                    .is_some_and(|r| !r.trim().is_empty())
            })
        {
            // Verify any ODCS contract referenced is actually active (not deprecated/retired/draft).
            let any_inactive_only = self.odcs_contracts_for(table).is_some_and(|active| !active);
            if !any_inactive_only {
                return true;
            }
        }
        self.odcs_contracts_for(table) == Some(true)
    }

    /// Returns `Some(true)` if at least one active ODCS contract covers `table`,
    /// `Some(false)` if only inactive/deprecated contracts exist, or `None` if no ODCS contract covers `table`.
    fn odcs_contracts_for(&self, table: &str) -> Option<bool> {
        let mut saw_any = false;
        for contract in &self.topology.data_contracts.contracts {
            let covers = contract.objects.iter().any(|o| {
                o.name.eq_ignore_ascii_case(table)
                    || o.physical_name
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(table))
            });
            if !covers {
                continue;
            }
            saw_any = true;
            let status = contract.status.trim().to_ascii_lowercase();
            if status.is_empty() || status == "active" {
                return Some(true);
            }
        }
        saw_any.then_some(false)
    }

    fn crossing_services(&self, table: &str, level: ClassificationEvidenceLevel) -> CrossingInfo {
        let mut services = BTreeSet::new();
        for access in &self.topology.datastores.accesses {
            if access.table.eq_ignore_ascii_case(table) {
                services.insert(access.service.clone());
            }
        }
        for t in &self.topology.datastores.tables {
            if t.name.eq_ignore_ascii_case(table) {
                services.insert(t.service.clone());
            }
        }
        for shared in &self.topology.datastores.shared {
            if shared.tables.iter().any(|t| t.eq_ignore_ascii_case(table)) {
                services.extend(shared.services.iter().cloned());
            }
        }
        let mut lineage = Vec::new();
        let mut evidence = Vec::new();
        for path in &self.topology.trust_boundaries.lineage {
            if path.source_table.eq_ignore_ascii_case(table)
                && path.evidence_level == level
                && path
                    .hops
                    .iter()
                    .any(|h| h.kind == LineageHopKind::ServiceDependency)
            {
                for svc in path_services(&path.hops) {
                    services.insert(svc);
                }
                if lineage.is_empty() {
                    lineage = format_lineage_hops(&path.hops);
                    evidence = collect_hop_evidence(&path.hops);
                }
            }
        }
        CrossingInfo {
            services: services.into_iter().collect(),
            lineage,
            evidence,
        }
    }

    /// Rule 4: `classified_table_indexed_in_search_without_policy`.
    fn check_unpolicied_search(&self, out: &mut Vec<BoundaryFinding>) {
        let rule = "classified_table_indexed_in_search_without_policy";
        if self.disabled.contains(rule) {
            return;
        }
        let mut seen_indices: BTreeSet<(String, ClassificationEvidenceLevel)> = BTreeSet::new();
        for path in &self.topology.trust_boundaries.lineage {
            if !path.classification.is_sensitive() {
                continue;
            }
            let Some(es_hop) = path
                .hops
                .iter()
                .find(|h| h.kind == LineageHopKind::SearchIndexWrite)
            else {
                continue;
            };
            let index = es_hop.node.as_str();
            if self.has_search_policy_or_redaction(Some(&path.source_table), index) {
                continue;
            }
            seen_indices.insert((index.to_ascii_lowercase(), path.evidence_level));
            let subject = one_line(&format!("{}->{index}", path.source_table)).into_owned();
            let severity = if path.evidence_level == ClassificationEvidenceLevel::Declared {
                "high"
            } else {
                "medium"
            };
            out.push(BoundaryFinding {
                id: format!("trust-boundary:{rule}:{}:{subject}", path.evidence_level.as_str()),
                rule: rule.into(),
                severity: severity.into(),
                evidence_level: path.evidence_level,
                subject,
                message: one_line(&format!(
                    "Classified table `{}` flows into search index `{index}` without a redaction/indexing policy or redaction ingest pipeline.",
                    path.source_table
                ))
                .into_owned(),
                caveat: Some(STATIC_REACHABILITY_CAVEAT.into()),
                services: path_services(&path.hops),
                lineage: format_lineage_hops(&path.hops),
                evidence: collect_hop_evidence(&path.hops),
            });
        }
        self.check_classified_search_mappings(rule, &seen_indices, out);
    }

    fn check_classified_search_mappings(
        &self,
        rule: &str,
        seen_indices: &BTreeSet<(String, ClassificationEvidenceLevel)>,
        out: &mut Vec<BoundaryFinding>,
    ) {
        for c in &self.topology.trust_boundaries.classifications {
            if c.target_kind != "search_index" || !c.classification.is_sensitive() {
                continue;
            }
            let key = (c.target.to_ascii_lowercase(), c.evidence_level);
            if seen_indices.contains(&key) || self.has_search_policy_or_redaction(None, &c.target) {
                continue;
            }
            let subject = one_line(&c.target).into_owned();
            let severity = if c.evidence_level == ClassificationEvidenceLevel::Declared {
                "high"
            } else {
                "medium"
            };
            out.push(BoundaryFinding {
                id: format!("trust-boundary:{rule}:{}:{subject}", c.evidence_level.as_str()),
                rule: rule.into(),
                severity: severity.into(),
                evidence_level: c.evidence_level,
                subject: subject.clone(),
                message: one_line(&format!(
                    "Search index `{subject}` maps classified field `{}` without a declared redaction/indexing policy.",
                    c.field.as_deref().unwrap_or("*")
                ))
                .into_owned(),
                caveat: Some(
                    "Static search-mapping inspection; runtime application-side redaction before indexing is not ruled out."
                        .into(),
                ),
                services: c.service.clone().into_iter().collect(),
                lineage: Vec::new(),
                evidence: c.evidence.clone(),
            });
        }
    }

    fn has_search_policy_or_redaction(&self, table: Option<&str>, index: &str) -> bool {
        let allows = |p: Option<SearchIndexingPolicy>| {
            matches!(
                p,
                Some(
                    SearchIndexingPolicy::Allowed
                        | SearchIndexingPolicy::Redacted
                        | SearchIndexingPolicy::Tokenized
                )
            )
        };
        let policy_declared = self
            .topology
            .trust_boundaries
            .classifications
            .iter()
            .any(|c| {
                c.evidence_level == ClassificationEvidenceLevel::Declared
                    && allows(c.search_policy)
                    && ((c.target_kind == "search_index" && c.target.eq_ignore_ascii_case(index))
                        || (c.target_kind == "table"
                            && table.is_some_and(|t| c.target.eq_ignore_ascii_case(t))))
            });
        policy_declared || self.has_redaction_pipeline(index)
    }

    fn has_redaction_pipeline(&self, index: &str) -> bool {
        let mut pipe_names = BTreeSet::new();
        for art in &self.topology.elasticsearch.artifacts {
            let matches_idx = art.name.as_deref().is_some_and(|n| n == index)
                || svelo_search::search_artifact_covers(art, index);
            if !matches_idx {
                continue;
            }
            for r in &art.references {
                if r.kind == "ingest_pipeline" {
                    pipe_names.insert(r.name.as_str());
                }
            }
        }
        if pipe_names.is_empty() {
            return false;
        }
        self.topology
            .elasticsearch
            .artifacts
            .iter()
            .filter(|a| {
                a.kind == "ingest_pipeline"
                    && a.name.as_deref().is_some_and(|n| pipe_names.contains(n))
            })
            .any(|pipe| self.pipeline_redacts(pipe))
    }

    fn pipeline_redacts(&self, pipe: &svelo_core::SearchArtifact) -> bool {
        let in_detail = pipe.detail.as_ref().is_some_and(|d| {
            d.declared
                .values()
                .chain(d.settings.values())
                .any(|v| mentions_redaction_processor(v))
        });
        if in_detail
            || pipe
                .evidence
                .iter()
                .any(|e| mentions_redaction_processor(&e.description))
        {
            return true;
        }
        let Some(root) = self.root else {
            return false;
        };
        pipe.evidence.iter().any(|ev| {
            read_repo_file(root, Path::new(&ev.file), MAX_PIPELINE_BYTES)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .is_some_and(|val| json_has_redaction_processor(&val))
        })
    }
}

struct CrossingInfo {
    services: Vec<String>,
    lineage: Vec<String>,
    evidence: Vec<svelo_core::ServiceEvidence>,
}

fn mentions_redaction_processor(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    REDACTION_PROCESSORS.iter().any(|p| lower.contains(p))
}

fn json_has_redaction_processor(val: &serde_json::Value) -> bool {
    val.get("processors")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|procs| {
            procs.iter().any(|item| {
                item.as_object()
                    .is_some_and(|obj| REDACTION_PROCESSORS.iter().any(|p| obj.contains_key(*p)))
            })
        })
}

fn path_services(hops: &[svelo_core::LineageHop]) -> Vec<String> {
    let mut out = Vec::new();
    for h in hops {
        if matches!(
            h.kind,
            LineageHopKind::ServiceRead
                | LineageHopKind::ServiceWrite
                | LineageHopKind::ServiceDependency
        ) && !out.contains(&h.node)
        {
            out.push(h.node.clone());
        }
    }
    out
}

fn format_lineage_hops(hops: &[svelo_core::LineageHop]) -> Vec<String> {
    hops.iter()
        .map(|h| one_line(&h.node).into_owned())
        .collect()
}

fn collect_hop_evidence(hops: &[svelo_core::LineageHop]) -> Vec<svelo_core::ServiceEvidence> {
    let mut out = Vec::new();
    for h in hops {
        for ev in &h.evidence {
            if !out.contains(ev) {
                out.push(ev.clone());
            }
            if out.len() >= 5 {
                return out;
            }
        }
    }
    out
}

fn severity_rank(sev: &str) -> u8 {
    match sev {
        "critical" => 0,
        "high" => 1,
        "medium" => 2,
        "low" => 3,
        _ => 4,
    }
}
