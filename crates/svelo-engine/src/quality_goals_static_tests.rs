//! End-to-end tests for wiring the four static quality analyzers into
//! `quality_goal_assessment` (Ticket 08: ResilienceSignals, ObservabilitySignals,
//! PortabilitySignals, TestabilitySignals).
//!
//! Imports target sibling submodules directly (never `crate::*` re-exports from
//! `lib.rs` and never `super::*` from `quality_goals_tests.rs`) to avoid closing
//! any file cycle under `deny_cycles = "file"`.
use std::fs;
use std::path::Path;

use svelo_core::{
    ArchitectureGoal, Config, EvidenceSource as Src, GoalAssessment, GoalStatus as Status, Graph,
    GraphBuilder, LayerConfig, LayerOrigin, NodeId, QualityAttribute as Attr,
    QualitySubAttribute as Sub, Ref,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::config::load_config;
use crate::quality_goals::quality_goal_assessment;

const EXPECTED_FIELD_CAP: usize = 256;
const EXPECTED_TOTAL_CAP: usize = 2 * 1024 * 1024;
const DIRTY_K8S: &str = "\
apiVersion: apps/v1
kind: Deployment
metadata:
  name: orders
spec:
  replicas: 1
  template:
    spec:
      containers:
        - name: orders
          image: orders:1.0.0
";
const LATEST_K8S: &str = "\
apiVersion: apps/v1
kind: Deployment
metadata:
  name: orders
spec:
  replicas: 2
  template:
    spec:
      containers:
        - name: orders
          image: orders:latest
";
const CLEAN_K8S: &str = "\
apiVersion: apps/v1
kind: Deployment
metadata:
  name: orders
  annotations:
    prometheus.io/scrape: \"true\"
spec:
  replicas: 2
  template:
    spec:
      containers:
        - name: orders
          image: orders:1.0.0
          readinessProbe:
            httpGet:
              path: /ready
              port: 8080
          livenessProbe:
            httpGet:
              path: /live
              port: 8080
          resources:
            limits:
              cpu: \"500m\"
              memory: \"256Mi\"
";
const PORTABILITY_TOML: &str = r#"
[[layers]]
name = "domain"
contains = ["domain/**"]
may_depend_on = []

[[layers]]
name = "adapter"
contains = ["adapter/**"]
may_depend_on = ["domain"]

[[architecture.goals]]
name = "Cloud flexibility"
attribute = "flexibility"

[[architecture.goals]]
name = "Adaptable images"
attribute = "portability"
sub_attribute = "adaptability"

[[architecture.goals]]
name = "Replaceable cloud"
attribute = "portability"
sub_attribute = "replaceability"
"#;
const OBS_COMPOSE_DIRTY: &str = "services:\n  orders:\n    build: ./services/orders\n";
const OBS_COMPOSE_CLEAN: &str = "\
services:
  orders:
    build: ./services/orders
    environment:
      OTEL_EXPORTER_OTLP_ENDPOINT: http://otel:4317
";
const PY_PII: &str = "def f(password, logger):\n    logger.info(\"u %s\", password)\n";
const PY_LOOKALIKE: &str = "def g(tokenizer, password, logger, h):\n    logger.info(\"c %s\", tokenizer)\n    h.format(password)\n";
const PY_CLEAN: &str = "def ok(order_id, logger):\n    logger.info(\"o %s\", order_id)\n";
const TF_AWS: &str = "provider \"aws\" {}\nresource \"aws_s3_bucket\" \"b\" {}\n";
const LEAKED_K8S: &str = "\
apiVersion: apps/v1
kind: Deployment
metadata:
  name: leaked
spec:
  replicas: 1
  template:
    spec:
      containers:
        - name: leaked
          image: leaked:latest
";

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write fixture file");
}

fn goal(name: &str, attr: Attr, sub: Option<Sub>, scope: &[&str]) -> ArchitectureGoal {
    ArchitectureGoal {
        name: name.into(),
        attribute: Some(attr),
        sub_attribute: sub,
        scope: scope.iter().map(|s| (*s).to_string()).collect(),
        ..ArchitectureGoal::default()
    }
}

