//! End-to-end tests for wiring existing Svelo evidence sources into
//! `quality_goal_assessment` (Ticket 07: TrustBoundaries, RuntimeProfile,
//! StaticPerformance, ApiContracts, DataContracts, HotspotProfiles, QualitySarif).
//!
//! Imports target submodules directly (never `crate::*` re-exports from `lib.rs`)
//! to avoid closing a file cycle under `deny_cycles = "file"`.
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use svelo_core::{
    ArchitectureGoal, Config, EvidenceSource, GoalAssessment, GoalStatus, Graph, GraphBuilder,
    HotspotThresholdsConfig, QualityAttribute, QualitySubAttribute,
};
use svelo_services::{analyze_services, save_graphql_baseline, save_odcs_baseline};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::api_contracts::import_api_contract;
use crate::config::{LoadedConfig, load_config};
use crate::effective::analyze_effective;
use crate::pipeline::Level;
use crate::quality_findings::import_quality_findings;
use crate::quality_goals::quality_goal_assessment;

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write fixture file");
}

fn cfg_with_goal(
    name: &str,
    attribute: QualityAttribute,
    sub_attribute: Option<QualitySubAttribute>,
) -> Config {
    let mut cfg = Config::default();
    cfg.architecture.goals.push(ArchitectureGoal {
        name: name.into(),
        attribute: Some(attribute),
        sub_attribute,
        ..ArchitectureGoal::default()
    });
    cfg
}

fn assess_one(root: &Path, cfg: &Config, graph: Option<&Graph>) -> GoalAssessment {
    let owned;
    let g = match graph {
        Some(g) => g,
        None => {
            owned = GraphBuilder::new().build(root.to_string_lossy().into_owned());
            &owned
        }
    };
    quality_goal_assessment(root, cfg, g, &[], None).remove(0)
}

fn evidence_present(assessment: &GoalAssessment, source: EvidenceSource) -> bool {
    assessment
        .evidence_sources
        .iter()
        .find(|s| s.source == source)
        .is_some_and(|s| s.present)
}

fn kpi_val(assessment: &GoalAssessment, name: &str) -> Option<f64> {
    assessment
        .kpis
        .iter()
        .find(|k| k.name == name)
        .map(|k| k.value)
}

fn run_git(root: &Path, args: &[&str], commit: Option<(&str, &str, i64)>) {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).args(args);
    if let Some((name, email, ts)) = commit {
        let date = format!("{ts} +0000");
        cmd.env("GIT_AUTHOR_NAME", name)
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_COMMITTER_NAME", name)
            .env("GIT_COMMITTER_EMAIL", email)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date);
    }
    let out = cmd.output().expect("spawn git");
    assert!(out.status.success(), "git {args:?}: {:?}", out.stderr);
}

