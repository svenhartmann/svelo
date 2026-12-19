//! Trust boundaries & PII overlay and details for the Services tab (ADR 0033).
//!
//! Reads `ServiceTopology.trust_boundaries`, optionally enriches it with
//! `[security]` config classifications, shared `UiFlow` endpoint auth
//! correlation, and boundary findings, and formats sanitized (`one_line`)
//! badges, lineage highlights, inspector blocks and Details-section rows.

use std::path::Path;

use slint::{ModelRc, SharedString};
use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    ClassificationEvidenceLevel, Config, DataClassification, DataLineagePath, DatastoreExposure,
    EndpointAuthSummary, LineageHopKind, ServiceEvidence, ServiceTopology, TrustBoundaryModel,
    TrustZone, UiFlow,
};
use svelo_engine::security_boundaries::evaluate_boundaries_in;
use svelo_engine::trust_classification::apply_config_classifications;
use svelo_engine::trust_lineage::augment_trust_lineage;

use crate::tab_support::model;
use crate::ui::{SvcEvidence, SvcInspector, SvcTrust};

/// State for the Services tab's Trust & PII overlay and Details section.
#[derive(Default)]
pub struct Trust {
    pub(super) model: TrustBoundaryModel,
}

impl Trust {
    pub fn from_topology(t: &ServiceTopology) -> Self {
        Self {
            model: t.trust_boundaries.clone(),
        }
    }

    /// Enriches the trust model with config classifications, `UiFlow` endpoint
    /// auth correlation, PII lineage, and deterministic boundary findings.
    pub fn enrich(
        &mut self,
        root: &Path,
        topology: &ServiceTopology,
        config: &Config,
        flow: Option<&UiFlow>,
    ) {
        let mut enriched = topology.clone();
        apply_config_classifications(root, &mut enriched, &config.security.data_classification);
        if let Some(f) = flow {
            augment_trust_lineage(&mut enriched, f);
        }
        if !enriched.trust_boundaries.is_empty() {
            enriched.trust_boundaries.findings =
                evaluate_boundaries_in(Some(root), &enriched, &config.security.trust_boundaries);
            enriched.trust_boundaries.recompute_summary();
        }
        self.model = enriched.trust_boundaries;
    }

    pub fn has_data(&self) -> bool {
        !self.model.zones.is_empty()
            || !self.model.endpoints.is_empty()
            || !self.model.classifications.is_empty()
            || !self.model.lineage.is_empty()
            || !self.model.findings.is_empty()
    }

    /// `(zone_badge, zone_tier, pii_badge, pii_heuristic)` for a service row
    /// when the Trust & PII overlay is active.
    pub fn row_overlay(&self, service_id: &str) -> (String, i32, String, bool) {
        let (zone_label, tier) = match self.model.zones.iter().find(|z| z.service == service_id) {
            Some(z) => (zone_badge(z.zone, z.datastore_exposure), zone_tier(z.zone)),
            None => (String::from("Unknown"), 5),
        };
        let (pii_badge, pii_heuristic) = self.service_pii_badge(service_id);
        (zone_label, tier, pii_badge, pii_heuristic)
    }

    /// `0` = no PII lineage along `(from, to)`, `1` = declared, `2` = heuristic.
    pub fn edge_lineage(&self, from: &str, to: &str) -> i32 {
        let mut level = 0;
        for path in &self.model.lineage {
            if !path_traverses(path, from, to) {
                continue;
            }
            if path.evidence_level == ClassificationEvidenceLevel::Declared {
                return 1;
            }
            level = 2;
        }
        level
    }

    /// Builds the Details → "Trust boundaries & PII lineage" section model.
    pub fn section_model(&self) -> SvcTrust {
        if !self.has_data() {
            return SvcTrust::default();
        }
        let s = &self.model.summary;
        let zc = |k: &str| s.zone_counts.get(k).copied().unwrap_or(0);
        let summary = one_line(&format!(
            "zones: public={} edge_dmz={} internal={} datastore={} unknown={} · classifications: declared={} heuristic_candidate={} · lineage={} · findings={}",
            zc("public_internet"),
            zc("edge_dmz"),
            zc("internal_service"),
            zc("datastore"),
            zc("unknown"),
            s.declared_classifications,
            s.heuristic_classifications,
            s.lineage_paths,
            self.model.findings.len(),
        ))
        .into_owned();
        let zones = self.model.zones.iter().map(|z| {
            SharedString::from(
                one_line(&format!(
                    "{} · {}",
                    z.service,
                    zone_badge(z.zone, z.datastore_exposure)
                ))
                .as_ref(),
            )
        });
        let declared = self
            .model
            .classifications
            .iter()
            .filter(|c| c.evidence_level == ClassificationEvidenceLevel::Declared)
            .map(format_classification);
        let heuristic = self
            .model
            .classifications
            .iter()
            .filter(|c| c.evidence_level == ClassificationEvidenceLevel::HeuristicCandidate)
            .map(format_classification);
        let lineage = self.model.lineage.iter().map(format_lineage);
        let findings = self.model.findings.iter().map(|f| {
            SharedString::from(
                one_line(&format!(
                    "[{}] [{}] {} · {} — {}",
                    f.severity,
                    f.evidence_level.as_str(),
                    f.rule,
                    f.subject,
                    f.message
                ))
                .as_ref(),
            )
        });
        SvcTrust {
            has_data: true,
            summary: summary.into(),
            zones: model(zones),
            declared_classifications: model(declared),
            heuristic_classifications: model(heuristic),
            lineage: model(lineage),
            findings: model(findings),
        }
    }