fn assess(root: &Path, cfg: &Config, graph: Option<&Graph>) -> Vec<GoalAssessment> {
    let owned;
    let g = match graph {
        Some(g) => g,
        None => {
            owned = GraphBuilder::new().build(root.to_string_lossy().into_owned());
            &owned
        }
    };
    quality_goal_assessment(root, cfg, g, &[], None)
}

fn evidence_present(a: &GoalAssessment, source: Src) -> bool {
    a.evidence_sources
        .iter()
        .find(|s| s.source == source)
        .is_some_and(|s| s.present)
}

fn kpi_val(a: &GoalAssessment, name: &str) -> Option<f64> {
    a.kpis.iter().find(|k| k.name == name).map(|k| k.value)
}

fn domain_adapter_layers(domain_glob: &str, adapter_glob: &str) -> Vec<LayerConfig> {
    vec![
        LayerConfig {
            name: "domain".into(),
            contains: vec![domain_glob.into()],
            may_depend_on: vec![],
            origin: LayerOrigin::default(),
        },
        LayerConfig {
            name: "adapter".into(),
            contains: vec![adapter_glob.into()],
            may_depend_on: vec!["domain".into()],
            origin: LayerOrigin::default(),
        },
    ]
}

fn add_edge(b: &mut GraphBuilder, from: NodeId, to: NodeId) {
    let r = Ref {
        file: String::new(),
        line: 1,
        raw: "use".into(),
    };
    b.edge(from, to, r).expect("add graph edge");
}

fn add_testability_subtree(b: &mut GraphBuilder, prefix: &str, include_tested: bool) {
    let core = b.ensure_path(&format!("{prefix}/core.rs"), Some("rust"));
    for i in 0..4 {
        let caller = b.ensure_path(&format!("{prefix}/caller_{i}.rs"), Some("rust"));
        add_edge(b, caller, core);
    }
    if include_tested {
        let tested = b.ensure_path(&format!("{prefix}/tested.rs"), Some("rust"));
        b.ensure_path(&format!("{prefix}/tested_test.rs"), Some("rust"));
        for i in 0..4 {
            let caller = b.ensure_path(&format!("{prefix}/t_caller_{i}.rs"), Some("rust"));
            add_edge(b, caller, tested);
        }
    }
    let god = b.ensure_path(&format!("{prefix}/god.rs"), Some("rust"));
    for i in 0..12 {
        let dep = b.ensure_path(&format!("{prefix}/dep_{i}.rs"), Some("rust"));
        add_edge(b, god, dep);
    }
}

