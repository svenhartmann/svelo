use std::path::{Path, PathBuf};

use svelo_analysis::Baseline;
use svelo_core::{
    AccessMode, ClassificationEvidenceLevel, ClassificationSource, Config, DataClassification,
    DataContract, DataContractObject, DataSensitivity, DatastoreExposure, EndpointAuthState,
    FindingKind, LineageHop, LineageHopKind, NO_STATIC_AUTH_CAVEAT, Report, SearchArtifact,
    SearchIndexUsage, SearchIndexingPolicy, SearchReference, Service, ServiceDependency,
    ServiceDependencyKind, ServiceTopology, ServiceTrustZone, Severity, Status, Summary,
    TableAccess, TrustBoundariesConfig, TrustZone,
};

use crate::check_gate::{apply_convention_baseline, check_gate_findings_in};
use crate::security::read_security;
use crate::security_boundaries::{
    analyze_services_with_trust, evaluate_boundaries, evaluate_boundaries_in, to_gate_findings,
};

fn fixture_dir(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/trust-boundaries/05")
        .join(rel)
}

fn svc(id: &str) -> Service {
    Service {
        id: id.into(),
        name: id.into(),
        compose_file: "compose.yml".into(),
        build_context: None,
        networks: vec![],
        profiles: vec![],
        project: None,
    }
}

fn synthetic_lineage() -> Vec<svelo_core::DataLineagePath> {
    let hop = |kind, node: &str| LineageHop {
        kind,
        node: node.into(),
        ..Default::default()
    };
    vec![
        svelo_core::DataLineagePath {
            id: "lin-pub-decl".into(),
            source_table: "customers".into(),
            fields: vec!["email".into()],
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::Declared,
            hops: vec![
                hop(LineageHopKind::DatastoreTable, "customers"),
                hop(LineageHopKind::ServiceRead, "billing"),
                hop(LineageHopKind::ServiceDependency, "public-api"),
            ],
            boundary_zone: TrustZone::PublicInternet,
            boundary_auth: Some(EndpointAuthState::NoStaticAuthEvidenceFound),
            caveat: Some(NO_STATIC_AUTH_CAVEAT.into()),
        },
        svelo_core::DataLineagePath {
            id: "lin-es-decl".into(),
            source_table: "customers".into(),
            fields: vec!["email".into()],
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::Declared,
            hops: vec![
                hop(LineageHopKind::DatastoreTable, "customers"),
                hop(LineageHopKind::ServiceRead, "billing"),
                hop(LineageHopKind::SearchIndexWrite, "customers-idx"),
            ],
            boundary_zone: TrustZone::InternalService,
            boundary_auth: None,
            caveat: None,
        },
    ]
}

fn synthetic_topology() -> ServiceTopology {
    let mut topo = ServiceTopology {
        services: vec![svc("public-api"), svc("billing")],
        dependencies: vec![ServiceDependency {
            from: "public-api".into(),
            to: "billing".into(),
            kind: ServiceDependencyKind::ConfiguredHttp,
            evidence: vec![],
        }],
        ..Default::default()
    };
    topo.datastores.accesses.push(TableAccess {
        service: "billing".into(),
        table: "customers".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![],
    });
    topo.elasticsearch.usages.push(SearchIndexUsage {
        service: "billing".into(),
        index: "customers-idx".into(),
        access: "write".into(),
        evidence: vec![],
    });
    topo.trust_boundaries.zones = vec![
        ServiceTrustZone {
            service: "public-api".into(),
            zone: TrustZone::PublicInternet,
            ..Default::default()
        },
        ServiceTrustZone {
            service: "billing".into(),
            zone: TrustZone::InternalService,
            ..Default::default()
        },
        ServiceTrustZone {
            service: "db".into(),
            zone: TrustZone::Datastore,
            datastore_exposure: Some(DatastoreExposure::Public),
            ..Default::default()
        },
    ];
    topo.trust_boundaries.classifications = vec![
        DataClassification {
            target: "customers".into(),
            target_kind: "table".into(),
            field: Some("email".into()),
            service: Some("billing".into()),
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::CodeAnnotation,
            ..Default::default()
        },
        DataClassification {
            target: "customers".into(),
            target_kind: "table".into(),
            field: Some("iban".into()),
            service: Some("billing".into()),
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::HeuristicCandidate,
            source: ClassificationSource::HeuristicColumnName,
            ..Default::default()
        },
    ];
    topo.trust_boundaries.lineage = synthetic_lineage();
    topo
}

