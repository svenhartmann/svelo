use std::path::{Path, PathBuf};

use svelo_core::{
    AccessMode, AccessState, ClassificationEvidenceLevel, ClassificationSource, Condition, Config,
    DataClassification, DataSensitivity, DiagnosticSeverity, EndpointAccess, EndpointAuthState,
    LineageHopKind, NO_STATIC_AUTH_CAVEAT, SearchIndexUsage, Service, ServiceDependency,
    ServiceDependencyKind, ServiceTopology, ServiceTrustZone, TableAccess, TrustZone, UiFlow,
    UiFlowDiagnostic,
};

use crate::security_boundaries::analyze_services_with_trust;
use crate::trust_lineage::augment_trust_lineage;

fn fixture_dir(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/trust-boundaries/04")
        .join(rel)
}

#[test]
fn end_to_end_analyze_services_with_trust_correlates_uiflow_and_derives_multi_hop_lineage() {
    let root = fixture_dir("lineage_shop");
    let topo = analyze_services_with_trust(&root, &Config::default()).unwrap();

    // 1. Endpoint auth correlation via UiFlow (no duplicate auth parser).
    let eps = &topo.trust_boundaries.endpoints;
    let admin = eps
        .iter()
        .find(|e| e.path == "/admin/customers")
        .expect("admin endpoint correlated");
    assert_eq!(admin.state, EndpointAuthState::DeclaredAuth);
    assert!(admin.condition.as_deref().unwrap_or("").contains("ADMIN"));
    assert!(admin.caveat.is_none());

    let health = eps
        .iter()
        .find(|e| e.path == "/health")
        .expect("health endpoint correlated");
    assert_eq!(health.state, EndpointAuthState::ExplicitlyOpen);

    let gw_customers = eps
        .iter()
        .find(|e| e.path == "/api/customers")
        .expect("gateway customers endpoint correlated");
    assert_eq!(
        gw_customers.state,
        EndpointAuthState::NoStaticAuthEvidenceFound
    );
    assert_eq!(gw_customers.caveat.as_deref(), Some(NO_STATIC_AUTH_CAVEAT));

    // 2. Multi-hop lineage: customers -> billing-service -> edge-gateway (EdgeDmz).
    let declared_edge = topo.trust_boundaries.lineage.iter().find(|p| {
        p.source_table == "customers"
            && p.evidence_level == ClassificationEvidenceLevel::Declared
            && p.boundary_zone == TrustZone::EdgeDmz
            && p.hops.iter().any(|h| h.node.ends_with("::billing-service"))
            && p.hops.iter().any(|h| h.node.ends_with("::edge-gateway"))
    });
    let declared_edge = declared_edge.unwrap_or_else(|| {
        panic!(
            "expected Declared multi-hop lineage to edge-gateway in {:#?}",
            topo.trust_boundaries.lineage
        )
    });
    assert_eq!(declared_edge.fields, ["email"]);
    assert_eq!(declared_edge.classification, DataSensitivity::Pii);

    // 3. Declared (`email`) and HeuristicCandidate (`iban`) are NEVER mixed.
    let heuristic_edge = topo.trust_boundaries.lineage.iter().find(|p| {
        p.source_table == "customers"
            && p.evidence_level == ClassificationEvidenceLevel::HeuristicCandidate
            && p.boundary_zone == TrustZone::EdgeDmz
    });
    let heuristic_edge = heuristic_edge.expect("separate heuristic lineage path");
    assert_eq!(heuristic_edge.fields, ["iban"]);
    assert!(!declared_edge.fields.contains(&"iban".to_string()));
}