fn build_otlp_trace(repeat_db_calls: usize, slow_ms: u64) -> String {
    let base: u64 = 1_700_000_000_000_000;
    let total_ns = (repeat_db_calls as u64 * 3 + slow_ms + 20) * 1_000_000;
    let mut spans = vec![json!({
        "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "spanId": "1111111111111111",
        "name": "GET /orders/{id}",
        "kind": 2,
        "startTimeUnixNano": base.to_string(),
        "endTimeUnixNano": (base + total_ns).to_string(),
        "attributes": [
            {"key": "http.request.method", "value": {"stringValue": "GET"}},
            {"key": "http.route", "value": {"stringValue": "/orders/{id}"}}
        ]
    })];
    for i in 0..repeat_db_calls {
        let s = base + ((i as u64) * 3 + 1) * 1_000_000;
        spans.push(json!({
            "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "spanId": format!("{:016x}", 0x2000 + i),
            "parentSpanId": "1111111111111111",
            "name": "SELECT order_lines",
            "kind": 3,
            "startTimeUnixNano": s.to_string(),
            "endTimeUnixNano": (s + 2_000_000).to_string(),
            "attributes": [
                {"key": "db.system.name", "value": {"stringValue": "postgresql"}},
                {"key": "db.query.text", "value": {"stringValue": format!("SELECT * FROM order_lines WHERE order_id = {i}")}},
                {"key": "code.function.name", "value": {"stringValue": "OrderService.loadLines"}},
                {"key": "code.file.path", "value": {"stringValue": "src/OrderService.cs"}},
                {"key": "code.line.number", "value": {"intValue": "42"}}
            ]
        }));
    }
    if slow_ms > 0 {
        let s = base + ((repeat_db_calls as u64) * 3 + 5) * 1_000_000;
        spans.push(json!({
            "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "spanId": "ffffffffffffffff",
            "parentSpanId": "1111111111111111",
            "name": "SELECT reports",
            "kind": 3,
            "startTimeUnixNano": s.to_string(),
            "endTimeUnixNano": (s + slow_ms * 1_000_000).to_string(),
            "attributes": [
                {"key": "db.system.name", "value": {"stringValue": "postgresql"}},
                {"key": "db.query.text", "value": {"stringValue": "SELECT * FROM reports WHERE id = 1"}}
            ]
        }));
    }
    json!({"resourceSpans": [{
        "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "orders"}}]},
        "scopeSpans": [{"scope": {"name": "test"}, "spans": spans}]
    }]})
    .to_string()
}

fn build_sarif_doc(active: usize, suppressed: usize, file_uri: Option<&str>) -> Value {
    let mut results = Vec::with_capacity(active + suppressed);
    for i in 0..active {
        let mut entry = json!({
            "ruleId": format!("SEC-{i:04}"),
            "level": "error",
            "message": {"text": format!("active finding {i}")}
        });
        if let Some(uri) = file_uri {
            entry["locations"] = json!([{"physicalLocation": {
                "artifactLocation": {"uri": uri},
                "region": {"startLine": 2, "startColumn": 1}
            }}]);
        }
        results.push(entry);
    }
    for i in 0..suppressed {
        results.push(json!({
            "ruleId": format!("SUP-{i:04}"),
            "level": "warning",
            "message": {"text": format!("suppressed finding {i}")},
            "suppressions": [{"kind": "inSource", "status": "accepted"}]
        }));
    }
    json!({"version": "2.1.0", "runs": [{
        "tool": {"driver": {"name": "svelo-test-sarif"}},
        "invocations": [{"executionSuccessful": true}],
        "results": results
    }]})
}

fn assert_linear(label: &str, small: impl FnMut(), large: impl FnMut()) {
    let (t_small, t_large) = fastest_pair(3, small, large);
    assert!(t_small >= MIN_SMALL_SECS, "{label} small {t_small}s");
    let ratio = t_large / t_small;
    assert!(
        ratio < 3.5,
        "{label} must scale linearly (ratio {ratio:.2}, small {t_small:.4}s, large {t_large:.4}s)"
    );
}

#[test]
fn trust_boundaries_wired_into_security_goal_and_absent_without_services() {
    let cfg = cfg_with_goal(
        "Protect PII",
        QualityAttribute::Security,
        Some(QualitySubAttribute::Confidentiality),
    );
    let empty = tempfile::tempdir().unwrap();
    let absent = assess_one(empty.path(), &cfg, None);
    assert!(!evidence_present(&absent, EvidenceSource::TrustBoundaries));
    assert_eq!(absent.status, GoalStatus::NoEvidence);
    assert!(absent.gaps.iter().any(|g| g.contains("trust_boundaries")));

    let exposed = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/trust-boundaries/05/exposed_stack");
    let found = assess_one(&exposed, &cfg, None);
    assert!(evidence_present(&found, EvidenceSource::TrustBoundaries));
    assert_eq!(found.status, GoalStatus::Findings);
    assert!(!found.findings.is_empty());
    assert!(
        found
            .kpis
            .iter()
            .any(|k| k.name.starts_with("trust_boundaries."))
    );

    let int_cfg = cfg_with_goal(
        "Guard datastores",
        QualityAttribute::Security,
        Some(QualitySubAttribute::Integrity),
    );
    let integrity = assess_one(&exposed, &int_cfg, None);
    assert_eq!(integrity.status, GoalStatus::Findings);
    assert!(!integrity.findings.is_empty());

    let clean = tempfile::tempdir().unwrap();
    write_file(
        clean.path(),
        "docker-compose.yml",
        "services:\n  api:\n    image: api:1.0\n    expose:\n      - \"8080\"\n  db:\n    image: postgres:16\n",
    );
    let clean_out = assess_one(clean.path(), &cfg, None);
    assert!(evidence_present(
        &clean_out,
        EvidenceSource::TrustBoundaries
    ));
    assert_eq!(clean_out.status, GoalStatus::NoFindings);
    assert!(clean_out.findings.is_empty());
}