#[test]
fn all_four_boundary_rules_fire_and_suppress_correctly() {
    let mut topo = synthetic_topology();
    let cfg = TrustBoundariesConfig::default();
    let findings = evaluate_boundaries(&topo, &cfg);

    // 1. public_datastore_exposure
    assert!(
        findings
            .iter()
            .any(|f| f.rule == "public_datastore_exposure" && f.severity == "high")
    );
    // 2. public_endpoint_reaches_classified_store_without_auth_evidence
    let ep = findings
        .iter()
        .find(|f| f.rule == "public_endpoint_reaches_classified_store_without_auth_evidence")
        .expect("rule 2 finding");
    assert_eq!(ep.severity, "high");
    assert_eq!(ep.evidence_level, ClassificationEvidenceLevel::Declared);
    assert!(
        ep.caveat
            .as_deref()
            .unwrap_or("")
            .contains(NO_STATIC_AUTH_CAVEAT)
    );

    // 3. classified_data_crosses_service_boundary_uncontracted
    let cross = findings
        .iter()
        .find(|f| f.rule == "classified_data_crosses_service_boundary_uncontracted")
        .expect("rule 3 finding");
    assert_eq!(cross.severity, "medium");

    // 4. classified_table_indexed_in_search_without_policy
    let search = findings
        .iter()
        .find(|f| f.rule == "classified_table_indexed_in_search_without_policy")
        .expect("rule 4 finding");
    assert_eq!(search.severity, "high");

    // Suppress Rule 2 with DeclaredAuth, Rule 3 with active ODCS contract, Rule 4 with search_policy Redacted.
    topo.trust_boundaries.lineage[0].boundary_auth = Some(EndpointAuthState::DeclaredAuth);
    topo.data_contracts.contracts.push(DataContract {
        id: "urn:odcs:customers".into(),
        name: "customers".into(),
        api_version: "v3.1.0".into(),
        status: "active".into(),
        file: "contracts/customers.odcs.yaml".into(),
        line: 1,
        objects: vec![DataContractObject {
            name: "customers".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    topo.trust_boundaries.classifications[0].search_policy = Some(SearchIndexingPolicy::Redacted);
    let after = evaluate_boundaries(&topo, &cfg);
    assert!(
        !after
            .iter()
            .any(|f| f.rule == "public_endpoint_reaches_classified_store_without_auth_evidence")
    );
    assert!(
        !after
            .iter()
            .any(|f| f.rule == "classified_data_crosses_service_boundary_uncontracted")
    );
    assert!(
        !after
            .iter()
            .any(|f| f.rule == "classified_table_indexed_in_search_without_policy")
    );
}

#[test]
fn search_rule_is_suppressed_by_redaction_ingest_pipeline_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("redact_pipeline.json"),
        r#"{"processors":[{"remove":{"field":"email"}}]}"#,
    )
    .unwrap();
    let mut topo = synthetic_topology();
    topo.elasticsearch.artifacts = vec![
        SearchArtifact {
            kind: "index".into(),
            name: Some("customers-idx".into()),
            address: "customers-idx".into(),
            scope: ".".into(),
            patterns: vec![],
            references: vec![SearchReference {
                kind: "ingest_pipeline".into(),
                name: "strip-pii".into(),
            }],
            evidence: vec![],
            origins: vec![],
            detail: None,
            flavor: String::new(),
        },
        SearchArtifact {
            kind: "ingest_pipeline".into(),
            name: Some("strip-pii".into()),
            address: "strip-pii".into(),
            scope: ".".into(),
            patterns: vec![],
            references: vec![],
            evidence: vec![svelo_core::ServiceEvidence {
                file: "redact_pipeline.json".into(),
                pointer: "".into(),
                line: Some(1),
                description: "ingest pipeline".into(),
            }],
            origins: vec![],
            detail: None,
            flavor: String::new(),
        },
    ];
    let findings =
        evaluate_boundaries_in(Some(tmp.path()), &topo, &TrustBoundariesConfig::default());
    assert!(
        !findings
            .iter()
            .any(|f| f.rule == "classified_table_indexed_in_search_without_policy"),
        "redaction pipeline must suppress search rule: {findings:#?}"
    );
}

#[test]
fn read_security_exposes_boundary_findings_even_when_not_scanned_and_never_leaks_secrets() {
    let root = fixture_dir("exposed_stack");
    let report = read_security(&root, &Config::default());
    assert_eq!(report.schema_version, 1);
    assert_eq!(report.status, "not_scanned");
    assert!(
        report
            .boundary_findings
            .iter()
            .any(|f| f.rule == "public_datastore_exposure" && f.severity == "critical"),
        "expected critical public_datastore_exposure (declared PII on public db): {:#?}",
        report.boundary_findings
    );
    assert!(
        report
            .boundary_findings
            .iter()
            .any(|f| f.rule == "public_endpoint_reaches_classified_store_without_auth_evidence"),
        "expected rule 2 finding: {:#?}",
        report.boundary_findings
    );
    assert!(report.trust_summary.is_some());

    // Privacy check: zero dummy secrets/PII values anywhere in SecurityReport JSON.
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("SECRET_CARD_4242"), "PII leaked in JSON");
    assert!(!json.contains("dummy_pw_999"), "password leaked in JSON");

    // Empty project stays byte-identical (omits boundary_findings and trust_summary).
    let empty = tempfile::tempdir().unwrap();
    let empty_report = read_security(empty.path(), &Config::default());
    assert!(empty_report.boundary_findings.is_empty());
    assert!(empty_report.trust_summary.is_none());
    let empty_json = serde_json::to_string(&empty_report).unwrap();
    assert!(!empty_json.contains("boundary_findings"), "{empty_json}");
    assert!(!empty_json.contains("trust_summary"), "{empty_json}");
}

fn empty_report() -> Report {
    Report {
        schema_version: 1,
        summary: Summary {
            nodes: 0,
            edges: 0,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: Default::default(),
        findings: Vec::new(),
        metrics: Default::default(),
        review_kpis: None,
        semantic: None,
    }
}

#[test]
fn opt_in_gate_is_off_by_default_segregates_heuristics_and_respects_baselines() {
    let root = fixture_dir("exposed_stack");
    let empty_graph = svelo_core::GraphBuilder::new().build(String::new());
    let empty_report = empty_report();

    // Default config (`check = false`): zero trust-boundary findings in check_gate.
    let default_findings =
        check_gate_findings_in(&root, &Config::default(), &empty_graph, &empty_report, None);
    assert!(
        !default_findings
            .iter()
            .any(|f| f.id.starts_with("trust-boundary:"))
    );

    // Opt-in `check = true`, `include_heuristic_in_gate = false`: only Declared findings!
    let mut cfg: Config = toml::from_str(
        r#"
[security.trust_boundaries]
check = true
errors = ["public_datastore_exposure"]
include_heuristic_in_gate = false
"#,
    )
    .unwrap();
    let gate = check_gate_findings_in(&root, &cfg, &empty_graph, &empty_report, None);
    assert!(gate.iter().all(|f| f.kind == FindingKind::Convention));
    let ds = gate
        .iter()
        .find(|f| {
            f.id.starts_with("trust-boundary:public_datastore_exposure:")
        })
        .expect("public_datastore_exposure in gate");
    assert_eq!(ds.severity, Severity::Error);
    assert!(
        !gate.iter().any(|f| f.id.contains(":heuristic_candidate:")),
        "heuristic findings must stay out of gate by default: {gate:#?}"
    );

    // Turning `include_heuristic_in_gate = true` brings heuristic findings into gate.
    cfg.security.trust_boundaries.include_heuristic_in_gate = true;
    let topo = analyze_services_with_trust(&root, &cfg).unwrap();
    let gate_with_heur = to_gate_findings(
        &topo.trust_boundaries.findings,
        &cfg.security.trust_boundaries,
    );
    assert!(
        gate_with_heur
            .iter()
            .any(|f| f.id.contains(":heuristic_candidate:")),
        "expected heuristic finding when include_heuristic_in_gate = true: {gate_with_heur:#?}"
    );

    // Baseline suppression works unchanged via `FindingKind::Convention`.
    let mut baseline = Baseline::default();
    baseline.conventions.insert(ds.id.clone());
    let mut remaining = gate.clone();
    apply_convention_baseline(&mut remaining, Some(&baseline));
    assert!(
        !remaining.iter().any(|f| f.id == ds.id),
        "baseline must suppress accepted trust-boundary finding"
    );
}

#[cfg(unix)]
#[test]
fn scan_security_returns_boundary_findings_without_persisting_to_snapshot() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use crate::security::{SNAPSHOT, SecurityScanOptions, scan_security_with};

    let root = tempfile::tempdir().unwrap();
    let runner = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("Cargo.lock"), "lock").unwrap();
    std::fs::write(
        root.path().join("docker-compose.yml"),
        "services:\n  db:\n    image: postgres:16-alpine\n    ports:\n      - \"5432:5432\"\n",
    )
    .unwrap();
    let json = r#"{"SchemaVersion":2,"Trivy":{"Version":"0.76.0"},"CreatedAt":"2026-10-27T12:00:00Z","Results":[{"Target":"Cargo.lock","Type":"cargo","Class":"lang-pkgs","Packages":[{"Name":"demo","Version":"1.0"}],"Vulnerabilities":null}]}"#;
    let script = runner.path().join("fake-trivy");
    let body = format!(
        "#!/bin/sh\nif [ \"$1\" = version ]; then printf '%s' '{{\"Version\":\"0.76.0\"}}'; exit 0; fi\nprintf '%s' '{json}'\n"
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let report = scan_security_with(
        root.path(),
        &Config::default(),
        &SecurityScanOptions::default(),
        &script,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(report.boundary_findings.len(), 1);
    assert!(report.trust_summary.is_some());

    let raw_snapshot = std::fs::read_to_string(root.path().join(SNAPSHOT)).unwrap();
    assert!(
        !raw_snapshot.contains("boundary_findings"),
        "snapshot must never store boundary_findings: {raw_snapshot}"
    );
    assert!(
        !raw_snapshot.contains("trust_summary"),
        "snapshot must never store trust_summary: {raw_snapshot}"
    );
    assert_eq!(read_security(root.path(), &Config::default()), report);
}
