use std::fs;
use std::path::{Path, PathBuf};

use svelo_core::{DatastoreExposure, ServiceTrustZone, TrustZone};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::services::analyze_services;

fn fixture_dir(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/trust-boundaries/02")
        .join(rel)
}

fn zone_for<'a>(zones: &'a [ServiceTrustZone], suffix: &str) -> &'a ServiceTrustZone {
    zones
        .iter()
        .find(|z| z.service.ends_with(suffix))
        .unwrap_or_else(|| panic!("missing trust zone for `{suffix}` in {zones:#?}"))
}

#[test]
fn compose_trust_zones_and_datastore_exposures_and_lookalikes() {
    let report = analyze_services(&fixture_dir("compose")).unwrap();
    assert!(report.complete, "{:?}", report.diagnostics);
    let zones = &report.trust_boundaries.zones;

    assert_eq!(zone_for(zones, "::edge").zone, TrustZone::EdgeDmz);
    assert_eq!(zone_for(zones, "::bridge").zone, TrustZone::EdgeDmz);
    // Lookalike: service named `api-gateway` without proxy image or internal-network bridge is NOT edge_dmz!
    assert_eq!(
        zone_for(zones, "::api-gateway").zone,
        TrustZone::PublicInternet
    );
    assert_eq!(
        zone_for(zones, "::local-api").zone,
        TrustZone::InternalService
    );
    assert_eq!(zone_for(zones, "::worker").zone, TrustZone::InternalService);

    let pub_db = zone_for(zones, "::public-db");
    assert_eq!(pub_db.zone, TrustZone::Datastore);
    assert_eq!(pub_db.datastore_exposure, Some(DatastoreExposure::Public));

    let loop_db = zone_for(zones, "::loopback-db");
    assert_eq!(loop_db.zone, TrustZone::Datastore);
    assert_eq!(
        loop_db.datastore_exposure,
        Some(DatastoreExposure::Loopback)
    );

    // Lookalike: `expose: ["5432"]` is container-internal, never public.
    let int_db = zone_for(zones, "::internal-db");
    assert_eq!(int_db.zone, TrustZone::Datastore);
    assert_eq!(int_db.datastore_exposure, Some(DatastoreExposure::Internal));

    assert_eq!(report.trust_boundaries.summary.public_datastores, 1);
}

#[test]
fn kubernetes_ingress_httproute_lb_clusterip_netpol_and_datastore() {
    let report = analyze_services(&fixture_dir("k8s")).unwrap();
    assert!(report.complete, "{:?}", report.diagnostics);
    let zones = &report.trust_boundaries.zones;

    assert_eq!(zone_for(zones, ":web").zone, TrustZone::PublicInternet);
    assert_eq!(zone_for(zones, ":edge-proxy").zone, TrustZone::EdgeDmz);
    assert_eq!(
        zone_for(zones, ":public-lb").zone,
        TrustZone::PublicInternet
    );
    assert_eq!(
        zone_for(zones, ":internal-lb").zone,
        TrustZone::InternalService
    );
    let backend = zone_for(zones, ":backend");
    assert_eq!(backend.zone, TrustZone::InternalService);
    assert!(
        backend
            .evidence
            .iter()
            .any(|e| e.description.contains("NetworkPolicy")),
        "{:?}",
        backend.evidence
    );

    let pg = zone_for(zones, ":public-pg");
    assert_eq!(pg.zone, TrustZone::Datastore);
    assert_eq!(pg.datastore_exposure, Some(DatastoreExposure::Public));
}