#[test]
fn runtime_profile_wired_into_performance_goal_for_findings_clean_and_absent() {
    let cfg = cfg_with_goal(
        "Low latency",
        QualityAttribute::PerformanceEfficiency,
        Some(QualitySubAttribute::TimeBehaviour),
    );
    let empty = tempfile::tempdir().unwrap();
    let absent = assess_one(empty.path(), &cfg, None);
    assert!(!evidence_present(&absent, EvidenceSource::RuntimeProfile));
    assert_eq!(absent.status, GoalStatus::NoEvidence);
    assert!(absent.gaps.iter().any(|g| g.contains("runtime_profile")));

    let noisy = tempfile::tempdir().unwrap();
    write_file(
        noisy.path(),
        ".svelo/runtime/run-1/traces-0.jsonl",
        &build_otlp_trace(20, 150),
    );
    let out = assess_one(noisy.path(), &cfg, None);
    assert!(evidence_present(&out, EvidenceSource::RuntimeProfile));
    assert_eq!(out.status, GoalStatus::Findings);
    assert!(out.findings.len() >= 3, "findings: {:?}", out.findings);
    assert!(
        kpi_val(&out, "runtime_profile.n_plus_one").is_some_and(|v| v >= 1.0),
        "kpis: {:?}",
        out.kpis
    );

    let clean = tempfile::tempdir().unwrap();
    write_file(
        clean.path(),
        ".svelo/runtime/run-1/traces-0.jsonl",
        &build_otlp_trace(1, 0),
    );
    let clean_out = assess_one(clean.path(), &cfg, None);
    assert!(evidence_present(&clean_out, EvidenceSource::RuntimeProfile));
    assert_eq!(clean_out.status, GoalStatus::NoFindings);
    assert!(clean_out.findings.is_empty());
}

