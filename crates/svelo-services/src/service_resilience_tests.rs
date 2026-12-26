use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use svelo_core::{
    AccessMode, Excludes, QualitySubAttribute, ServiceDependency, ServiceDependencyKind,
    ServiceEvidence, ServiceTopology, Severity, SharedDatastore, SharedDatastoreScope,
    SharedTableWriters, TableAccess,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::service_resilience::{
    MAX_FINDINGS, ResilienceFinding, ResilienceReport, analyze_resilience,
};

const SINGLE_REPLICA_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: orders
spec:
  replicas: 1 # temporary override
  template:
    spec:
      containers:
        - name: orders
          image: example/orders:1.2.0
          readinessProbe:
            httpGet: { path: /ready, port: 8080 }
          livenessProbe:
            httpGet: { path: /live, port: 8080 }
          resources:
            limits: { cpu: "500m", memory: "256Mi" }
---
apiVersion: apps/v1
kind: StatefulSet
metadata:
  name: ledger
spec:
  replicas: 1
  template:
    spec:
      containers:
        - name: ledger
          image: example/ledger:1.0.0
          readinessProbe:
            httpGet: { path: /ready, port: 8080 }
          resources:
            limits: { memory: "512Mi" }
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: omitted-replicas
spec:
  template:
    spec:
      containers:
        - name: worker
          image: example/worker:1.0.0
          livenessProbe:
            httpGet: { path: /live, port: 8080 }
          resources:
            limits: { cpu: "250m" }
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: lookalike
data:
  replicas: "1"
"#;

const PROBES_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: checkout
spec:
  replicas: 3
  template:
    spec:
      containers:
        - name: no-probes
          image: example/checkout:2.0.0
          resources:
            limits: { cpu: "500m", memory: "256Mi" }
        - name: only-readiness
          image: example/sidecar:1.0.0
          readinessProbe:
            httpGet: { path: /ready, port: 8081 }
          resources:
            limits: { cpu: "200m" }
        - name: only-liveness
          image: example/agent:1.0.0
          livenessProbe:
            httpGet: { path: /health, port: 8082 }
          resources:
            limits: { memory: "128Mi" }
"#;

const LIMITS_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: payments
spec:
  replicas: 3
  template:
    spec:
      containers:
        - name: no-resources
          image: example/payments:1.0.0
          readinessProbe:
            httpGet: { path: /ready, port: 8080 }
        - name: requests-only
          image: example/helper:1.0.0
          livenessProbe:
            httpGet: { path: /live, port: 8081 }
          resources:
            requests:
              cpu: "100m"
              memory: "128Mi"
        - name: cpu-limit-only
          image: example/cpu-capped:1.0.0
          readinessProbe:
            httpGet: { path: /ready, port: 8082 }
          resources:
            limits:
              cpu: "500m"
        - name: memory-limit-only
          image: example/mem-capped:1.0.0
          livenessProbe:
            httpGet: { path: /live, port: 8083 }
          resources:
            limits:
              memory: "256Mi"
"#;

const CLEAN_DEPLOY_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: clean-api
spec:
  replicas: 3
  template:
    spec:
      containers:
        - name: api
          image: example/api:3.1.4
          readinessProbe:
            httpGet: { path: /ready, port: 8080 }
          livenessProbe:
            httpGet: { path: /live, port: 8080 }
          resources:
            limits:
              cpu: "500m"
              memory: "512Mi"
"#;

const VULNERABLE_DEPLOY_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: bad-service
spec:
  replicas: 1
  template:
    spec:
      containers:
        - name: app
          image: example/bad:1.0.0
"#;

fn empty_excludes() -> Excludes {
    Excludes::new(&[]).expect("empty excludes")
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write fixture");
}

fn sync_dep(from: &str, to: &str, kind: ServiceDependencyKind) -> ServiceDependency {
    ServiceDependency {
        from: from.to_string(),
        to: to.to_string(),
        kind,
        evidence: vec![ServiceEvidence {
            file: format!("services/{from}/client.rs"),
            pointer: format!("/calls/{to}"),
            line: Some(12),
            description: "static service call".to_string(),
        }],
    }
}

fn shared_store(
    datastore: &str,
    table: &str,
    services: &[&str],
    writers: &[&str],
) -> SharedDatastore {
    SharedDatastore {
        datastore: datastore.to_string(),
        scope: SharedDatastoreScope::Table,
        database: Some(datastore.to_string()),
        services: services.iter().map(|s| (*s).to_string()).collect(),
        tables: vec![table.to_string()],
        disjoint_tables: false,
        writers: if writers.is_empty() {
            vec![]
        } else {
            vec![SharedTableWriters {
                table: table.to_string(),
                services: writers.iter().map(|s| (*s).to_string()).collect(),
            }]
        },
        contracts: vec![],
    }
}

fn assert_valid_finding(finding: &ResilienceFinding, expected_rule: &str) {
    let _: Severity = finding.severity;
    assert!(!finding.id.is_empty(), "empty id: {finding:?}");
    assert_eq!(finding.rule, expected_rule, "rule mismatch: {finding:?}");
    assert!(
        !finding.service_or_file.is_empty(),
        "empty service_or_file: {finding:?}"
    );
    assert!(!finding.message.is_empty(), "empty message: {finding:?}");
    assert!(
        matches!(
            finding.sub_attribute,
            QualitySubAttribute::Availability | QualitySubAttribute::FaultTolerance
        ),
        "unexpected sub_attribute: {finding:?}"
    );
}

#[test]
fn k8s_single_replica_detected_for_deployment_and_statefulset() {
    let _: fn(&Path, &ServiceTopology, &Excludes) -> ResilienceReport =
        crate::service_resilience::analyze_resilience;
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(dir.path(), "k8s/workloads.yaml", SINGLE_REPLICA_YAML);

    let report = analyze_resilience(dir.path(), &ServiceTopology::default(), &empty_excludes());
    let single: Vec<&ResilienceFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "resilience-single-replica")
        .collect();
    assert_eq!(
        single.len(),
        2,
        "expected 2 single-replica findings: {report:?}"
    );
    for finding in &single {
        assert_valid_finding(finding, "resilience-single-replica");
    }
    let combined: String = single
        .iter()
        .map(|f| format!("{} {} {}", f.id, f.service_or_file, f.message))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined.contains("orders"), "{combined}");
    assert!(combined.contains("ledger"), "{combined}");
    assert!(!combined.contains("omitted-replicas"), "{combined}");
    assert!(!combined.contains("lookalike"), "{combined}");
}