fn seed_dirty_service(root: &Path, dir: &str, svc: &str) {
    let k8s = format!(
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {svc}\nspec:\n  replicas: 1\n  template:\n    spec:\n      containers:\n        - name: {svc}\n          image: registry.example/{svc}:latest\n"
    );
    write_file(root, &format!("{dir}/k8s/deploy.yaml"), &k8s);
    write_file(root, &format!("{dir}/app.py"), PY_PII);
    write_file(root, &format!("{dir}/safe.py"), PY_LOOKALIKE);
    write_file(root, &format!("{dir}/domain/order.py"), "import boto3\n");
    write_file(
        root,
        &format!("{dir}/adapter/s3_client.py"),
        "import boto3\n",
    );
    write_file(root, &format!("{dir}/main.tf"), TF_AWS);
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
fn resilience_signals_wired_into_reliability_availability_and_fault_tolerance() {
    let mut cfg = Config::default();
    cfg.architecture.goals = vec![
        goal("HA", Attr::Reliability, Some(Sub::Availability), &[]),
        goal("FT", Attr::Reliability, Some(Sub::FaultTolerance), &[]),
    ];

    let dirty = tempfile::tempdir().unwrap();
    write_file(dirty.path(), "k8s/orders.yaml", DIRTY_K8S);
    for a in &assess(dirty.path(), &cfg, None) {
        assert!(evidence_present(a, Src::ResilienceSignals));
        assert_eq!(a.status, Status::Findings);
        for rule in [
            "resilience-single-replica",
            "resilience-missing-probes",
            "resilience-missing-resource-limits",
        ] {
            assert!(
                a.findings.iter().any(|f| f.contains(rule)),
                "{:?}",
                a.findings
            );
        }
        assert!(
            a.kpis
                .iter()
                .any(|k| k.name.starts_with("resilience_signals.") && k.value >= 1.0)
        );
    }

    let clean = tempfile::tempdir().unwrap();
    write_file(clean.path(), "k8s/orders.yaml", CLEAN_K8S);
    for a in &assess(clean.path(), &cfg, None) {
        assert!(evidence_present(a, Src::ResilienceSignals));
        assert_eq!(a.status, Status::NoFindings);
        assert!(a.findings.is_empty(), "{:?}", a.findings);
    }
}

#[test]
fn observability_signals_route_missing_telemetry_to_reliability_and_pii_to_security() {
    let mut cfg = Config::default();
    cfg.architecture.goals = vec![
        goal("Operable", Attr::Reliability, Some(Sub::Operability), &[]),
        goal("Privacy", Attr::Security, Some(Sub::Confidentiality), &[]),
    ];

    let dirty = tempfile::tempdir().unwrap();
    write_file(dirty.path(), "compose.yaml", OBS_COMPOSE_DIRTY);
    write_file(dirty.path(), "services/orders/app.py", PY_PII);
    write_file(dirty.path(), "services/orders/safe.py", PY_LOOKALIKE);
    let out = assess(dirty.path(), &cfg, None);
    let (rel, sec) = (&out[0], &out[1]);

    assert!(evidence_present(rel, Src::ObservabilitySignals));
    assert_eq!(rel.status, Status::Findings);
    assert!(
        rel.findings
            .iter()
            .any(|f| f.contains("observability-missing-telemetry-evidence"))
    );
    assert!(
        !rel.findings
            .iter()
            .any(|f| f.contains("observability-pii-in-logs"))
    );
    assert!(
        rel.kpis
            .iter()
            .any(|k| k.name.starts_with("observability_signals."))
    );

    assert!(evidence_present(sec, Src::ObservabilitySignals));
    assert_eq!(sec.status, Status::Findings);
    assert!(
        sec.findings
            .iter()
            .any(|f| f.contains("observability-pii-in-logs"))
    );
    assert!(
        !sec.findings
            .iter()
            .any(|f| f.contains("observability-missing-telemetry-evidence"))
    );
    assert!(!sec.findings.iter().any(|f| f.contains("safe.py")));

    let clean = tempfile::tempdir().unwrap();
    write_file(clean.path(), "compose.yaml", OBS_COMPOSE_CLEAN);
    write_file(clean.path(), "services/orders/app.py", PY_CLEAN);
    for a in &assess(clean.path(), &cfg, None) {
        assert!(evidence_present(a, Src::ObservabilitySignals));
        assert_eq!(a.status, Status::NoFindings);
        assert!(a.findings.is_empty(), "{:?}", a.findings);
    }
}

#[test]
fn portability_signals_make_portability_and_flexibility_goals_assessable() {
    let dirty = tempfile::tempdir().unwrap();
    write_file(dirty.path(), "svelo.toml", PORTABILITY_TOML);
    write_file(dirty.path(), "k8s/orders.yaml", LATEST_K8S);
    write_file(dirty.path(), "domain/order.py", "import boto3\n");
    write_file(dirty.path(), "adapter/s3_client.py", "import boto3\n");
    write_file(dirty.path(), "main.tf", TF_AWS);
    let cfg = load_config(None, dirty.path()).expect("load config").config;
    let mut b = GraphBuilder::new();
    for p in ["domain/order.py", "adapter/s3_client.py"] {
        b.ensure_path(p, Some("python"));
    }
    let g = b.build(dirty.path().to_string_lossy().into_owned());
    let kpis = [
        "unpinned_images",
        "cloud_sdk_in_domain",
        "terraform_cloud_providers",
    ];
    let out = assess(dirty.path(), &cfg, Some(&g));
    assert_eq!(out.len(), 3);
    for a in &out {
        assert!(evidence_present(a, Src::PortabilitySignals));
        assert_eq!(a.status, Status::Findings);
        for k in kpis {
            assert_eq!(kpi_val(a, &format!("portability_signals.{k}")), Some(1.0));
        }
        for tok in [
            "unpinned-image",
            "cloud-sdk-in-domain",
            "single-cloud-terraform",
        ] {
            assert!(
                a.findings.iter().any(|f| f.contains(tok)),
                "{tok}: {:?}",
                a.findings
            );
        }
        assert!(
            !a.findings
                .iter()
                .any(|f| f.contains("adapter/s3_client.py"))
        );
    }
    let clean = tempfile::tempdir().unwrap();
    write_file(clean.path(), "k8s/orders.yaml", CLEAN_K8S);
    write_file(clean.path(), "adapter/s3_client.py", "import boto3\n");
    let mut cb = GraphBuilder::new();
    cb.ensure_path("adapter/s3_client.py", Some("python"));
    let cg = cb.build(clean.path().to_string_lossy().into_owned());
    for a in &assess(clean.path(), &cfg, Some(&cg)) {
        assert!(evidence_present(a, Src::PortabilitySignals));
        assert_eq!(a.status, Status::NoFindings);
        assert!(a.findings.is_empty());
        for k in kpis {
            assert_eq!(kpi_val(a, &format!("portability_signals.{k}")), Some(0.0));
        }
    }
}

#[test]
fn testability_signals_wired_into_maintainability_testability() {
    let mut cfg = Config::default();
    cfg.architecture.goals = vec![goal(
        "Test",
        Attr::Maintainability,
        Some(Sub::Testability),
        &[],
    )];
    let dir = tempfile::tempdir().unwrap();
    let mut b = GraphBuilder::new();
    add_testability_subtree(&mut b, "services/orders", true);
    let g = b.build(dir.path().to_string_lossy().into_owned());
    let kpis = ["untested_high_fan_in", "high_concrete_fan_out"];

    let out = assess(dir.path(), &cfg, Some(&g)).remove(0);
    assert!(evidence_present(&out, Src::TestabilitySignals));
    assert_eq!(out.status, Status::Findings);
    for k in kpis {
        assert_eq!(
            kpi_val(&out, &format!("testability_signals.{k}")),
            Some(1.0)
        );
    }
    assert!(
        out.findings
            .iter()
            .any(|f| f.contains("services/orders/core.rs"))
    );
    assert!(
        out.findings
            .iter()
            .any(|f| f.contains("services/orders/god.rs"))
    );
    assert!(
        !out.findings
            .iter()
            .any(|f| f.contains("services/orders/tested.rs"))
    );

    let mut cb = GraphBuilder::new();
    let (a, c) = (
        cb.ensure_path("src/a.rs", Some("rust")),
        cb.ensure_path("src/b.rs", Some("rust")),
    );
    add_edge(&mut cb, a, c);
    let cg = cb.build(dir.path().to_string_lossy().into_owned());
    let clean = assess(dir.path(), &cfg, Some(&cg)).remove(0);
    assert!(evidence_present(&clean, Src::TestabilitySignals));
    assert_eq!(clean.status, Status::NoFindings);
    assert!(clean.findings.is_empty());
    for k in kpis {
        assert_eq!(
            kpi_val(&clean, &format!("testability_signals.{k}")),
            Some(0.0)
        );
    }
}

#[test]
fn combined_fixture_repo_assesses_all_four_static_sources_and_skips_when_lazy() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "compose.yaml", OBS_COMPOSE_DIRTY);
    seed_dirty_service(dir.path(), "services/orders", "orders");
    let mut b = GraphBuilder::new();
    b.ensure_path("services/orders/domain/order.py", Some("python"));
    b.ensure_path("services/orders/adapter/s3_client.py", Some("python"));
    add_testability_subtree(&mut b, "services/orders", true);
    let g = b.build(dir.path().to_string_lossy().into_owned());

    let mut cfg = Config {
        layers: domain_adapter_layers("**/domain/**", "**/adapter/**"),
        ..Default::default()
    };
    cfg.architecture.goals = vec![
        goal("Res", Attr::Reliability, Some(Sub::Availability), &[]),
        goal("Obs", Attr::Reliability, Some(Sub::Operability), &[]),
        goal("Pii", Attr::Security, Some(Sub::Confidentiality), &[]),
        goal("Port", Attr::Portability, Some(Sub::Adaptability), &[]),
        goal("Test", Attr::Maintainability, Some(Sub::Testability), &[]),
    ];
    let expected = [
        Src::ResilienceSignals,
        Src::ObservabilitySignals,
        Src::ObservabilitySignals,
        Src::PortabilitySignals,
        Src::TestabilitySignals,
    ];
    for (a, src) in assess(dir.path(), &cfg, Some(&g)).iter().zip(expected) {
        assert!(evidence_present(a, src), "{} missing {src:?}", a.goal);
        assert_eq!(a.status, Status::Findings, "{}", a.goal);
        assert!(!a.findings.is_empty(), "{}", a.goal);
    }

    let mut lazy = Config::default();
    lazy.architecture.goals = vec![
        goal("UX", Attr::Usability, None, &[]),
        goal("Safety", Attr::Safety, None, &[]),
    ];
    for a in &assess(dir.path(), &lazy, Some(&g)) {
        assert_eq!(a.status, Status::NotAssessable);
        assert!(a.evidence_sources.is_empty() && a.kpis.is_empty());
    }
}