#[test]
fn static_performance_reads_loop_n_plus_one_only_when_semantic_present() {
    let cfg = cfg_with_goal(
        "No loop queries",
        QualityAttribute::PerformanceEfficiency,
        Some(QualitySubAttribute::ResourceUtilization),
    );
    let py_n1 = tempfile::tempdir().unwrap();
    let compose = "services:\n  orders:\n    build: ./orders\n    environment:\n      DATABASE_URL: postgres://shop:pw@db:5432/shop\n  db:\n    image: postgres:16\n";
    write_file(py_n1.path(), "compose.yaml", compose);
    write_file(
        py_n1.path(),
        "orders/app.py",
        "import psycopg2\ndef f(cur, ids):\n    for oid in ids:\n        cur.execute(\"SELECT * FROM items WHERE order_id = %s\", (oid,))\n",
    );

    let no_sem = assess_one(py_n1.path(), &cfg, None);
    assert!(!evidence_present(
        &no_sem,
        EvidenceSource::StaticPerformance
    ));
    assert_eq!(no_sem.status, GoalStatus::NoEvidence);

    let (graph, _) = analyze_effective(
        py_n1.path(),
        &load_config(None, py_n1.path()).unwrap(),
        Level::Module,
    )
    .unwrap();
    assert!(graph.semantic.is_some());
    let with_sem = assess_one(py_n1.path(), &cfg, Some(&graph));
    assert!(evidence_present(
        &with_sem,
        EvidenceSource::StaticPerformance
    ));
    assert_eq!(with_sem.status, GoalStatus::Findings);
    assert!(!with_sem.findings.is_empty());
    let kpi = "static_performance.static_n_plus_one_candidates";
    assert!(kpi_val(&with_sem, kpi).is_some_and(|v| v >= 1.0));

    let clean = tempfile::tempdir().unwrap();
    write_file(clean.path(), "compose.yaml", compose);
    write_file(
        clean.path(),
        "orders/app.py",
        "import psycopg2\ndef f(cur, cid):\n    cur.execute(\"SELECT * FROM products WHERE id = %s\", (cid,))\n",
    );
    let (clean_g, _) = analyze_effective(
        clean.path(),
        &load_config(None, clean.path()).unwrap(),
        Level::Module,
    )
    .unwrap();
    let clean_out = assess_one(clean.path(), &cfg, Some(&clean_g));
    assert!(evidence_present(
        &clean_out,
        EvidenceSource::StaticPerformance
    ));
    assert_eq!(clean_out.status, GoalStatus::NoFindings);
    assert_eq!(kpi_val(&clean_out, kpi), Some(0.0));
}

#[test]
fn api_contracts_openapi_and_graphql_wired_into_compatibility_goal() {
    let cfg = cfg_with_goal(
        "Stable APIs",
        QualityAttribute::Compatibility,
        Some(QualitySubAttribute::Interoperability),
    );
    let empty = tempfile::tempdir().unwrap();
    let absent = assess_one(empty.path(), &cfg, None);
    assert!(!evidence_present(&absent, EvidenceSource::ApiContracts));
    assert_eq!(absent.status, GoalStatus::NoEvidence);
    assert!(absent.gaps.iter().any(|g| g.contains("api_contracts")));

    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "compose.yaml",
        "services:\n  orders:\n    image: orders:1\n",
    );
    let topo = analyze_services(dir.path()).unwrap();
    let provider = topo.services[0].id.clone();
    let v1 = json!({"openapi":"3.1.0","info":{"title":"Orders","version":"1"},
        "paths":{"/orders":{"get":{"responses":{"200":{"description":"OK"}}}}}});
    write_file(dir.path(), "api.json", &v1.to_string());
    import_api_contract(dir.path(), &topo, Path::new("api.json"), &provider, None).unwrap();

    let clean = assess_one(dir.path(), &cfg, None);
    assert!(evidence_present(&clean, EvidenceSource::ApiContracts));
    assert_eq!(clean.status, GoalStatus::NoFindings);
    assert_eq!(kpi_val(&clean, "api_contracts.breaking_changes"), Some(0.0));

    let v2 = json!({"openapi":"3.1.0","info":{"title":"Orders","version":"2"},"paths":{}});
    write_file(dir.path(), "api.json", &v2.to_string());
    import_api_contract(dir.path(), &topo, Path::new("api.json"), &provider, None).unwrap();
    let broken = assess_one(dir.path(), &cfg, None);
    assert_eq!(broken.status, GoalStatus::Findings);
    assert!(kpi_val(&broken, "api_contracts.breaking_changes").is_some_and(|v| v >= 1.0));

    let gql = tempfile::tempdir().unwrap();
    write_file(
        gql.path(),
        "compose.yaml",
        "services:\n  cat:\n    build: ./cat\n",
    );
    write_file(
        gql.path(),
        "cat/schema.graphql",
        "type Query { a: String old: String }\n",
    );
    save_graphql_baseline(gql.path(), &analyze_services(gql.path()).unwrap()).unwrap();
    write_file(
        gql.path(),
        "cat/schema.graphql",
        "type Query { a: String }\n",
    );
    let gql_out = assess_one(gql.path(), &cfg, None);
    assert!(evidence_present(&gql_out, EvidenceSource::ApiContracts));
    assert_eq!(gql_out.status, GoalStatus::Findings);
    assert!(kpi_val(&gql_out, "api_contracts.breaking_changes").is_some_and(|v| v >= 1.0));
}