    /// Populates the Trust & PII block in `ServicesInspector` for `service_id`.
    pub fn fill_inspector(&self, out: &mut SvcInspector, service_id: &str) {
        if !self.has_data() {
            return;
        }
        if let Some(z) = self.model.zones.iter().find(|z| z.service == service_id) {
            out.trust_zone = one_line(&zone_badge(z.zone, z.datastore_exposure))
                .as_ref()
                .into();
            out.trust_evidence = format_evidence(&z.evidence);
        }
        let endpoints = self
            .model
            .endpoints
            .iter()
            .filter(|e| e.service == service_id)
            .map(format_endpoint);
        out.trust_endpoints = model(endpoints);
        let lineage = self
            .model
            .lineage
            .iter()
            .filter(|p| path_mentions_service(p, service_id))
            .map(format_lineage);
        out.trust_lineage = model(lineage);
    }

    fn service_pii_badge(&self, service_id: &str) -> (String, bool) {
        let mut has_declared = false;
        let mut has_heuristic = false;
        for c in &self.model.classifications {
            if c.service.as_deref() == Some(service_id) {
                match c.evidence_level {
                    ClassificationEvidenceLevel::Declared => has_declared = true,
                    ClassificationEvidenceLevel::HeuristicCandidate => has_heuristic = true,
                }
            }
        }
        for p in &self.model.lineage {
            if path_mentions_service(p, service_id) {
                match p.evidence_level {
                    ClassificationEvidenceLevel::Declared => has_declared = true,
                    ClassificationEvidenceLevel::HeuristicCandidate => has_heuristic = true,
                }
            }
        }
        if has_declared {
            (String::from("PII"), false)
        } else if has_heuristic {
            (String::from("PII?"), true)
        } else {
            (String::new(), false)
        }
    }
}

fn format_evidence(items: &[ServiceEvidence]) -> ModelRc<SvcEvidence> {
    model(items.iter().map(|e| {
        let line = e.line.map_or(String::new(), |l| format!(":{l}"));
        let pointer = if e.pointer.is_empty() {
            String::new()
        } else {
            format!(" · {}", e.pointer)
        };
        SvcEvidence {
            location: one_line(&format!("{}{line}{pointer}", e.file))
                .as_ref()
                .into(),
            description: one_line(&e.description).as_ref().into(),
        }
    }))
}

fn zone_badge(zone: TrustZone, exposure: Option<DatastoreExposure>) -> String {
    match zone {
        TrustZone::PublicInternet => String::from("Public"),
        TrustZone::EdgeDmz => String::from("Edge/DMZ"),
        TrustZone::InternalService => String::from("Internal"),
        TrustZone::Datastore => match exposure {
            Some(DatastoreExposure::Public) => String::from("Store · Public"),
            Some(DatastoreExposure::Loopback) => String::from("Store · Loopback"),
            Some(DatastoreExposure::Unknown) => String::from("Store · Unknown"),
            _ => String::from("Store"),
        },
        TrustZone::Unknown => String::from("Unknown"),
    }
}

fn zone_tier(zone: TrustZone) -> i32 {
    match zone {
        TrustZone::PublicInternet => 1,
        TrustZone::EdgeDmz => 2,
        TrustZone::InternalService => 3,
        TrustZone::Datastore => 4,
        TrustZone::Unknown => 5,
    }
}

fn format_classification(c: &DataClassification) -> SharedString {
    let field = c
        .field
        .as_deref()
        .map_or(String::new(), |f| format!(".{f}"));
    let svc = c
        .service
        .as_deref()
        .map_or(String::new(), |s| format!(" ({s})"));
    SharedString::from(
        one_line(&format!(
            "{}{}{} · {}",
            c.target,
            field,
            svc,
            c.classification.as_str()
        ))
        .as_ref(),
    )
}

