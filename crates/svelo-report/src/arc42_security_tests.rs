use std::collections::BTreeMap;

use serde_json::json;
use svelo_core::{
    BoundaryFinding, CallAnalysis, ClassificationEvidenceLevel, ClassificationSource, Config,
    DataClassification, DataLineagePath, DataSensitivity, DatastoreExposure, DocLang,
    EndpointAuthState, LineageHop, LineageHopKind, Report, SearchIndexingPolicy, ServiceEvidence,
    ServiceTopology, ServiceTrustZone, Status, Summary, TrustBoundaryModel, TrustZone,
};

use crate::arc42::{Arc42Document, render_arc42};
use crate::arc42_blocks::{Arc42Blocks, Arc42Inputs};
use crate::test_graphs::sample_graph;

fn sample_zones() -> Vec<ServiceTrustZone> {
    vec![
        ServiceTrustZone {
            service: "gateway".into(),
            zone: TrustZone::EdgeDmz,
            datastore_exposure: None,
            evidence: vec![ServiceEvidence {
                file: "compose.yaml".into(),
                line: Some(3),
                pointer: "/services/gateway".into(),
                description: "nginx proxy".into(),
            }],
            note: None,
        },
        ServiceTrustZone {
            service: "orders-db".into(),
            zone: TrustZone::Datastore,
            datastore_exposure: Some(DatastoreExposure::Public),
            evidence: vec![ServiceEvidence {
                file: "compose.yaml".into(),
                line: Some(12),
                pointer: "/services/orders-db/ports".into(),
                description: "0.0.0.0:5432".into(),
            }],
            note: None,
        },
        ServiceTrustZone {
            service: "unmapped-worker".into(),
            zone: TrustZone::Unknown,
            datastore_exposure: None,
            evidence: Vec::new(),
            note: None,
        },
    ]
}

fn sample_classifications() -> Vec<DataClassification> {
    vec![
        DataClassification {
            target: "customers".into(),
            target_kind: "table".into(),
            schema: None,
            field: Some("email".into()),
            service: Some("orders".into()),
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::OdcsContract,
            contract_ref: Some("customers-contract".into()),
            search_policy: Some(SearchIndexingPolicy::Redacted),
            evidence: Vec::new(),
        },
        DataClassification {
            target: "audit|log\nforged".into(),
            target_kind: "table".into(),
            schema: None,
            field: Some("phone\u{202e}\u{1b}[31m".into()),
            service: Some("unmapped-worker".into()),
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
            source: ClassificationSource::HeuristicColumnName,
            contract_ref: None,
            search_policy: None,
            evidence: Vec::new(),
        },
    ]
}

fn sample_findings() -> Vec<BoundaryFinding> {
    vec![
        BoundaryFinding {
            id: "trust-boundary:public_datastore_exposure:orders-db".into(),
            rule: "public_datastore_exposure".into(),
            severity: "critical".into(),
            evidence_level: ClassificationEvidenceLevel::Declared,
            subject: "orders-db".into(),
            message: "Datastore exposed to public interface".into(),
            caveat: None,
            services: vec!["orders-db".into()],
            lineage: Vec::new(),
            evidence: Vec::new(),
        },
        BoundaryFinding {
            id: "trust-boundary:classified_table_indexed_in_search_without_policy:idx".into(),
            rule: "classified_table_indexed_in_search_without_policy".into(),
            severity: "medium".into(),
            evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
            subject: "users_idx".into(),
            message: "Unverified candidate indexed without policy".into(),
            caveat: None,
            services: Vec::new(),
            lineage: Vec::new(),
            evidence: Vec::new(),
        },
    ]
}

fn sample_trust_model() -> TrustBoundaryModel {
    let mut tb = TrustBoundaryModel {
        zones: sample_zones(),
        endpoints: Vec::new(),
        classifications: sample_classifications(),
        lineage: vec![DataLineagePath {
            id: "lin-1".into(),
            source_table: "customers".into(),
            fields: vec!["email".into()],
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::Declared,
            hops: vec![
                LineageHop {
                    kind: LineageHopKind::DatastoreTable,
                    node: "customers".into(),
                    detail: None,
                    evidence: Vec::new(),
                },
                LineageHop {
                    kind: LineageHopKind::ServiceRead,
                    node: "orders".into(),
                    detail: None,
                    evidence: Vec::new(),
                },
            ],
            boundary_zone: TrustZone::PublicInternet,
            boundary_auth: Some(EndpointAuthState::NoStaticAuthEvidenceFound),
            caveat: None,
        }],
        findings: sample_findings(),
        diagnostics: Vec::new(),
        summary: Default::default(),
    };
    tb.recompute_summary();
    tb
}