#[test]
fn data_contracts_odcs_wired_into_compatibility_goal() {
    let cfg = cfg_with_goal(
        "Stable data contracts",
        QualityAttribute::Compatibility,
        Some(QualitySubAttribute::Interoperability),
    );
    let empty = tempfile::tempdir().unwrap();
    let absent = assess_one(empty.path(), &cfg, None);
    assert!(!evidence_present(&absent, EvidenceSource::DataContracts));
    assert_eq!(absent.status, GoalStatus::NoEvidence);
    assert!(absent.gaps.iter().any(|g| g.contains("data_contracts")));

    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "compose.yaml",
        "services:\n  orders:\n    build: ./orders\n    environment:\n      DATABASE_URL: postgres://db:5432/shop\n  db:\n    image: postgres:16\n",
    );
    write_file(
        dir.path(),
        "orders/migrations/V1__orders.sql",
        "CREATE TABLE public.orders (order_id VARCHAR(36) PRIMARY KEY, customer_id VARCHAR(36) NOT NULL);\n",
    );
    let head = "apiVersion: v3.2.0\nkind: DataContract\nid: urn:odcs:orders\nname: orders\nstatus: active\nschema:\n  - name: orders\n    physicalType: table\n    properties:\n      - name: order_id\n        primaryKey: true\n        nullable: false\n";
    let v1 = format!("{head}      - name: customer_id\n        nullable: false\n");
    write_file(dir.path(), "orders/contracts/orders.odcs.yaml", &v1);
    save_odcs_baseline(dir.path(), &analyze_services(dir.path()).unwrap()).unwrap();

    let clean = assess_one(dir.path(), &cfg, None);
    assert!(evidence_present(&clean, EvidenceSource::DataContracts));
    assert_eq!(clean.status, GoalStatus::NoFindings);
    assert!(clean.findings.is_empty());

    write_file(dir.path(), "orders/contracts/orders.odcs.yaml", head);
    let broken = assess_one(dir.path(), &cfg, None);
    assert!(evidence_present(&broken, EvidenceSource::DataContracts));
    assert_eq!(broken.status, GoalStatus::Findings);
    assert!(!broken.findings.is_empty());
    assert!(kpi_val(&broken, "data_contracts.breaking_changes").is_some_and(|v| v >= 1.0));
}

