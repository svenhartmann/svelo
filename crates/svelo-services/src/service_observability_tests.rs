use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use svelo_core::{
    Config, ProjectConfig, QualityAttribute, QualitySubAttribute, Service, ServiceTopology,
    Severity,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::service_observability::{
    MAX_FINDINGS, ObservabilityFinding, ObservabilityReport, analyze_observability,
};

const PLAIN_COMPOSE_YAML: &str = r#"services:
  orders:
    build: ./services/orders
    ports:
      - "8080:8080"
"#;

const TELEMETRY_COMPOSE_YAML: &str = r#"services:
  api-otlp:
    build: ./services/api-otlp
    environment:
      - OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4317
  worker-tracing:
    build: ./services/worker-tracing
  analytics-metrics:
    build: ./services/analytics-metrics
"#;

const PROMETHEUS_K8S_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: billing-prom
spec:
  replicas: 2
  template:
    metadata:
      annotations:
        prometheus.io/scrape: "true"
        prometheus.io/port: "9090"
    spec:
      containers:
        - name: billing-prom
          image: example/billing:1.0.0
          ports:
            - name: metrics
              containerPort: 9090
"#;

const CUSTOM_CLASSIFICATION_TOML: &str = r#"
[[security.data_classification.tables]]
table = "patients"
columns = ["medical_record_ref"]
classification = "pii"

[[security.data_classification.tables]]
table = "catalog"
columns = ["display_label"]
classification = "public"

[[security.data_classification.indices]]
index = "citizens-idx"
fields = ["citizen_fiscal_code"]
classification = "confidential"
"#;

const RUST_PII_LOGS_SRC: &str = r#"fn handle(password: &str, secret_key: &str, credit_card: &str) {
    log::info!("login failed for {}", password);
    tracing::warn!(secret_key, "retrying");
    tracing::error!(
        "account rejected: {}",
        credit_card
    );
}
"#;

const TS_PII_LOGS_SRC: &str = r#"export function login(access_token: string, passwd: string, credit_card: string) {
  logger.error("bad auth", access_token);
  console.log(passwd);
  console.warn("card", credit_card);
  console.error("tok", access_token);
}
"#;

const RUST_LOOKALIKES_SRC: &str = r#"fn check(secret_count: usize, password_length: usize, password: &str) {
    log::info!("secrets={}", secret_count);
    tracing::debug!("len={}", password_length);
    validate_password(password);
    // logger.info(password);
    /* tracing::error!("{}", password); */
    log::info!("password validation failed");
    tracing::warn!("rotate secret_key and access_token soon");
}
"#;

const TS_LOOKALIKES_SRC: &str = r#"export function check(tokenizer: string, has_token: boolean, password: string, secret_key: string) {
  logger.info("tok", tokenizer);
  console.log("auth", has_token);
  hash_secret(secret_key, password);
  // logger.info(password)
  /* console.error(secret_key) */
  logger.warn("please rotate your secret_key and access_token");
  console.error("invalid iban or credit_card format");
}
"#;

const PY_LOOKALIKES_SRC: &str = r#"def check(iban_valid, ssn, iban):
    logging.info("valid=%s", iban_valid)
    mask_iban(iban, ssn)
    # logging.info(ssn)
    logging.warning("ssn cannot be empty")
"#;

const BUILTIN_PII_EXPECTED: &[&str] = &[
    "services/rust-svc/src/auth.rs",
    "services/web-svc/src/login.ts",
    "services/py-svc/billing.py",
    "services/go-svc/user.go",
    "services/jvm-svc/Audit.java",
    "password",
    "passwd",
    "secret_key",
    "access_token",
    "credit_card",
    "iban",
    "ssn",
];

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write fixture");
}

fn make_service(id: &str, build_context: &str, compose_file: &str) -> Service {
    Service {
        id: id.to_string(),
        name: id.to_string(),
        compose_file: compose_file.to_string(),
        build_context: Some(build_context.to_string()),
        networks: vec![],
        profiles: vec![],
        project: None,
    }
}

fn config_with_excludes(patterns: &[&str]) -> Config {
    Config {
        project: ProjectConfig {
            exclude: patterns.iter().map(|p| (*p).to_string()).collect(),
            ..ProjectConfig::default()
        },
        ..Config::default()
    }
}