#[test]
fn scoped_goals_filter_advisories_and_report_project_wide_kpis_in_gaps() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "compose.yaml",
        "services:\n  orders:\n    build: ./services/orders\n  billing:\n    build: ./services/billing\n",
    );
    let mut b = GraphBuilder::new();
    for (svc_dir, name) in [
        ("services/orders", "orders"),
        ("services/billing", "billing"),
    ] {
        seed_dirty_service(dir.path(), svc_dir, name);
        b.ensure_path(&format!("{svc_dir}/domain/order.py"), Some("python"));
        b.ensure_path(&format!("{svc_dir}/adapter/s3_client.py"), Some("python"));
        add_testability_subtree(&mut b, svc_dir, false);
    }
    let g = b.build(dir.path().to_string_lossy().into_owned());

    let mut cfg = Config {
        layers: domain_adapter_layers("**/domain/**", "**/adapter/**"),
        ..Default::default()
    };
    let sc = ["services/orders/**"];
    cfg.architecture.goals = vec![
        goal("Res", Attr::Reliability, Some(Sub::Availability), &sc),
        goal("Pii", Attr::Security, Some(Sub::Confidentiality), &sc),
        goal("Port", Attr::Portability, None, &sc),
        goal("Test", Attr::Maintainability, Some(Sub::Testability), &sc),
        goal("Clean", Attr::Portability, None, &["services/clean/**"]),
    ];
    let out = assess(dir.path(), &cfg, Some(&g));
    for a in &out[..4] {
        assert_eq!(a.status, Status::Findings, "{}", a.goal);
        assert!(a.findings.iter().all(|f| !f.contains("services/billing")));
        assert!(a.findings.iter().any(|f| f.contains("services/orders")));
        assert!(a.gaps.iter().any(|gap| gap.contains("project-wide")));
    }
    assert_eq!(out[4].status, Status::NoFindings);
    assert!(out[4].findings.is_empty());
    assert!(out[4].gaps.iter().any(|gap| gap.contains("project-wide")));
}