fn seed_hotspot_repo(root: &Path) {
    run_git(root, &["init", "--quiet"], None);
    run_git(root, &["config", "commit.gpgsign", "false"], None);
    write_file(
        root,
        "Cargo.toml",
        "[package]\nname=\"d\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    );
    write_file(
        root,
        "src/lib.rs",
        "pub mod solo;\npub mod ua;\npub mod ub;\n",
    );
    let pad: String = (0..65)
        .map(|n| format!("pub fn p{n}()->i32{{{n}}}\n"))
        .collect();
    let br: String = (0..8)
        .map(|k| format!("if x>{k}{{if y>{k}{{for j in 0..3{{if j==1&&x!=y{{a+={k};}}}}}}}}\n"))
        .collect();
    for i in 0..12 {
        let solo = format!("// {i}\npub fn f(x:i32,y:i32)->i32{{let mut a=0;\n{br}a}}\n");
        let ua = format!(
            "// {i}\nuse crate::ub::b;\npub fn a(n:i32)->i32{{if n>0{{b(n-1)}}else{{0}}}}\n{pad}"
        );
        let ub = format!(
            "// {i}\nuse crate::ua::a;\npub fn b(n:i32)->i32{{if n>0{{a(n-1)}}else{{0}}}}\n{pad}"
        );
        write_file(root, "src/solo.rs", &solo);
        run_git(root, &["add", "src/solo.rs"], None);
        run_git(
            root,
            &["commit", "--quiet", "-m", &format!("solo{i}")],
            Some((
                "Alice",
                "alice@example.invalid",
                1_735_689_600 + i * 950_400,
            )),
        );
        write_file(root, "src/ua.rs", &ua);
        write_file(root, "src/ub.rs", &ub);
        run_git(root, &["add", "--all"], None);
        run_git(
            root,
            &["commit", "--quiet", "-m", &format!("team{i}")],
            Some((
                "Bob",
                "bob@example.invalid",
                1_735_689_600 + i * 950_400 + 60,
            )),
        );
    }
}

#[test]
fn hotspot_profiles_wired_into_maintainability_with_git_and_partial_without_git() {
    let dir = tempfile::tempdir().unwrap();
    seed_hotspot_repo(dir.path());
    let mut cfg = cfg_with_goal(
        "Hotspots",
        QualityAttribute::Maintainability,
        Some(QualitySubAttribute::Modifiability),
    );
    cfg.project.source_roots = vec!["src".into()];
    cfg.review.git_since = "2024-01-01".into();
    cfg.review.hotspot_thresholds = Some(HotspotThresholdsConfig {
        min_lines: 60,
        ..Default::default()
    });
    let loaded = LoadedConfig {
        config: cfg.clone(),
        sources: Default::default(),
    };
    let (graph, _) = analyze_effective(dir.path(), &loaded, Level::Module).unwrap();
    let out = assess_one(dir.path(), &cfg, Some(&graph));
    assert!(evidence_present(&out, EvidenceSource::HotspotProfiles));
    assert_eq!(out.status, GoalStatus::Findings);
    assert!(!out.findings.is_empty());
    assert!(kpi_val(&out, "hotspot_profiles.bus_factor_1_hotspots").is_some_and(|v| v >= 1.0));
    assert!(kpi_val(&out, "hotspot_profiles.bus_factor_risk").is_some_and(|v| v >= 1.0));
    assert!(
        out.findings
            .iter()
            .any(|f| f.starts_with("hotspot:bus_factor_risk:"))
    );

    let nogit = tempfile::tempdir().unwrap();
    write_file(nogit.path(), "src/lib.rs", "pub fn ok() -> i32 { 1 }\n");
    let mut b = GraphBuilder::new();
    b.ensure_path("lib.rs", Some("rust"));
    let ng = b.build(nogit.path().to_string_lossy().into_owned());
    let nogit_out = assess_one(nogit.path(), &cfg, Some(&ng));
    assert!(evidence_present(
        &nogit_out,
        EvidenceSource::HotspotProfiles
    ));
    assert_eq!(nogit_out.status, GoalStatus::NoFindings);
    assert!(
        nogit_out
            .gaps
            .iter()
            .any(|g| g.contains("hotspot_profiles") && g.contains("partial"))
    );
}

#[test]
fn quality_sarif_wires_active_findings_and_skips_suppressed_for_maintainability_and_security() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "src/pkg/A.java", "package pkg;\nclass A {}\n");
    let mut b = GraphBuilder::new();
    b.ensure_path("pkg/A.java", Some("java"));
    let graph = b.build(dir.path().to_string_lossy().into_owned());

    let sec_cfg = cfg_with_goal(
        "SARIF sec",
        QualityAttribute::Security,
        Some(QualitySubAttribute::Integrity),
    );
    let maint_cfg = cfg_with_goal(
        "SARIF maint",
        QualityAttribute::Maintainability,
        Some(QualitySubAttribute::Analysability),
    );

    let absent = assess_one(dir.path(), &sec_cfg, Some(&graph));
    assert!(!evidence_present(&absent, EvidenceSource::QualitySarif));
    assert_eq!(absent.status, GoalStatus::NoEvidence);

    write_file(
        dir.path(),
        "sup.sarif",
        &build_sarif_doc(0, 1, None).to_string(),
    );
    import_quality_findings(dir.path(), &sec_cfg, &graph, Path::new("sup.sarif"), None).unwrap();
    let sup_only = assess_one(dir.path(), &sec_cfg, Some(&graph));
    assert!(evidence_present(&sup_only, EvidenceSource::QualitySarif));
    assert_eq!(sup_only.status, GoalStatus::NoFindings);
    assert!(sup_only.findings.is_empty());

    write_file(
        dir.path(),
        "mix.sarif",
        &build_sarif_doc(1, 1, Some("src/pkg/A.java")).to_string(),
    );
    import_quality_findings(dir.path(), &sec_cfg, &graph, Path::new("mix.sarif"), None).unwrap();

    let sec_out = assess_one(dir.path(), &sec_cfg, Some(&graph));
    assert!(evidence_present(&sec_out, EvidenceSource::QualitySarif));
    assert_eq!(sec_out.status, GoalStatus::Findings);
    assert_eq!(sec_out.findings.len(), 1);

    let maint_out = assess_one(dir.path(), &maint_cfg, Some(&graph));
    assert!(evidence_present(&maint_out, EvidenceSource::QualitySarif));
    assert_eq!(maint_out.status, GoalStatus::Findings);
    assert_eq!(maint_out.findings.len(), 1);
}