fn format_endpoint(ep: &EndpointAuthSummary) -> SharedString {
    let mut line = format!("{} {} · {}", ep.method, ep.path, ep.state.as_str());
    if let Some(cond) = ep.condition.as_deref().filter(|s| !s.is_empty()) {
        line.push_str(&format!(" [{cond}]"));
    }
    if let Some(c) = ep.caveat.as_deref() {
        line.push_str(" — ");
        line.push_str(c);
    }
    SharedString::from(one_line(&line).as_ref())
}

fn format_lineage(p: &DataLineagePath) -> SharedString {
    let hops = p
        .hops
        .iter()
        .map(|h| h.node.as_str())
        .collect::<Vec<_>>()
        .join(" → ");
    SharedString::from(
        one_line(&format!(
            "[{}] {} ({}): {}",
            p.evidence_level.as_str(),
            p.source_table,
            p.classification.as_str(),
            hops
        ))
        .as_ref(),
    )
}

fn is_service_hop(kind: LineageHopKind) -> bool {
    matches!(
        kind,
        LineageHopKind::ServiceRead
            | LineageHopKind::ServiceWrite
            | LineageHopKind::ServiceDependency
    )
}

fn path_mentions_service(path: &DataLineagePath, service_id: &str) -> bool {
    path.hops
        .iter()
        .any(|h| is_service_hop(h.kind) && h.node == service_id)
}