fn assert_valid_finding(finding: &ObservabilityFinding, expected_rule: &str) {
    assert!(!finding.id.is_empty(), "empty id: {finding:?}");
    assert_eq!(finding.rule, expected_rule, "rule mismatch: {finding:?}");
    assert!(
        !finding.service_or_file.is_empty(),
        "empty service_or_file: {finding:?}"
    );
    assert!(!finding.message.is_empty(), "empty message: {finding:?}");
    match expected_rule {
        "observability-missing-telemetry-evidence" => {
            assert_eq!(finding.severity, Severity::Info, "{finding:?}");
            assert_eq!(
                finding.sub_attribute,
                QualitySubAttribute::Operability,
                "{finding:?}"
            );
            assert_eq!(
                finding.sub_attribute.parent(),
                QualityAttribute::Reliability,
                "{finding:?}"
            );
            assert!(
                finding.heuristic,
                "missing telemetry must be explicitly marked heuristic: {finding:?}"
            );
        }
        "observability-pii-in-logs" => {
            assert_eq!(finding.severity, Severity::Warning, "{finding:?}");
            assert_eq!(
                finding.sub_attribute,
                QualitySubAttribute::Confidentiality,
                "{finding:?}"
            );
            assert_eq!(
                finding.sub_attribute.parent(),
                QualityAttribute::Security,
                "{finding:?}"
            );
            assert!(!finding.heuristic, "{finding:?}");
        }
        other => panic!("unexpected rule `{other}`"),
    }
}

#[test]
fn missing_telemetry_evidence_flagged_as_info_heuristic_for_uninstrumented_service() {
    let _: fn(&Path, &ServiceTopology, &Config) -> ObservabilityReport =
        crate::service_observability::analyze_observability;
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(dir.path(), "docker-compose.yml", PLAIN_COMPOSE_YAML);
    write_file(
        dir.path(),
        "services/orders/src/main.rs",
        "fn main() {\n    println!(\"orders ready\");\n}\n",
    );
    let topology = ServiceTopology {
        services: vec![make_service(
            "orders",
            "services/orders",
            "docker-compose.yml",
        )],
        ..ServiceTopology::default()
    };

    let report = analyze_observability(dir.path(), &topology, &Config::default());
    let missing: Vec<&ObservabilityFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "observability-missing-telemetry-evidence")
        .collect();
    assert_eq!(
        missing.len(),
        1,
        "expected 1 missing-telemetry finding: {report:?}"
    );
    assert_valid_finding(missing[0], "observability-missing-telemetry-evidence");
    let detail = format!(
        "{} {} {}",
        missing[0].id, missing[0].service_or_file, missing[0].message
    );
    assert!(detail.contains("orders"), "{detail}");
}

#[test]
fn telemetry_evidence_in_manifests_or_imports_suppresses_missing_telemetry() {
    let dir = tempfile::tempdir().expect("tempdir");
    for (rel, body) in [
        ("docker-compose.yml", TELEMETRY_COMPOSE_YAML),
        ("k8s/billing-prom.yaml", PROMETHEUS_K8S_YAML),
        ("services/api-otlp/src/main.rs", "fn main() {}\n"),
        ("services/billing-prom/src/main.rs", "fn main() {}\n"),
        (
            "services/worker-tracing/src/main.rs",
            "use tracing::info;\nfn main() { info!(\"started\"); }\n",
        ),
        (
            "services/analytics-metrics/app.py",
            "from prometheus_client import Counter\nREQUESTS = Counter('req_total', 'total')\n",
        ),
    ] {
        write_file(dir.path(), rel, body);
    }
    let topology = ServiceTopology {
        services: vec![
            make_service("api-otlp", "services/api-otlp", "docker-compose.yml"),
            make_service(
                "billing-prom",
                "services/billing-prom",
                "k8s/billing-prom.yaml",
            ),
            make_service(
                "worker-tracing",
                "services/worker-tracing",
                "docker-compose.yml",
            ),
            make_service(
                "analytics-metrics",
                "services/analytics-metrics",
                "docker-compose.yml",
            ),
        ],
        ..ServiceTopology::default()
    };

    let report = analyze_observability(dir.path(), &topology, &Config::default());
    let missing: Vec<&ObservabilityFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "observability-missing-telemetry-evidence")
        .collect();
    assert!(
        missing.is_empty(),
        "instrumented services must not trigger missing-telemetry: {missing:?}"
    );
}