#[test]
fn adversarial_symlinks_malformed_yaml_and_utf8_advisory_caps_are_bounded() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "k8s/broken.yaml", "[[[[[[[[[[[not_yaml");
    write_file(
        dir.path(),
        "k8s/flow.yaml",
        &format!("a: {}", "[".repeat(70_000)),
    );
    #[cfg(unix)]
    {
        let out_dir = tempfile::tempdir().unwrap();
        write_file(out_dir.path(), "ext.yaml", LEAKED_K8S);
        write_file(out_dir.path(), "ext.py", PY_PII);
        std::os::unix::fs::symlink(
            out_dir.path().join("ext.yaml"),
            dir.path().join("k8s/l.yaml"),
        )
        .unwrap();
        std::os::unix::fs::symlink(out_dir.path().join("ext.py"), dir.path().join("l.py")).unwrap();
    }
    let mut b = GraphBuilder::new();
    let seg = "€".repeat(40);
    for m in 0..60 {
        let target = b.ensure_path(&format!("pkg/{seg}/{seg}/{seg}/m_{m}.rs"), Some("rust"));
        for c in 0..4 {
            let caller = b.ensure_path(&format!("callers/m{m}_c{c}.rs"), Some("rust"));
            add_edge(&mut b, caller, target);
        }
    }
    let g = b.build(dir.path().to_string_lossy().into_owned());
    let mut cfg = Config::default();
    cfg.architecture.goals = vec![
        goal("Rel", Attr::Reliability, Some(Sub::Availability), &[]),
        goal("Sec", Attr::Security, Some(Sub::Confidentiality), &[]),
        goal("Port", Attr::Portability, None, &[]),
        goal("Test", Attr::Maintainability, Some(Sub::Testability), &[]),
    ];
    let out = assess(dir.path(), &cfg, Some(&g));
    for a in &out[..3] {
        assert!(
            a.findings
                .iter()
                .all(|f| !f.contains("leaked") && !f.contains("l.py"))
        );
    }
    let t = &out[3];
    assert_eq!(t.status, Status::Findings);
    assert_eq!(
        kpi_val(t, "testability_signals.untested_high_fan_in"),
        Some(60.0)
    );
    assert_eq!(t.findings.len(), 60);
    assert!(t.findings.iter().map(String::len).sum::<usize>() <= EXPECTED_TOTAL_CAP);
    assert!(t.findings.iter().all(|id| id.len() <= EXPECTED_FIELD_CAP));
}