#[test]
fn k8s_missing_probes_requires_both_readiness_and_liveness_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(dir.path(), "k8s/probes.yaml", PROBES_YAML);

    let report = analyze_resilience(dir.path(), &ServiceTopology::default(), &empty_excludes());
    let missing: Vec<&ResilienceFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "resilience-missing-probes")
        .collect();
    assert_eq!(
        missing.len(),
        1,
        "expected 1 missing-probes finding: {report:?}"
    );
    assert_valid_finding(missing[0], "resilience-missing-probes");
    let detail = format!(
        "{} {} {}",
        missing[0].id, missing[0].service_or_file, missing[0].message
    );
    assert!(detail.contains("no-probes"), "{detail}");
    assert!(!detail.contains("only-readiness"), "{detail}");
    assert!(!detail.contains("only-liveness"), "{detail}");
}

#[test]
fn k8s_missing_resource_limits_detected_for_missing_or_requests_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(dir.path(), "k8s/limits.yaml", LIMITS_YAML);

    let report = analyze_resilience(dir.path(), &ServiceTopology::default(), &empty_excludes());
    let missing: Vec<&ResilienceFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "resilience-missing-resource-limits")
        .collect();
    assert_eq!(
        missing.len(),
        2,
        "expected 2 missing-limits findings: {report:?}"
    );
    for finding in &missing {
        assert_valid_finding(finding, "resilience-missing-resource-limits");
    }
    let combined: String = missing
        .iter()
        .map(|f| format!("{} {} {}", f.id, f.service_or_file, f.message))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined.contains("no-resources"), "{combined}");
    assert!(combined.contains("requests-only"), "{combined}");
    assert!(!combined.contains("cpu-limit-only"), "{combined}");
    assert!(!combined.contains("memory-limit-only"), "{combined}");
}