#[test]
fn pii_in_logs_detects_builtin_sensitive_identifiers_across_log_sinks() {
    let dir = tempfile::tempdir().expect("tempdir");
    for (rel, body) in [
        ("services/rust-svc/src/auth.rs", RUST_PII_LOGS_SRC),
        ("services/web-svc/src/login.ts", TS_PII_LOGS_SRC),
        (
            "services/py-svc/billing.py",
            "def pay(iban):\n    logging.info(\"transfer %s\", iban)\n",
        ),
        (
            "services/go-svc/user.go",
            "package user\nfunc lookup(ssn string) {\n\tslog.Error(\"lookup\", \"ssn\", ssn)\n}\n",
        ),
        (
            "services/jvm-svc/Audit.java",
            "class Audit { void run(String password) { Log.info(\"reset \" + password); } }\n",
        ),
    ] {
        write_file(dir.path(), rel, body);
    }

    let report = analyze_observability(dir.path(), &ServiceTopology::default(), &Config::default());
    let pii: Vec<&ObservabilityFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "observability-pii-in-logs")
        .collect();
    assert_eq!(
        pii.len(),
        10,
        "expected 10 PII-in-logs findings: {report:?}"
    );
    let unique_ids: BTreeSet<&str> = pii.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(unique_ids.len(), pii.len(), "duplicate ids: {pii:?}");
    for finding in &pii {
        assert_valid_finding(finding, "observability-pii-in-logs");
    }
    let combined: String = pii
        .iter()
        .map(|f| format!("{} {} {}", f.id, f.service_or_file, f.message))
        .collect::<Vec<_>>()
        .join("\n");
    for expected in BUILTIN_PII_EXPECTED {
        assert!(
            combined.contains(expected),
            "missing `{expected}` in:\n{combined}"
        );
    }
}

#[test]
fn pii_in_logs_detects_custom_data_classification_fields_from_config() {
    let config: Config =
        toml::from_str(CUSTOM_CLASSIFICATION_TOML).expect("valid custom classification config");
    assert!(config.security.validate().is_ok());
    assert_eq!(config.security.data_classification.tables.len(), 2);
    assert_eq!(config.security.data_classification.indices.len(), 1);

    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "services/health/src/intake.rs",
        "fn intake(medical_record_ref: &str, display_label: &str) {\n    tracing::info!(\"record {}\", medical_record_ref);\n    log::info!(\"label {}\", display_label);\n}\n",
    );
    write_file(
        dir.path(),
        "services/registry/src/search.ts",
        "export function find(citizen_fiscal_code: string) {\n  console.error(\"lookup\", citizen_fiscal_code);\n}\n",
    );

    let default_report =
        analyze_observability(dir.path(), &ServiceTopology::default(), &Config::default());
    assert!(
        default_report.findings.is_empty(),
        "custom fields must not fire without config classification: {default_report:?}"
    );

    let report = analyze_observability(dir.path(), &ServiceTopology::default(), &config);
    let pii: Vec<&ObservabilityFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "observability-pii-in-logs")
        .collect();
    assert_eq!(
        pii.len(),
        2,
        "expected 2 custom-classified PII findings: {report:?}"
    );
    for finding in &pii {
        assert_valid_finding(finding, "observability-pii-in-logs");
    }
    let combined: String = pii
        .iter()
        .map(|f| format!("{} {} {}", f.id, f.service_or_file, f.message))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined.contains("medical_record_ref"), "{combined}");
    assert!(combined.contains("citizen_fiscal_code"), "{combined}");
    assert!(
        !combined.contains("display_label"),
        "public classification must not trigger PII-in-logs: {combined}"
    );
}

#[test]
fn lookalikes_non_log_calls_comments_and_plain_literals_do_not_trigger() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "services/clean/src/lookalikes.rs",
        RUST_LOOKALIKES_SRC,
    );
    write_file(
        dir.path(),
        "services/clean/src/lookalikes.ts",
        TS_LOOKALIKES_SRC,
    );
    write_file(
        dir.path(),
        "services/clean/lookalikes.py",
        PY_LOOKALIKES_SRC,
    );

    let report = analyze_observability(dir.path(), &ServiceTopology::default(), &Config::default());
    assert!(
        report.findings.is_empty(),
        "lookalikes, non-log calls, comments, and plain format literals must not trigger: {report:?}"
    );
}

#[test]
fn excludes_from_config_are_respected_during_observability_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "vendor/legacy.rs",
        "fn f(password: &str) { log::error!(\"{}\", password); }\n",
    );
    write_file(
        dir.path(),
        "services/app/tests/fixture.rs",
        "fn t(ssn: &str) { tracing::error!(\"{}\", ssn); }\n",
    );
    write_file(
        dir.path(),
        "services/app/src/main.rs",
        "fn main() { log::info!(\"ok\"); }\n",
    );

    let config = config_with_excludes(&["vendor/**", "**/tests/**"]);
    let report = analyze_observability(dir.path(), &ServiceTopology::default(), &config);
    assert!(
        report.findings.is_empty(),
        "excluded paths must not produce findings: {report:?}"
    );
    assert_eq!(report.truncated_findings, 0);
}

