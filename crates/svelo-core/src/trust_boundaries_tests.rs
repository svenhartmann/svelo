use std::collections::BTreeSet;

use crate::config::Config;
use crate::service_evidence::ServiceEvidence;
use crate::services::ServiceTopology;
use crate::trust_boundaries::{
    BOUNDARY_RULES, BoundaryFinding, ClassificationEvidenceLevel, ClassificationSource,
    DataClassification, DataLineagePath, DataSensitivity, DatastoreExposure, EndpointAuthState,
    EndpointAuthSummary, LineageHop, LineageHopKind, NO_STATIC_AUTH_CAVEAT, SearchIndexingPolicy,
    SecurityConfig, ServiceTrustZone, TrustBoundaryModel, TrustZone, boundary_rule,
};

#[test]
fn boundary_rules_table_has_four_canonical_rules() {
    let expected: BTreeSet<&str> = [
        "public_datastore_exposure",
        "public_endpoint_reaches_classified_store_without_auth_evidence",
        "classified_data_crosses_service_boundary_uncontracted",
        "classified_table_indexed_in_search_without_policy",
    ]
    .into_iter()
    .collect();
    let actual: BTreeSet<&str> = BOUNDARY_RULES.iter().map(|r| r.id).collect();
    assert_eq!(actual.len(), BOUNDARY_RULES.len());
    assert_eq!(actual, expected);
    assert_eq!(
        boundary_rule("public_datastore_exposure").map(|r| r.declared_severity),
        Some("critical")
    );
    assert!(boundary_rule("unknown_rule").is_none());
}

#[test]
fn enums_use_snake_case_and_honest_defaults() {
    assert_eq!(TrustZone::default(), TrustZone::Unknown);
    assert_eq!(DatastoreExposure::default(), DatastoreExposure::Unknown);
    assert_eq!(
        EndpointAuthState::default(),
        EndpointAuthState::NoStaticAuthEvidenceFound
    );
    assert_eq!(
        serde_json::to_string(&TrustZone::PublicInternet).unwrap(),
        "\"public_internet\""
    );
    assert_eq!(
        serde_json::to_string(&TrustZone::EdgeDmz).unwrap(),
        "\"edge_dmz\""
    );
    assert_eq!(
        serde_json::to_string(&ClassificationEvidenceLevel::HeuristicCandidate).unwrap(),
        "\"heuristic_candidate\""
    );
    assert_eq!(
        serde_json::to_string(&SearchIndexingPolicy::Redacted).unwrap(),
        "\"redacted\""
    );
    assert_eq!(
        DataSensitivity::parse_tag("PII"),
        Some(DataSensitivity::Pii)
    );
    assert!(DataSensitivity::Pii.is_sensitive());
    assert!(DataSensitivity::Restricted.is_sensitive());
    assert!(DataSensitivity::Confidential.is_sensitive());
    assert!(!DataSensitivity::Internal.is_sensitive());
    assert!(!DataSensitivity::Public.is_sensitive());
}

#[test]
fn default_topology_omits_trust_boundaries_and_populated_round_trips() {
    let empty = ServiceTopology::default();
    let empty_json = serde_json::to_string(&empty).unwrap();
    assert!(!empty_json.contains("trust_boundaries"), "{empty_json}");

    let mut model = TrustBoundaryModel {
        zones: vec![
            ServiceTrustZone {
                service: "api".into(),
                zone: TrustZone::PublicInternet,
                datastore_exposure: None,
                evidence: vec![ServiceEvidence {
                    file: "docker-compose.yml".into(),
                    pointer: "/services/api/ports/0".into(),
                    line: Some(6),
                    description: "Published host port 0.0.0.0:8080:8080".into(),
                }],
                note: None,
            },
            ServiceTrustZone {
                service: "db".into(),
                zone: TrustZone::Datastore,
                datastore_exposure: Some(DatastoreExposure::Public),
                evidence: vec![],
                note: None,
            },
        ],
        endpoints: vec![EndpointAuthSummary {
            service: "api".into(),
            method: "GET".into(),
            path: "/customers".into(),
            state: EndpointAuthState::NoStaticAuthEvidenceFound,
            condition: None,
            caveat: Some(NO_STATIC_AUTH_CAVEAT.into()),
            evidence: vec![],
        }],
        classifications: vec![
            DataClassification {
                target: "customers".into(),
                target_kind: "table".into(),
                schema: Some("public".into()),
                field: Some("email".into()),
                service: Some("api".into()),
                classification: DataSensitivity::Pii,
                evidence_level: ClassificationEvidenceLevel::Declared,
                source: ClassificationSource::OdcsContract,
                contract_ref: Some("urn:odcs:customers".into()),
                search_policy: None,
                evidence: vec![],
            },
            DataClassification {
                target: "customers".into(),
                target_kind: "table".into(),
                schema: None,
                field: Some("iban".into()),
                service: Some("api".into()),
                classification: DataSensitivity::Pii,
                evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
                source: ClassificationSource::HeuristicColumnName,
                contract_ref: None,
                search_policy: None,
                evidence: vec![],
            },
        ],
        lineage: vec![DataLineagePath {
            id: "lin-1".into(),
            source_table: "customers".into(),
            fields: vec!["email".into()],
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::Declared,
            hops: vec![LineageHop {
                kind: LineageHopKind::DatastoreTable,
                node: "customers".into(),
                detail: None,
                evidence: vec![],
            }],
            boundary_zone: TrustZone::PublicInternet,
            boundary_auth: Some(EndpointAuthState::NoStaticAuthEvidenceFound),
            caveat: Some(NO_STATIC_AUTH_CAVEAT.into()),
        }],
        findings: vec![BoundaryFinding {
            id: "bf-1".into(),
            rule: "public_datastore_exposure".into(),
            severity: "critical".into(),
            evidence_level: ClassificationEvidenceLevel::Declared,
            subject: "db".into(),
            message: "Datastore db is publicly exposed".into(),
            caveat: None,
            services: vec!["db".into()],
            lineage: vec![],
            evidence: vec![],
        }],
        diagnostics: vec![],
        summary: Default::default(),
    };
    model.recompute_summary();
    assert!(!model.is_empty());
    assert_eq!(model.summary.public_datastores, 1);
    assert_eq!(model.summary.declared_classifications, 1);
    assert_eq!(model.summary.heuristic_classifications, 1);
    assert_eq!(model.summary.declared_findings, 1);
    assert_eq!(model.summary.lineage_paths, 1);

    let mut topo = empty;
    topo.trust_boundaries = model;
    let json = serde_json::to_string(&topo).unwrap();
    assert!(json.contains("trust_boundaries"));
    let back: ServiceTopology = serde_json::from_str(&json).unwrap();
    assert_eq!(back, topo);
}