#[test]
fn clean_k8s_deployment_and_excluded_paths_produce_zero_findings() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(dir.path(), "k8s/clean-api.yaml", CLEAN_DEPLOY_YAML);
    write_file(dir.path(), "vendor/bad-deploy.yaml", VULNERABLE_DEPLOY_YAML);

    let excludes = Excludes::new(&["vendor/**".to_string()]).expect("valid exclude");
    let report = analyze_resilience(dir.path(), &ServiceTopology::default(), &excludes);
    assert!(
        report.findings.is_empty(),
        "expected 0 findings: {report:?}"
    );
    assert_eq!(report.truncated_findings, 0);
}

#[test]
fn cascading_sync_chain_detected_for_http_and_grpc_and_ignores_async_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut topology = ServiceTopology::default();
    topology.dependencies = vec![
        sync_dep("gateway", "orders", ServiceDependencyKind::HttpCall),
        sync_dep("orders", "inventory", ServiceDependencyKind::GrpcCall),
        sync_dep("inventory", "warehouse", ServiceDependencyKind::HttpCall),
        sync_dep("frontend", "auth", ServiceDependencyKind::HttpCall),
        sync_dep("ingest", "worker-a", ServiceDependencyKind::Event),
        sync_dep("worker-a", "worker-b", ServiceDependencyKind::Event),
        sync_dep("worker-b", "worker-c", ServiceDependencyKind::Event),
        sync_dep("worker-c", "sink", ServiceDependencyKind::Event),
        sync_dep("edge", "api", ServiceDependencyKind::HttpCall),
        sync_dep("api", "consumer", ServiceDependencyKind::Event),
        sync_dep("consumer", "billing", ServiceDependencyKind::GrpcCall),
    ];

    let report = analyze_resilience(dir.path(), &topology, &empty_excludes());
    let chains: Vec<&ResilienceFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "resilience-cascading-sync-chain")
        .collect();
    assert!(
        !chains.is_empty(),
        "expected sync chain finding: {report:?}"
    );
    for finding in &chains {
        assert_valid_finding(finding, "resilience-cascading-sync-chain");
        assert!(
            !finding.message.contains("worker-a") && !finding.service_or_file.contains("ingest"),
            "async event chain must not trigger: {finding:?}"
        );
        assert!(
            !finding.service_or_file.contains("frontend"),
            "short sync call must not trigger: {finding:?}"
        );
    }
}

#[test]
fn cyclic_sync_topology_terminates_without_infinite_loop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut topology = ServiceTopology::default();
    topology.dependencies = vec![
        sync_dep("svc-a", "svc-b", ServiceDependencyKind::HttpCall),
        sync_dep("svc-b", "svc-c", ServiceDependencyKind::GrpcCall),
        sync_dep("svc-c", "svc-d", ServiceDependencyKind::HttpCall),
        sync_dep("svc-d", "svc-a", ServiceDependencyKind::HttpCall),
        sync_dep("svc-x", "svc-y", ServiceDependencyKind::GrpcCall),
        sync_dep("svc-y", "svc-x", ServiceDependencyKind::GrpcCall),
        sync_dep("svc-y", "svc-z1", ServiceDependencyKind::HttpCall),
        sync_dep("svc-z1", "svc-z2", ServiceDependencyKind::HttpCall),
        sync_dep("svc-z2", "svc-z3", ServiceDependencyKind::HttpCall),
    ];

    let report = analyze_resilience(dir.path(), &topology, &empty_excludes());
    let chains: Vec<&ResilienceFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "resilience-cascading-sync-chain")
        .collect();
    assert!(
        !chains.is_empty(),
        "expected chain finding in cyclic graph: {report:?}"
    );
    let unique_ids: BTreeSet<&str> = chains.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        unique_ids.len(),
        chains.len(),
        "duplicate finding ids: {chains:?}"
    );
    for finding in &chains {
        assert_valid_finding(finding, "resilience-cascading-sync-chain");
    }
}