#[cfg(unix)]
#[test]
fn symlink_files_and_directories_are_refused_and_diagnosed() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("root tempdir");
    let outside = tempfile::tempdir().expect("outside tempdir");
    let external = outside.path().join("secret.rs");
    fs::write(
        &external,
        "fn leak(password: &str) { log::error!(\"{}\", password); }\n",
    )
    .expect("write external file");
    fs::create_dir_all(root.path().join("services/app")).expect("create dir");
    symlink(&external, root.path().join("services/app/escape.rs")).expect("file symlink");
    symlink(outside.path(), root.path().join("services/linked-dir")).expect("dir symlink");

    let report =
        analyze_observability(root.path(), &ServiceTopology::default(), &Config::default());
    assert!(
        report.findings.is_empty(),
        "symlinked sources must never produce findings: {report:?}"
    );
    assert!(
        !report.diagnostics.is_empty(),
        "refused symlink must emit a diagnostic, not a silent skip: {report:?}"
    );
}

#[test]
fn oversized_source_file_is_skipped_with_diagnostic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut huge = "// padding line to exceed file size cap\n".repeat(30_000);
    huge.push_str("fn leak(password: &str) { log::error!(\"{}\", password); }\n");
    write_file(dir.path(), "services/huge/src/big.rs", &huge);
    write_file(
        dir.path(),
        "services/ok/src/handler.rs",
        "fn ok(ssn: &str) { log::error!(\"{}\", ssn); }\n",
    );

    let report = analyze_observability(dir.path(), &ServiceTopology::default(), &Config::default());
    assert_eq!(
        report.findings.len(),
        1,
        "only normal-sized file should produce a finding: {report:?}"
    );
    assert_valid_finding(&report.findings[0], "observability-pii-in-logs");
    assert!(
        report.findings[0]
            .service_or_file
            .contains("services/ok/src/handler.rs"),
        "{:?}",
        report.findings[0]
    );
    assert!(
        !report.diagnostics.is_empty(),
        "oversized file must emit a diagnostic: {:?}",
        report.diagnostics
    );
}

#[test]
fn findings_are_deterministically_sorted_and_capped_with_overflow_notice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lines_per_file = 25usize;
    let num_files = (MAX_FINDINGS / lines_per_file) + 2;
    let expected_total = num_files * lines_per_file;

    for idx in 0..num_files {
        let mut src = String::from("fn emit(password: &str) {\n");
        for line in 0..lines_per_file {
            src.push_str(&format!(
                "    log::error!(\"line {line}: {{}}\", password);\n"
            ));
        }
        src.push_str("}\n");
        write_file(dir.path(), &format!("services/s-{idx:03}/src/log.rs"), &src);
    }

    let first = analyze_observability(dir.path(), &ServiceTopology::default(), &Config::default());
    let second = analyze_observability(dir.path(), &ServiceTopology::default(), &Config::default());
    assert_eq!(first, second, "results must be deterministic across runs");
    assert_eq!(first.findings.len(), MAX_FINDINGS);
    assert!(first.truncated_findings > 0);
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
fn scales_linearly_with_file_count() {
    let build = |files: usize| {
        let dir = tempfile::tempdir().expect("tempdir");
        for idx in 0..files {
            let mut src = String::from("fn run(tokenizer: &str, password: &str) {\n");
            for i in 0..30 {
                src.push_str(&format!("    logger.info(\"step {i}\", tokenizer);\n"));
            }
            src.push_str("    logger.error(\"fail\", password);\n}\n");
            write_file(dir.path(), &format!("services/f-{idx:03}/src/app.ts"), &src);
        }
        dir
    };

    let small_dir = build(16);
    let large_dir = build(64);
    let topo = ServiceTopology::default();
    let cfg = Config::default();
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_observability(small_dir.path(), &topo, &cfg);
            assert_eq!(r.findings.len(), 16);
        },
        || {
            let r = analyze_observability(large_dir.path(), &topo, &cfg);
            assert_eq!(r.findings.len(), 64);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 10.0,
        "4x file count should scale linearly, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}

#[test]
fn scales_linearly_with_single_line_length() {
    let build = |repeats: usize| {
        let dir = tempfile::tempdir().expect("tempdir");
        let literal_line = format!(
            "const s = \"{}\";\n",
            "logger.info(password) ".repeat(repeats)
        );
        let call_line = format!("logger.info({}password);\n", "tokenizer, ".repeat(repeats));
        let content = format!("{literal_line}{call_line}");
        for idx in 0..4 {
            write_file(
                dir.path(),
                &format!("services/long-{idx}/src/app.ts"),
                &content,
            );
        }
        dir
    };

    let small_dir = build(2_000);
    let large_dir = build(4_000);
    let topo = ServiceTopology::default();
    let cfg = Config::default();
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_observability(small_dir.path(), &topo, &cfg);
            assert_eq!(r.findings.len(), 4);
        },
        || {
            let r = analyze_observability(large_dir.path(), &topo, &cfg);
            assert_eq!(r.findings.len(), 4);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 3.5,
        "2x single-line length should scale linearly, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}