#[test]
fn lazy_loading_skips_unneeded_sources_and_preserves_legacy_outputs() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), ".svelo/contracts.json", "{malformed json");
    write_file(dir.path(), ".svelo/quality.json", "{malformed json");
    write_file(dir.path(), ".svelo/runtime/bad.jsonl", "{not valid otlp");
    write_file(
        dir.path(),
        "docker-compose.yml",
        "services:\n  db:\n    image: postgres:16\n    ports:\n      - \"5432:5432\"\n",
    );

    let graph = GraphBuilder::new().build(dir.path().to_string_lossy().into_owned());
    assert!(quality_goal_assessment(dir.path(), &Config::default(), &graph, &[], None).is_empty());

    let ui = assess_one(
        dir.path(),
        &cfg_with_goal("UI", QualityAttribute::Usability, None),
        Some(&graph),
    );
    assert_eq!(ui.status, GoalStatus::NotAssessable);
    assert!(ui.evidence_sources.is_empty() && ui.kpis.is_empty());

    let rel = assess_one(
        dir.path(),
        &cfg_with_goal("Uptime", QualityAttribute::Reliability, None),
        Some(&graph),
    );
    assert_eq!(rel.status, GoalStatus::Findings);
    assert!(
        rel.findings
            .iter()
            .any(|f| f == "observability-missing-telemetry-evidence:docker-compose.yml::db"),
        "{:?}",
        rel.findings
    );
    for forbidden in [
        EvidenceSource::TrustBoundaries,
        EvidenceSource::RuntimeProfile,
        EvidenceSource::StaticPerformance,
        EvidenceSource::ApiContracts,
        EvidenceSource::DataContracts,
        EvidenceSource::HotspotProfiles,
        EvidenceSource::QualitySarif,
    ] {
        assert!(!evidence_present(&rel, forbidden), "{forbidden:?}");
    }
    let empty = tempfile::tempdir().unwrap();
    let empty_rel = assess_one(
        empty.path(),
        &cfg_with_goal("Uptime", QualityAttribute::Reliability, None),
        Some(&graph),
    );
    assert_eq!(empty_rel.status, GoalStatus::NoEvidence);
    assert!(empty_rel.findings.is_empty() && empty_rel.kpis.is_empty());
}