#[test]
fn shared_fate_datastore_requires_at_least_two_writing_services() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut topology = ServiceTopology::default();
    topology.datastores.shared = vec![
        shared_store(
            "orders-db",
            "invoices",
            &["billing", "orders"],
            &["billing", "orders"],
        ),
        shared_store("catalog-db", "products", &["catalog", "search"], &[]),
        shared_store("audit-db", "events", &["orders", "reporting"], &["orders"]),
    ];
    topology.datastores.accesses = [
        ("orders", "invoices", AccessMode::Write),
        ("billing", "invoices", AccessMode::Write),
        ("catalog", "products", AccessMode::Read),
        ("search", "products", AccessMode::Read),
    ]
    .into_iter()
    .map(|(service, table, mode)| TableAccess {
        service: service.to_string(),
        table: table.to_string(),
        schema: None,
        mode,
        evidence: vec![],
    })
    .collect();

    let report = analyze_resilience(dir.path(), &topology, &empty_excludes());
    let shared: Vec<&ResilienceFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "resilience-shared-fate-datastore")
        .collect();
    assert_eq!(
        shared.len(),
        1,
        "expected 1 shared-fate finding: {report:?}"
    );
    assert_valid_finding(shared[0], "resilience-shared-fate-datastore");
    let detail = format!(
        "{} {} {}",
        shared[0].id, shared[0].service_or_file, shared[0].message
    );
    assert!(detail.contains("orders-db"), "{detail}");
    assert!(!detail.contains("catalog-db"), "{detail}");
    assert!(!detail.contains("audit-db"), "{detail}");
}

#[cfg(unix)]
#[test]
fn symlink_manifest_is_refused_and_diagnosed() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("root tempdir");
    let outside = tempfile::tempdir().expect("outside tempdir");
    let external = outside.path().join("external-deploy.yaml");
    fs::write(&external, VULNERABLE_DEPLOY_YAML).expect("write external manifest");
    fs::create_dir_all(root.path().join("k8s")).expect("create k8s dir");
    symlink(&external, root.path().join("k8s/escape.yaml")).expect("create file symlink");
    symlink(outside.path(), root.path().join("k8s-link")).expect("create dir symlink");

    let report = analyze_resilience(root.path(), &ServiceTopology::default(), &empty_excludes());
    assert!(
        report.findings.is_empty(),
        "symlinked manifest must never produce findings: {report:?}"
    );
    assert!(
        !report.diagnostics.is_empty(),
        "refused symlink must emit a diagnostic, not a silent skip: {report:?}"
    );
}

#[test]
fn oversized_and_deep_flow_yaml_manifests_are_guarded_with_diagnostics() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut oversized = String::from(
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: huge\nspec:\n  replicas: 1\n",
    );
    oversized.push_str(&"# padding line for size guard\n".repeat(40_000));
    write_file(dir.path(), "k8s/oversized.yaml", &oversized);

    let flow_bomb = format!("{}{}\n", "[".repeat(12_000), "]".repeat(12_000));
    write_file(dir.path(), "k8s/flow-bomb.yaml", &flow_bomb);
    write_file(
        dir.path(),
        "k8s/valid.yaml",
        &CLEAN_DEPLOY_YAML.replace("replicas: 3", "replicas: 1"),
    );

    let report = analyze_resilience(dir.path(), &ServiceTopology::default(), &empty_excludes());
    assert_eq!(
        report.findings.len(),
        1,
        "only valid manifest should produce finding: {report:?}"
    );
    assert_valid_finding(&report.findings[0], "resilience-single-replica");
    assert!(
        report.diagnostics.len() >= 2,
        "expected diagnostics for both oversized and flow-limited manifests: {:?}",
        report.diagnostics
    );
}