fn render_doc(services: &ServiceTopology, config: &Config, lang: DocLang) -> Arc42Document {
    let graph = sample_graph();
    let report = Report {
        schema_version: 1,
        semantic: None,
        review_kpis: None,
        summary: Summary {
            nodes: 5,
            edges: 6,
            sccs: 1,
            largest_scc: 2,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: Default::default(),
        findings: Vec::new(),
        metrics: Default::default(),
    };
    let calls = CallAnalysis::default();
    let insights = json!({});
    let paths = BTreeMap::new();
    let blocks = Arc42Blocks::default();
    render_arc42(Arc42Inputs {
        source_graph: &graph,
        view: &graph,
        report: &report,
        config,
        calls: &calls,
        services,
        insights: &insights,
        source_paths: &paths,
        blocks: &blocks,
        goals: &[],
        lang,
    })
}

#[test]
fn empty_trust_model_leaves_chapters_8_and_10_unchanged() {
    let doc = render_doc(&ServiceTopology::default(), &Config::default(), DocLang::En);
    let ch8 = doc.chapters.iter().find(|c| c.number == 8).unwrap();
    let ch10 = doc.chapters.iter().find(|c| c.number == 10).unwrap();
    assert!(!ch8.markdown.contains("Trust boundaries"));
    assert!(!ch10.markdown.contains("Security boundaries"));
    assert!(
        ch8.questions
            .iter()
            .all(|q| !q.contains("unknown") && !q.contains("heuristic"))
    );
}

#[test]
fn diagnostics_only_trust_model_emits_no_empty_chapter_8_heading() {
    let mut services = ServiceTopology::default();
    services
        .trust_boundaries
        .diagnostics
        .push(svelo_core::ServiceDiagnostic {
            file: "Controller.java".into(),
            service: None,
            message: "Orphan endpoint".into(),
        });
    let doc = render_doc(&services, &Config::default(), DocLang::En);
    let ch8 = doc.chapters.iter().find(|c| c.number == 8).unwrap();
    assert!(
        !ch8.markdown
            .contains("Trust boundaries and data classification (static)"),
        "diagnostics-only trust model must not emit empty chapter 8 heading: {}",
        ch8.markdown
    );
}

#[test]
fn chapter_8_and_10_render_bilingual_with_strict_tier_separation_and_sanitization() {
    let services = ServiceTopology {
        trust_boundaries: sample_trust_model(),
        ..Default::default()
    };
    let mut cfg = Config::default();
    cfg.security.trust_boundaries.check = true;
    cfg.security.trust_boundaries.errors = vec!["public_datastore_exposure".into()];

    let en = render_doc(&services, &cfg, DocLang::En);
    let ch8_en = en.chapters.iter().find(|c| c.number == 8).unwrap();
    let ch10_en = en.chapters.iter().find(|c| c.number == 10).unwrap();

    assert!(
        ch8_en
            .markdown
            .contains("### Trust boundaries and data classification (static)"),
        "{}",
        ch8_en.markdown
    );
    assert!(ch8_en.markdown.contains("`unknown`"));
    assert!(
        ch8_en
            .markdown
            .contains("#### Declared data classifications")
    );
    assert!(
        ch8_en
            .markdown
            .contains("#### Heuristic PII candidates (unverified)")
    );
    assert!(ch8_en.markdown.contains("#### Static PII lineage paths"));
    assert!(!ch8_en.markdown.contains('\u{202e}') && !ch8_en.markdown.contains('\u{1b}'));
    assert!(
        ch8_en
            .questions
            .iter()
            .any(|q| q.contains("unmapped-worker"))
    );
    assert!(ch8_en.questions.iter().any(|q| q.contains("heuristic PII")));

    assert!(
        ch10_en
            .markdown
            .contains("### Security boundaries and data-protection findings (static)"),
        "{}",
        ch10_en.markdown
    );
    assert!(
        ch10_en
            .markdown
            .contains("| `critical` | Declared | `public_datastore_exposure` |")
    );
    assert!(ch10_en.markdown.contains(
        "| `medium` | Heuristic candidate | `classified_table_indexed_in_search_without_policy` |"
    ));
    assert!(ch10_en.markdown.contains("enabled yes"));

    let de = render_doc(&services, &cfg, DocLang::De);
    let ch8_de = de.chapters.iter().find(|c| c.number == 8).unwrap();
    let ch10_de = de.chapters.iter().find(|c| c.number == 10).unwrap();

    assert!(
        ch8_de
            .markdown
            .contains("### Vertrauensgrenzen und Datenklassifikation (statisch)"),
        "{}",
        ch8_de.markdown
    );
    assert!(
        ch8_de
            .markdown
            .contains("#### Deklarierte Datenklassifikationen")
    );
    assert!(
        ch8_de
            .markdown
            .contains("#### Heuristische PII-Kandidaten (ungeprüft)")
    );
    assert!(
        ch8_de
            .questions
            .iter()
            .any(|q| q.contains("Vertrauenszone") && q.contains("unmapped-worker"))
    );
    assert!(
        ch10_de
            .markdown
            .contains("### Sicherheitsgrenzen und Datenschutz-Befunde (statisch)"),
        "{}",
        ch10_de.markdown
    );
    assert!(ch10_de.markdown.contains("Deklariert"));
    assert!(ch10_de.markdown.contains("Heuristischer Kandidat"));
    assert!(ch10_de.markdown.contains("aktiv ja"));
}