#[test]
fn default_config_omits_security_and_valid_security_toml_round_trips() {
    let default = Config::default();
    let toml_text = toml::to_string(&default).unwrap();
    assert!(!toml_text.contains("security"), "{toml_text}");
    let json_text = serde_json::to_string(&default).unwrap();
    assert!(!json_text.contains("security"), "{json_text}");

    let raw = r#"
[security.trust_boundaries]
check = true
errors = ["public_datastore_exposure"]
disabled = ["classified_data_crosses_service_boundary_uncontracted"]
include_heuristic_in_gate = false

[security.data_classification]
heuristic_candidates = false
annotations = ["GdprSensitive"]

[[security.data_classification.tables]]
table = "customers"
schema = "public"
columns = ["email", "iban"]
classification = "pii"
owner_service = "billing-api"
contract_ref = "odcs:customers"
search_policy = "forbidden"

[[security.data_classification.indices]]
index = "customers-v1"
fields = ["email"]
classification = "pii"
search_policy = "redacted"
"#;
    let parsed: Config = toml::from_str(raw).expect("valid security config");
    assert!(parsed.security.validate().is_ok());
    assert!(parsed.security.trust_boundaries.check);
    assert_eq!(
        parsed.security.trust_boundaries.errors,
        ["public_datastore_exposure"]
    );
    assert!(!parsed.security.data_classification.heuristic_candidates);
    assert_eq!(
        parsed.security.data_classification.annotations,
        ["GdprSensitive"]
    );
    assert_eq!(parsed.security.data_classification.tables.len(), 1);
    assert_eq!(parsed.security.data_classification.indices.len(), 1);
    let round_tripped: Config =
        toml::from_str(&toml::to_string(&parsed).unwrap()).expect("round-trip");
    assert_eq!(round_tripped, parsed);
}

#[test]
fn security_config_rejects_unknown_fields_rules_and_invalid_values() {
    let bad_inputs = [
        ("[security]\nunknown_key = true\n", "unknown field"),
        (
            "[security.trust_boundaries]\nunknown_key = true\n",
            "unknown field",
        ),
        (
            "[security.trust_boundaries]\nerrors = [\"not_a_real_rule\"]\n",
            "unknown rule",
        ),
        (
            "[security.trust_boundaries]\ndisabled = [\"nope\"]\n",
            "unknown rule",
        ),
        (
            "[security.data_classification]\nunknown_key = 1\n",
            "unknown field",
        ),
        (
            "[[security.data_classification.tables]]\ntable = \"t\"\nclassification = \"top_secret\"\n",
            "unknown variant",
        ),
        (
            "[[security.data_classification.tables]]\ntable = \"t\"\nclassification = \"pii\"\nsearch_policy = \"encrypt_maybe\"\n",
            "unknown variant",
        ),
        (
            "[[security.data_classification.indices]]\nindex = \"idx\"\nclassification = \"invalid\"\n",
            "unknown variant",
        ),
    ];
    for (input, expected) in bad_inputs {
        let err = toml::from_str::<Config>(input).expect_err(input);
        let msg = err.to_string();
        assert!(msg.contains(expected), "input={input}\nerr={msg}");
    }

    let empty_table = toml::from_str::<Config>(
        "[[security.data_classification.tables]]\ntable = \"  \"\nclassification = \"pii\"\n",
    );
    assert!(empty_table.is_err());
    let empty_index = toml::from_str::<Config>(
        "[[security.data_classification.indices]]\nindex = \"\"\nclassification = \"pii\"\n",
    );
    assert!(empty_index.is_err());
    assert!(SecurityConfig::default().is_default());
}