#[test]
fn findings_are_deterministically_sorted_and_capped_with_overflow_notice() {
    assert!(
        MAX_FINDINGS > 0 && MAX_FINDINGS <= 5_000,
        "unexpected MAX_FINDINGS={MAX_FINDINGS}"
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let containers_per_file = 20usize;
    let findings_per_file = 1 + 2 * containers_per_file;
    let num_files = (MAX_FINDINGS / findings_per_file) + 2;
    let expected_total = num_files * findings_per_file;

    for idx in 0..num_files {
        let mut yaml = format!(
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: deploy-{idx:03}\nspec:\n  replicas: 1\n  template:\n    spec:\n      containers:\n"
        );
        for c in 0..containers_per_file {
            yaml.push_str(&format!(
                "        - name: c-{c:02}\n          image: app:1.0\n"
            ));
        }
        write_file(dir.path(), &format!("k8s/d-{idx:03}.yaml"), &yaml);
    }

    let first = analyze_resilience(dir.path(), &ServiceTopology::default(), &empty_excludes());
    let second = analyze_resilience(dir.path(), &ServiceTopology::default(), &empty_excludes());
    assert_eq!(first, second, "results must be deterministic across runs");
    assert_eq!(first.findings.len(), MAX_FINDINGS);
    assert_eq!(first.truncated_findings, expected_total - MAX_FINDINGS);
    let unique_ids: BTreeSet<&str> = first.findings.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        unique_ids.len(),
        first.findings.len(),
        "finding ids must be unique"
    );
    let truncated_str = first.truncated_findings.to_string();
    assert!(
        first.diagnostics.iter().any(|d| d.contains(&truncated_str)),
        "expected overflow notice containing `{truncated_str}` in {:?}",
        first.diagnostics
    );
}

#[test]
fn scales_linearly_with_manifests_and_containers() {
    let build = |manifests: usize, containers: usize| {
        let dir = tempfile::tempdir().expect("tempdir");
        for m in 0..manifests {
            let mut yaml = format!(
                "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: svc-{m:03}\nspec:\n  replicas: 3\n  template:\n    spec:\n      containers:\n"
            );
            for c in 0..containers {
                let limits = if c == 0 {
                    ""
                } else {
                    "          resources:\n            limits: { cpu: \"200m\" }\n"
                };
                yaml.push_str(&format!(
                    "        - name: c-{c:02}\n          image: app:1.0\n          readinessProbe:\n            httpGet: {{ path: /ready, port: 8080 }}\n{limits}"
                ));
            }
            write_file(dir.path(), &format!("k8s/m-{m:03}.yaml"), &yaml);
        }
        dir
    };

    let small_dir = build(8, 4);
    let large_dir = build(16, 8);
    let excludes = empty_excludes();
    let topo = ServiceTopology::default();
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_resilience(small_dir.path(), &topo, &excludes);
            assert_eq!(r.findings.len(), 8);
        },
        || {
            let r = analyze_resilience(large_dir.path(), &topo, &excludes);
            assert_eq!(r.findings.len(), 16);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 10.0,
        "4x manifests*containers should scale linearly, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}

#[test]
fn scales_linearly_with_topology_graph_nodes() {
    let build_topo = |chain_len: usize, cycles: usize| {
        let mut topo = ServiceTopology::default();
        for i in 0..chain_len {
            topo.dependencies.push(sync_dep(
                &format!("chain-{i}"),
                &format!("chain-{}", i + 1),
                ServiceDependencyKind::HttpCall,
            ));
        }
        for c in 0..cycles {
            let a = format!("cyc-{c}-a");
            let b = format!("cyc-{c}-b");
            topo.dependencies
                .push(sync_dep(&a, &b, ServiceDependencyKind::GrpcCall));
            topo.dependencies
                .push(sync_dep(&b, &a, ServiceDependencyKind::GrpcCall));
        }
        topo
    };

    let empty_dir = tempfile::tempdir().expect("tempdir");
    let small_topo = build_topo(150, 50);
    let large_topo = build_topo(600, 200);
    let excludes = empty_excludes();
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_resilience(empty_dir.path(), &small_topo, &excludes);
            assert!(!r.findings.is_empty());
        },
        || {
            let r = analyze_resilience(empty_dir.path(), &large_topo, &excludes);
            assert!(!r.findings.is_empty());
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 10.0,
        "4x topology graph nodes should scale linearly, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}