fn path_traverses(path: &DataLineagePath, from: &str, to: &str) -> bool {
    let services: Vec<&str> = path
        .hops
        .iter()
        .filter(|h| is_service_hop(h.kind))
        .map(|h| h.node.as_str())
        .collect();
    services
        .windows(2)
        .any(|w| (w[0] == from && w[1] == to) || (w[0] == to && w[1] == from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;
    use svelo_engine::core::{
        BoundaryFinding, ClassificationSource, DataSensitivity, EndpointAuthState, LineageHop,
        NO_STATIC_AUTH_CAVEAT, ServiceTrustZone,
    };

    fn sample_model() -> TrustBoundaryModel {
        let mut m = TrustBoundaryModel {
            zones: vec![
                ServiceTrustZone {
                    service: "gw".into(),
                    zone: TrustZone::EdgeDmz,
                    datastore_exposure: None,
                    evidence: vec![ServiceEvidence {
                        file: "compose.yaml".into(),
                        line: Some(4),
                        pointer: "/services/gw".into(),
                        description: "nginx proxy\nline2".into(),
                    }],
                    note: None,
                },
                ServiceTrustZone {
                    service: "api".into(),
                    zone: TrustZone::PublicInternet,
                    datastore_exposure: None,
                    evidence: Vec::new(),
                    note: None,
                },
                ServiceTrustZone {
                    service: "worker".into(),
                    zone: TrustZone::InternalService,
                    datastore_exposure: None,
                    evidence: Vec::new(),
                    note: None,
                },
                ServiceTrustZone {
                    service: "db".into(),
                    zone: TrustZone::Datastore,
                    datastore_exposure: Some(DatastoreExposure::Public),
                    evidence: Vec::new(),
                    note: None,
                },
                ServiceTrustZone {
                    service: "orphan".into(),
                    zone: TrustZone::Unknown,
                    datastore_exposure: None,
                    evidence: Vec::new(),
                    note: None,
                },
            ],
            endpoints: vec![EndpointAuthSummary {
                service: "api".into(),
                method: "GET".into(),
                path: "/users\nforged".into(),
                state: EndpointAuthState::NoStaticAuthEvidenceFound,
                condition: None,
                caveat: Some(NO_STATIC_AUTH_CAVEAT.into()),
                evidence: Vec::new(),
            }],
            classifications: vec![
                DataClassification {
                    target: "customers".into(),
                    target_kind: "table".into(),
                    schema: None,
                    field: Some("email".into()),
                    service: Some("api".into()),
                    classification: DataSensitivity::Pii,
                    evidence_level: ClassificationEvidenceLevel::Declared,
                    source: ClassificationSource::OdcsContract,
                    contract_ref: None,
                    search_policy: None,
                    evidence: Vec::new(),
                },
                DataClassification {
                    target: "audit\u{202e}log".into(),
                    target_kind: "table".into(),
                    schema: None,
                    field: Some("phone\u{1b}[31m".into()),
                    service: Some("worker".into()),
                    classification: DataSensitivity::Pii,
                    evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
                    source: ClassificationSource::HeuristicColumnName,
                    contract_ref: None,
                    search_policy: None,
                    evidence: Vec::new(),
                },
            ],
            lineage: vec![
                DataLineagePath {
                    id: "lin-1".into(),
                    source_table: "customers".into(),
                    fields: vec!["email".into()],
                    classification: DataSensitivity::Pii,
                    evidence_level: ClassificationEvidenceLevel::Declared,
                    hops: vec![
                        LineageHop {
                            kind: LineageHopKind::ServiceRead,
                            node: "api".into(),
                            detail: None,
                            evidence: Vec::new(),
                        },
                        LineageHop {
                            kind: LineageHopKind::ServiceDependency,
                            node: "gw".into(),
                            detail: None,
                            evidence: Vec::new(),
                        },
                    ],
                    boundary_zone: TrustZone::EdgeDmz,
                    boundary_auth: None,
                    caveat: None,
                },
                DataLineagePath {
                    id: "lin-2".into(),
                    source_table: "audit".into(),
                    fields: vec!["phone".into()],
                    classification: DataSensitivity::Pii,
                    evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
                    hops: vec![
                        LineageHop {
                            kind: LineageHopKind::ServiceRead,
                            node: "api".into(),
                            detail: None,
                            evidence: Vec::new(),
                        },
                        LineageHop {
                            kind: LineageHopKind::ServiceDependency,
                            node: "worker".into(),
                            detail: None,
                            evidence: Vec::new(),
                        },
                    ],
                    boundary_zone: TrustZone::InternalService,
                    boundary_auth: None,
                    caveat: None,
                },
            ],
            findings: vec![BoundaryFinding {
                id: "trust-boundary:public_datastore_exposure:db".into(),
                rule: "public_datastore_exposure".into(),
                severity: "critical".into(),
                evidence_level: ClassificationEvidenceLevel::Declared,
                subject: "db".into(),
                message: "Public datastore".into(),
                caveat: None,
                services: vec!["db".into()],
                lineage: Vec::new(),
                evidence: Vec::new(),
            }],
            diagnostics: Vec::new(),
            summary: Default::default(),
        };
        m.recompute_summary();
        m
    }

    #[test]
    fn empty_topology_has_no_trust_data() {
        let trust = Trust::from_topology(&ServiceTopology::default());
        assert!(!trust.has_data());
        assert!(!trust.section_model().has_data);
    }

    #[test]
    fn diagnostics_only_trust_model_reports_no_overlay_data() {
        let mut topo = ServiceTopology::default();
        topo.trust_boundaries
            .diagnostics
            .push(svelo_engine::core::ServiceDiagnostic {
                file: "Controller.java".into(),
                service: None,
                message: "Orphan endpoint".into(),
            });
        let trust = Trust::from_topology(&topo);
        assert!(!trust.has_data());
        assert!(!trust.section_model().has_data);
    }

    #[test]
    fn row_overlay_and_edge_lineage_distinguish_zones_and_tiers() {
        let trust = Trust {
            model: sample_model(),
        };
        assert!(trust.has_data());
        assert_eq!(
            trust.row_overlay("gw"),
            ("Edge/DMZ".into(), 2, "PII".into(), false)
        );
        assert_eq!(
            trust.row_overlay("api"),
            ("Public".into(), 1, "PII".into(), false)
        );
        assert_eq!(
            trust.row_overlay("worker"),
            ("Internal".into(), 3, "PII?".into(), true)
        );
        assert_eq!(
            trust.row_overlay("db"),
            ("Store · Public".into(), 4, "".into(), false)
        );
        assert_eq!(
            trust.row_overlay("orphan"),
            ("Unknown".into(), 5, "".into(), false)
        );
        assert_eq!(trust.edge_lineage("gw", "api"), 1);
        assert_eq!(trust.edge_lineage("api", "worker"), 2);
        assert_eq!(trust.edge_lineage("worker", "db"), 0);
    }

    #[test]
    fn section_and_inspector_sanitize_hostile_strings() {
        let trust = Trust {
            model: sample_model(),
        };
        let section = trust.section_model();
        assert!(section.has_data);
        assert_eq!(section.declared_classifications.row_count(), 1);
        assert_eq!(section.heuristic_classifications.row_count(), 1);
        let heur = section.heuristic_classifications.row_data(0).unwrap();
        assert!(
            !heur.contains(['\n', '\r', '\u{1b}', '\u{202e}']),
            "{heur:?}"
        );

        let mut insp = SvcInspector::default();
        trust.fill_inspector(&mut insp, "api");
        assert_eq!(insp.trust_zone, "Public");
        assert_eq!(insp.trust_endpoints.row_count(), 1);
        let ep = insp.trust_endpoints.row_data(0).unwrap();
        assert!(!ep.contains(['\n', '\r', '\u{1b}', '\u{202e}']), "{ep:?}");
        assert!(ep.contains(NO_STATIC_AUTH_CAVEAT), "{ep}");
        assert_eq!(insp.trust_lineage.row_count(), 2);
    }
}