fn seed_scaling_repo(root: &Path, count: usize, pad_lines: usize) -> (Config, Graph) {
    let mut compose = String::from("services:\n");
    let pad = "# padding comment line for linear scan scaling\n".repeat(pad_lines);
    let mut b = GraphBuilder::new();
    for i in 0..count {
        let dir = format!("services/svc_{i:03}");
        compose.push_str(&format!("  svc_{i:03}:\n    build: ./{dir}\n"));
        let k8s = format!(
            "{pad}apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: svc-{i:03}\nspec:\n  replicas: 1\n  template:\n    spec:\n      containers:\n        - name: svc-{i:03}\n          image: registry.example/svc-{i:03}:latest\n"
        );
        write_file(root, &format!("{dir}/k8s/deploy.yaml"), &k8s);
        write_file(root, &format!("{dir}/app.py"), &format!("{pad}{PY_PII}"));
        write_file(
            root,
            &format!("{dir}/domain/item.py"),
            &format!("{pad}import boto3\n"),
        );
        b.ensure_path(&format!("{dir}/domain/item.py"), Some("python"));
        let core = b.ensure_path(&format!("{dir}/core.rs"), Some("rust"));
        for c in 0..4 {
            let caller = b.ensure_path(&format!("{dir}/caller_{c}.rs"), Some("rust"));
            add_edge(&mut b, caller, core);
        }
    }
    write_file(root, "compose.yaml", &compose);
    let mut cfg = Config {
        layers: domain_adapter_layers("**/domain/**", "**/adapter/**"),
        ..Default::default()
    };
    cfg.architecture.goals = vec![
        goal("Rel", Attr::Reliability, None, &[]),
        goal("Sec", Attr::Security, None, &[]),
        goal("Port", Attr::Portability, None, &[]),
        goal("Maint", Attr::Maintainability, Some(Sub::Testability), &[]),
    ];
    (cfg, b.build(root.to_string_lossy().into_owned()))
}