#[test]
fn adversarial_malformed_and_symlinked_snapshots_are_safely_rejected() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), ".svelo/contracts.json", "[[[[[[[[[[not json");
    write_file(
        dir.path(),
        ".svelo/quality.json",
        "{\"schema_version\":999}",
    );

    let compat_cfg = cfg_with_goal("Compat", QualityAttribute::Compatibility, None);
    let sec_cfg = cfg_with_goal("Sec", QualityAttribute::Security, None);
    let perf_cfg = cfg_with_goal("Perf", QualityAttribute::PerformanceEfficiency, None);

    assert_eq!(
        assess_one(dir.path(), &compat_cfg, None).status,
        GoalStatus::NoEvidence
    );
    assert_eq!(
        assess_one(dir.path(), &sec_cfg, None).status,
        GoalStatus::NoEvidence
    );

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        let sym = tempfile::tempdir().unwrap();
        fs::create_dir_all(sym.path().join(".svelo/runtime")).unwrap();
        write_file(
            outside.path(),
            "c.json",
            r#"{"schema_version":1,"status":"ready","contracts":[],"diagnostics":[],"limitations":[]}"#,
        );
        write_file(
            outside.path(),
            "q.json",
            r#"{"schema_version":1,"status":"ready","report_path":null,"imported_at_unix":1,"tools":[],"findings":[],"diagnostics":[]}"#,
        );
        write_file(outside.path(), "t.jsonl", &build_otlp_trace(20, 150));

        for (src, dst) in [
            ("c.json", ".svelo/contracts.json"),
            ("q.json", ".svelo/quality.json"),
            ("t.jsonl", ".svelo/runtime/link.jsonl"),
        ] {
            std::os::unix::fs::symlink(outside.path().join(src), sym.path().join(dst)).unwrap();
        }
        assert!(!evidence_present(
            &assess_one(sym.path(), &compat_cfg, None),
            EvidenceSource::ApiContracts
        ));
        assert!(!evidence_present(
            &assess_one(sym.path(), &sec_cfg, None),
            EvidenceSource::QualitySarif
        ));
        let sp = assess_one(sym.path(), &perf_cfg, None);
        assert!(sp.findings.is_empty() && sp.status != GoalStatus::Findings);
    }
}

#[test]
fn security_paths_linear_scaling_over_growing_sarif_and_runtime_inputs() {
    let sec_cfg = cfg_with_goal("SARIF scale", QualityAttribute::Security, None);
    let (ss, sl) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let gs = GraphBuilder::new().build(ss.path().to_string_lossy().into_owned());
    let gl = GraphBuilder::new().build(sl.path().to_string_lossy().into_owned());
    for (dir, g, active, sup) in [(ss.path(), &gs, 120, 20), (sl.path(), &gl, 240, 40)] {
        write_file(
            dir,
            "in.sarif",
            &build_sarif_doc(active, sup, None).to_string(),
        );
        import_quality_findings(dir, &sec_cfg, g, Path::new("in.sarif"), None).unwrap();
    }
    let first = assess_one(ss.path(), &sec_cfg, Some(&gs));
    assert_eq!(first.status, GoalStatus::Findings);
    assert_eq!(first.findings.len(), 120);
    assert_linear(
        "SARIF",
        || {
            std::hint::black_box(assess_one(ss.path(), &sec_cfg, Some(&gs)).findings.len());
        },
        || {
            std::hint::black_box(assess_one(sl.path(), &sec_cfg, Some(&gl)).findings.len());
        },
    );

    let perf_cfg = cfg_with_goal("RT scale", QualityAttribute::PerformanceEfficiency, None);
    let (rs, rl) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_file(
        rs.path(),
        ".svelo/runtime/run-1/t.jsonl",
        &build_otlp_trace(80, 150),
    );
    write_file(
        rl.path(),
        ".svelo/runtime/run-1/t.jsonl",
        &build_otlp_trace(160, 150),
    );
    assert_eq!(
        assess_one(rs.path(), &perf_cfg, None).status,
        GoalStatus::Findings
    );
    assert_linear(
        "RuntimeProfile",
        || {
            std::hint::black_box(assess_one(rs.path(), &perf_cfg, None).findings.len());
        },
        || {
            std::hint::black_box(assess_one(rl.path(), &perf_cfg, None).findings.len());
        },
    );
}

#[path = "quality_goals_static_tests.rs"]
mod quality_goals_static_tests;