#[test]
fn lineage_includes_parallel_elasticsearch_write_branch_and_incomplete_auth_state() {
    let mut topo = ServiceTopology {
        services: vec![
            Service {
                id: "billing".into(),
                name: "billing".into(),
                compose_file: "compose.yml".into(),
                build_context: Some("billing".into()),
                networks: vec![],
                profiles: vec![],
                project: None,
            },
            Service {
                id: "edge-gateway".into(),
                name: "edge-gateway".into(),
                compose_file: "compose.yml".into(),
                build_context: Some("edge-gateway".into()),
                networks: vec![],
                profiles: vec![],
                project: None,
            },
        ],
        dependencies: vec![ServiceDependency {
            from: "edge-gateway".into(),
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
        index: "customers-search".into(),
        access: "write".into(),
        evidence: vec![],
    });
    topo.trust_boundaries.zones = vec![
        ServiceTrustZone {
            service: "billing".into(),
            zone: TrustZone::InternalService,
            ..Default::default()
        },
        ServiceTrustZone {
            service: "edge-gateway".into(),
            zone: TrustZone::EdgeDmz,
            ..Default::default()
        },
    ];
    topo.trust_boundaries
        .classifications
        .push(DataClassification {
            target: "customers".into(),
            target_kind: "table".into(),
            field: Some("email".into()),
            service: Some("billing".into()),
            classification: DataSensitivity::Pii,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::OdcsContract,
            ..Default::default()
        });

    let flow = UiFlow {
        endpoints: vec![
            EndpointAccess {
                method: "GET".into(),
                path: "/customers".into(),
                access: AccessState::Undeclared,
                application: None,
                file: "edge-gateway/src/Api.java".into(),
                line: 10,
                source: "spring".into(),
                handler: None,
                sends: vec![],
            },
            EndpointAccess {
                method: "POST".into(),
                path: "/billing/sync".into(),
                access: AccessState::Protected(Condition::Unknown("dynamic".into())),
                application: None,
                file: "billing/src/Sync.java".into(),
                line: 15,
                source: "spring".into(),
                handler: None,
                sends: vec![],
            },
        ],
        diagnostics: vec![UiFlowDiagnostic {
            file: "billing/src/Sync.java".into(),
            line: 15,
            message: "Dynamic guard".into(),
            severity: DiagnosticSeverity::Gap,
        }],
        ..Default::default()
    };

    augment_trust_lineage(&mut topo, &flow);

    // Incomplete auth state from Condition::Unknown / Gap diagnostic.
    let sync = topo
        .trust_boundaries
        .endpoints
        .iter()
        .find(|e| e.path == "/billing/sync")
        .unwrap();
    assert_eq!(sync.state, EndpointAuthState::Incomplete);

    // Parallel ES search index write branch exists alongside edge-gateway branch.
    assert!(topo.trust_boundaries.lineage.iter().any(|p| {
        p.hops
            .iter()
            .any(|h| h.kind == LineageHopKind::SearchIndexWrite && h.node == "customers-search")
    }));
    assert!(topo.trust_boundaries.lineage.iter().any(|p| {
        p.boundary_zone == TrustZone::EdgeDmz
            && p.boundary_auth == Some(EndpointAuthState::NoStaticAuthEvidenceFound)
            && p.hops.iter().any(|h| h.node == "edge-gateway")
    }));
}

#[test]
fn service_cycle_terminates_deterministically() {
    let mut topo = ServiceTopology {
        services: vec![
            Service {
                id: "svc-a".into(),
                name: "svc-a".into(),
                compose_file: "compose.yml".into(),
                build_context: None,
                networks: vec![],
                profiles: vec![],
                project: None,
            },
            Service {
                id: "svc-b".into(),
                name: "svc-b".into(),
                compose_file: "compose.yml".into(),
                build_context: None,
                networks: vec![],
                profiles: vec![],
                project: None,
            },
        ],
        dependencies: vec![
            ServiceDependency {
                from: "svc-a".into(),
                to: "svc-b".into(),
                kind: ServiceDependencyKind::ConfiguredHttp,
                evidence: vec![],
            },
            ServiceDependency {
                from: "svc-b".into(),
                to: "svc-a".into(),
                kind: ServiceDependencyKind::ConfiguredHttp,
                evidence: vec![],
            },
        ],
        ..Default::default()
    };
    topo.datastores.accesses.push(TableAccess {
        service: "svc-a".into(),
        table: "secrets_tbl".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![],
    });
    topo.trust_boundaries.zones = vec![
        ServiceTrustZone {
            service: "svc-a".into(),
            zone: TrustZone::InternalService,
            ..Default::default()
        },
        ServiceTrustZone {
            service: "svc-b".into(),
            zone: TrustZone::PublicInternet,
            ..Default::default()
        },
    ];
    topo.trust_boundaries
        .classifications
        .push(DataClassification {
            target: "secrets_tbl".into(),
            target_kind: "table".into(),
            field: Some("ssn".into()),
            service: Some("svc-a".into()),
            classification: DataSensitivity::Restricted,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::Config,
            ..Default::default()
        });

    augment_trust_lineage(&mut topo, &UiFlow::default());
    assert!(!topo.trust_boundaries.lineage.is_empty());
    // Every path must visit each service at most once (acyclic).
    for path in &topo.trust_boundaries.lineage {
        let svc_hops: Vec<&str> = path
            .hops
            .iter()
            .filter(|h| {
                matches!(
                    h.kind,
                    LineageHopKind::ServiceRead
                        | LineageHopKind::ServiceWrite
                        | LineageHopKind::ServiceDependency
                )
            })
            .map(|h| h.node.as_str())
            .collect();
        let unique: std::collections::BTreeSet<&str> = svc_hops.iter().copied().collect();
        assert_eq!(svc_hops.len(), unique.len(), "cycle leaked into {path:#?}");
    }
}

#[test]
fn unread_orphan_endpoint_without_service_emits_diagnostic() {
    let root = fixture_dir("unread/orphan_endpoint");
    let topo = analyze_services_with_trust(&root, &Config::default()).unwrap();
    assert!(
        topo.trust_boundaries.diagnostics.iter().any(|d| d
            .message
            .contains("could not be uniquely attributed to a service")),
        "expected diagnostic for orphan endpoint, got {:?}",
        topo.trust_boundaries.diagnostics
    );
}

#[test]
fn single_app_web_repo_without_services_keeps_trust_boundaries_empty() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("UsersController.java"),
        "@RestController\npublic class UsersController {\n  @GetMapping(\"/api/users\")\n  public String list() { return \"ok\"; }\n}\n",
    )
    .unwrap();
    let topo = analyze_services_with_trust(dir.path(), &Config::default()).unwrap();
    assert!(
        topo.trust_boundaries.is_empty(),
        "single-app web repo without services/routes/trust data must keep trust_boundaries empty, got {:?}",
        topo.trust_boundaries
    );
}