#[test]
fn terraform_workloads_managed_datastores_sg_and_wrapped_line_evidence() {
    let report = analyze_services(&fixture_dir("terraform")).unwrap();
    assert!(report.complete, "{:?}", report.diagnostics);
    let zones = &report.trust_boundaries.zones;

    let customers = zone_for(zones, "aws_db_instance.customers");
    assert_eq!(customers.zone, TrustZone::Datastore);
    assert_eq!(
        customers.datastore_exposure,
        Some(DatastoreExposure::Public)
    );
    // Wrapped `publicly_accessible =\n  true`: line must come from the declaring key on line 3.
    assert!(
        customers.evidence.iter().any(|e| e.line == Some(3)),
        "expected line 3 for wrapped publicly_accessible, got {:?}",
        customers.evidence
    );

    let private_db = zone_for(zones, "aws_db_instance.private_db");
    assert_eq!(private_db.zone, TrustZone::Datastore);
    assert_eq!(
        private_db.datastore_exposure,
        Some(DatastoreExposure::Internal)
    );

    let gcp = zone_for(zones, "google_sql_database_instance.gcp_public");
    assert_eq!(gcp.zone, TrustZone::Datastore);
    assert_eq!(gcp.datastore_exposure, Some(DatastoreExposure::Public));

    let az = zone_for(zones, "azurerm_postgresql_flexible_server.az_public");
    assert_eq!(az.zone, TrustZone::Datastore);
    assert_eq!(az.datastore_exposure, Some(DatastoreExposure::Public));

    let sg_db = zone_for(zones, "aws_db_instance.sg_exposed_db");
    assert_eq!(sg_db.zone, TrustZone::Datastore);
    assert_eq!(sg_db.datastore_exposure, Some(DatastoreExposure::Public));

    assert_eq!(
        zone_for(zones, "azurerm_container_app.portal").zone,
        TrustZone::PublicInternet
    );
    assert_eq!(
        zone_for(zones, "google_cloud_run_v2_service.public_run").zone,
        TrustZone::PublicInternet
    );
    assert_eq!(
        zone_for(zones, "aws_ecs_service.orders").zone,
        TrustZone::PublicInternet
    );
    assert_eq!(
        zone_for(zones, "aws_lambda_function.fn_pub").zone,
        TrustZone::PublicInternet
    );
}

#[test]
fn unread_forms_produce_unknown_and_diagnostics() {
    for case in [
        "unread/compose_host_network",
        "unread/compose_interpolated_port",
        "unread/k8s_interpolated_ingress",
        "unread/terraform_var_exposure",
    ] {
        let report = analyze_services(&fixture_dir(case)).unwrap();
        assert!(
            !report.complete,
            "{case}: expected complete = false on unread exposure form"
        );
        assert!(
            !report.trust_boundaries.diagnostics.is_empty(),
            "{case}: expected trust_boundaries diagnostic"
        );
        assert!(
            report.trust_boundaries.zones.iter().any(|z| {
                z.zone == TrustZone::Unknown
                    || z.datastore_exposure == Some(DatastoreExposure::Unknown)
            }),
            "{case}: expected Unknown zone/exposure, got {:?}",
            report.trust_boundaries.zones
        );
    }
}

#[test]
fn service_without_deployment_manifest_is_unknown_never_internal() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("services/billing");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("package.json"),
        r#"{"name":"billing","scripts":{"start":"node index.js"}}"#,
    )
    .unwrap();
    fs::write(app.join("index.js"), "console.log('hi');\n").unwrap();
    let report = analyze_services(tmp.path()).unwrap();
    assert!(!report.services.is_empty());
    for z in &report.trust_boundaries.zones {
        assert_eq!(
            z.zone,
            TrustZone::Unknown,
            "service without deployment manifest must be Unknown: {z:?}"
        );
    }
}

#[test]
fn service_shop_example_keeps_existing_counts_and_is_complete() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/service-shop");
    let report = analyze_services(&root).unwrap();
    assert_eq!(report.services.len(), 14);
    assert!(report.complete, "{:?}", report.diagnostics);
    assert!(report.diagnostics.is_empty());
    assert!(!report.trust_boundaries.zones.is_empty());
    assert_eq!(report.trust_boundaries.summary.public_datastores, 0);
}

#[test]
fn trust_boundary_extraction_scales_linearly_with_compose_size() {
    let build_fixture = |count: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut yaml = String::from("services:\n");
        for i in 0..count {
            yaml.push_str(&format!(
                "  svc-{i}:\n    image: myorg/svc:1.0\n    ports:\n      - \"127.0.0.1:{}:8080\"\n",
                10000 + i
            ));
        }
        fs::write(dir.path().join("docker-compose.yml"), yaml).unwrap();
        dir
    };
    let small_dir = build_fixture(20);
    let large_dir = build_fixture(80);
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_services(small_dir.path()).unwrap();
            assert_eq!(r.trust_boundaries.zones.len(), 20);
        },
        || {
            let r = analyze_services(large_dir.path()).unwrap();
            assert_eq!(r.trust_boundaries.zones.len(), 80);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    // 4x input should scale roughly linearly (well below 12x quadratic threshold).
    assert!(
        ratio < 12.0,
        "expected linear scaling, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}