#[test]
fn security_paths_linear_scaling_across_repo_size_and_file_length() {
    let (ds, dl) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (cs, gs) = seed_scaling_repo(ds.path(), 25, 2);
    let (cl, gl) = seed_scaling_repo(dl.path(), 50, 2);
    assert!(
        assess(ds.path(), &cs, Some(&gs))
            .iter()
            .all(|a| a.status == Status::Findings)
    );
    assert_linear(
        "StaticSignalsRepoCount",
        || {
            for _ in 0..3 {
                std::hint::black_box(assess(ds.path(), &cs, Some(&gs)).len());
            }
        },
        || {
            for _ in 0..3 {
                std::hint::black_box(assess(dl.path(), &cl, Some(&gl)).len());
            }
        },
    );
    let (ls, ll) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (lcs, lgs) = seed_scaling_repo(ls.path(), 4, 600);
    let (lcl, lgl) = seed_scaling_repo(ll.path(), 4, 1200);
    assert!(
        assess(ls.path(), &lcs, Some(&lgs))
            .iter()
            .all(|a| a.status == Status::Findings)
    );
    assert_linear(
        "StaticSignalsFileLength",
        || {
            for _ in 0..4 {
                std::hint::black_box(assess(ls.path(), &lcs, Some(&lgs)).len());
            }
        },
        || {
            for _ in 0..4 {
                std::hint::black_box(assess(ll.path(), &lcl, Some(&lgl)).len());
            }
        },
    );
}

#[test]
fn rust_inline_cfg_test_suppresses_untested_module_but_comment_lookalike_does_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "crates/demo/src/real_tested.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn works() { assert_eq!(super::add(1, 2), 3); }\n}\n",
    );
    write_file(
        dir.path(),
        "crates/demo/src/comment_only.rs",
        "// #[cfg(test)]\n/* #[cfg(test)] */\npub const NOTE: &str = \"#[cfg(test)]\";\npub fn nope() {}\n",
    );
    let mut b = GraphBuilder::new();
    let real = b.ensure_path("demo/src/real_tested.rs", Some("rust"));
    let fake = b.ensure_path("demo/src/comment_only.rs", Some("rust"));
    for i in 0..4 {
        let caller = b.ensure_path(&format!("demo/src/caller_{i}.rs"), Some("rust"));
        add_edge(&mut b, caller, real);
        add_edge(&mut b, caller, fake);
    }
    let graph = b.build(dir.path().to_string_lossy().into_owned());
    let mut cfg = Config::default();
    cfg.project.source_roots = vec!["crates".into()];
    cfg.architecture.goals = vec![goal(
        "Test",
        Attr::Maintainability,
        Some(Sub::Testability),
        &[],
    )];

    let out = assess(dir.path(), &cfg, Some(&graph));
    assert_eq!(out.len(), 1);
    let a = &out[0];
    assert_eq!(
        kpi_val(a, "testability_signals.modules_with_tests"),
        Some(1.0)
    );
    assert_eq!(
        kpi_val(a, "testability_signals.untested_high_fan_in"),
        Some(1.0)
    );
    assert!(
        !a.findings.iter().any(|f| f.contains("real_tested.rs")),
        "inline #[cfg(test)] module must not be flagged: {:?}",
        a.findings
    );
    assert!(
        a.findings
            .iter()
            .any(|f| f == "testability-untested-module:demo/src/comment_only.rs"),
        "comment/string lookalike must still be flagged: {:?}",
        a.findings
    );
}

#[path = "quality_goals_testability_tests.rs"]
mod quality_goals_testability_tests;
