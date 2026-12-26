use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use svelo_core::{
    Config, Graph, GraphBuilder, LayerConfig, LayerOrigin, ProjectConfig, QualityAttribute,
    QualitySubAttribute, Ref, ServiceTopology, Severity,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::service_portability::{
    MAX_FINDINGS, PortabilityFinding, PortabilityReport, analyze_portability,
};

const UNPINNED_K8S_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
spec:
  replicas: 2
  template:
    spec:
      containers:
        - name: web-latest
          image: nginx:latest # floating tag
        - name: cache-tagless
          image: redis
        - name: worker-registry-port
          image: registry.example.com:5000/team/worker
        - name: pinned-semver
          image: nginx:1.25.3 # pinned release
        - name: pinned-alpine
          image: postgres:16-alpine
        - name: pinned-digest
          image: ghcr.io/org/api@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
        - name: pinned-tag-and-digest
          image: my-app:v2.1.0@sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: lookalike-config
data:
  image: nginx:latest
"#;

const UNPINNED_COMPOSE_YAML: &str = r#"services:
  gateway:
    image: ghcr.io/org/gateway:latest # floating compose tag
  db:
    image: postgres # missing tag and digest
  search:
    image: opensearchproject/opensearch:2.18.0
  local-pinned:
    image: my-app:v2.1.0@sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789
"#;

const CLEAN_K8S_YAML: &str = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: clean-api
spec:
  replicas: 3
  template:
    spec:
      containers:
        - name: api
          image: my-app:v2.1.0@sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789
        - name: sidecar
          image: nginx:1.25.3
        - name: db-proxy
          image: postgres:16-alpine
"#;

const CLEAN_COMPOSE_YAML: &str = r#"services:
  api:
    image: my-app:v2.1.0@sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789
  db:
    image: postgres:16-alpine
"#;

const DOMAIN_SDK_FIXTURES: &[(&str, &str, &str)] = &[
    (
        "domain/s3_legacy.ts",
        "ts",
        "import AWS from \"aws-sdk\";\n",
    ),
    (
        "domain/s3_v3.ts",
        "ts",
        "import {\n  S3Client,\n} from \"@aws-sdk/client-s3\";\n",
    ),
    (
        "domain/gcp.ts",
        "ts",
        "import { Storage } from \"@google-cloud/storage\";\n",
    ),
    ("src/business/orders.py", "py", "import boto3\n"),
    (
        "core/errors.py",
        "py",
        "from botocore.exceptions import ClientError\n",
    ),
    (
        "core/gcp_client.py",
        "py",
        "from google.cloud import (\n    storage,\n)\n",
    ),
    (
        "domain/LegacyS3.java",
        "java",
        "import com.amazonaws.services.s3.AmazonS3;\nclass LegacyS3 {}\n",
    ),
    (
        "core/ModernS3.java",
        "java",
        "import software.amazon.awssdk.services.s3.S3Client;\nclass ModernS3 {}\n",
    ),
    (
        "domain/BlobStore.cs",
        "cs",
        "using Azure.Storage.Blobs;\nclass BlobStore {}\n",
    ),
    (
        "core/Bus.cs",
        "cs",
        "using Azure.Messaging.ServiceBus;\nclass Bus {}\n",
    ),
    (
        "core/bucket.go",
        "go",
        "package core\n\nimport (\n\t\"github.com/aws/aws-sdk-go/service/s3\"\n)\n",
    ),
];

const INFRA_SDK_FIXTURES: &[(&str, &str, &str)] = &[
    (
        "infra/s3_adapter.ts",
        "ts",
        "import { S3Client } from \"@aws-sdk/client-s3\";\n",
    ),
    (
        "adapters/BlobAdapter.cs",
        "cs",
        "using Azure.Storage.Blobs;\nclass BlobAdapter {}\n",
    ),
    (
        "cloud/gcp_store.py",
        "py",
        "from google.cloud import storage\n",
    ),
];

const AWS_DIRECT_TF: &str = r#"terraform {
  required_providers {
    aws = {
      source = "hashicorp/aws"
    }
  }
}

resource "aws_s3_bucket" "orders" {
  bucket = "orders-data"
}
"#;

const AZURE_DIRECT_TF: &str = r#"terraform {
  required_providers {
    azurerm = {
      source = "hashicorp/azurerm"
    }
  }
}

resource "azurerm_storage_account" "payments" {
  name = "paymentsacct"
}
"#;

const GCP_DIRECT_TF: &str = r#"terraform {
  required_providers {
    google = {
      source = "hashicorp/google"
    }
  }
}

resource "google_storage_bucket" "analytics" {
  name = "analytics-bkt"
}
"#;

const PORTABLE_K8S_TF: &str = r#"resource "kubernetes_deployment" "aws_proxy" {
  metadata {
    name = "aws-proxy"
  }
}

# resource "aws_s3_bucket" "commented_out" {}
"#;

const EXPECTED_UNPINNED: &[&str] = &[
    "nginx:latest",
    "redis",
    "registry.example.com:5000/team/worker",
    "ghcr.io/org/gateway:latest",
    "postgres",
];

const EXPECTED_PINNED: &[&str] = &[
    "1.25.3",
    "16-alpine",
    "2.18.0",
    "my-app:v2.1.0@sha256:",
    "lookalike-config",
];

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write fixture");
}

fn layer(
    name: &str,
    contains: &[&str],
    may_depend_on: &[&str],
    origin: LayerOrigin,
) -> LayerConfig {
    LayerConfig {
        name: name.to_string(),
        contains: contains.iter().map(|g| (*g).to_string()).collect(),
        may_depend_on: may_depend_on.iter().map(|g| (*g).to_string()).collect(),
        origin,
    }
}

fn graph_with_files(root: &Path, files: &[(&str, Option<&str>)], edges: &[(&str, &str)]) -> Graph {
    let mut builder = GraphBuilder::new();
    let mut ids = BTreeMap::new();
    for &(path, lang) in files {
        let id = builder.ensure_path(path, lang);
        ids.insert(path, id);
    }
    for &(from, to) in edges {
        let from_id = ids[from];
        let to_id = ids[to];
        builder
            .edge(
                from_id,
                to_id,
                Ref {
                    file: from.to_string(),
                    line: 1,
                    raw: format!("import {to}"),
                },
            )
            .expect("valid test edge");
    }
    builder.build(root.to_string_lossy().into_owned())
}

fn config_with_layers(layers: Vec<LayerConfig>, excludes: &[&str]) -> Config {
    Config {
        layers,
        project: ProjectConfig {
            exclude: excludes.iter().map(|p| (*p).to_string()).collect(),
            ..ProjectConfig::default()
        },
        ..Config::default()
    }
}

fn assert_valid_finding(finding: &PortabilityFinding, expected_rule: &str) {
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
            QualitySubAttribute::Adaptability | QualitySubAttribute::Replaceability
        ),
        "unexpected sub_attribute: {finding:?}"
    );
    assert_eq!(
        finding.sub_attribute.parent(),
        QualityAttribute::Portability,
        "{finding:?}"
    );
}

fn joined_details(findings: &[&PortabilityFinding]) -> String {
    findings
        .iter()
        .map(|f| format!("{} {} {}", f.id, f.service_or_file, f.message))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn unpinned_images_detected_in_k8s_and_compose_with_kpi() {
    let _: fn(&Path, &Graph, &ServiceTopology, &Config) -> PortabilityReport =
        crate::service_portability::analyze_portability;
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(dir.path(), "k8s/workloads.yaml", UNPINNED_K8S_YAML);
    write_file(dir.path(), "docker-compose.yml", UNPINNED_COMPOSE_YAML);
    let graph = graph_with_files(dir.path(), &[], &[]);

    let report = analyze_portability(
        dir.path(),
        &graph,
        &ServiceTopology::default(),
        &Config::default(),
    );
    let unpinned: Vec<&PortabilityFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "portability-unpinned-image")
        .collect();
    assert_eq!(
        unpinned.len(),
        5,
        "expected 5 unpinned findings: {report:?}"
    );
    assert_eq!(report.unpinned_images, 5);
    assert_eq!(report.cloud_sdk_in_domain, 0);
    assert_eq!(report.terraform_cloud_providers, 0);
    let unique_ids: BTreeSet<&str> = unpinned.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(unique_ids.len(), 5, "duplicate finding ids: {unpinned:?}");
    for finding in &unpinned {
        assert_valid_finding(finding, "portability-unpinned-image");
    }
    let combined = joined_details(&unpinned);
    for expected in EXPECTED_UNPINNED {
        assert!(
            combined.contains(expected),
            "missing `{expected}`:\n{combined}"
        );
    }
    for pinned in EXPECTED_PINNED {
        assert!(
            !combined.contains(pinned),
            "unexpected `{pinned}`:\n{combined}"
        );
    }
}

#[test]
fn cloud_sdk_imports_in_declared_domain_and_core_layers_detected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut graph_files = Vec::new();
    for &(rel, lang, body) in DOMAIN_SDK_FIXTURES.iter().chain(INFRA_SDK_FIXTURES) {
        write_file(dir.path(), rel, body);
        graph_files.push((rel, Some(lang)));
    }
    let graph = graph_with_files(dir.path(), &graph_files, &[]);
    let config = config_with_layers(
        vec![
            layer(
                "domain",
                &["domain/**", "src/business/**"],
                &["core"],
                LayerOrigin::Declared,
            ),
            layer("core", &["core/**"], &[], LayerOrigin::Declared),
            layer("infra", &["infra/**"], &["domain"], LayerOrigin::Declared),
            layer(
                "adapters",
                &["adapters/**"],
                &["domain"],
                LayerOrigin::Declared,
            ),
            layer("cloud", &["cloud/**"], &["domain"], LayerOrigin::Declared),
        ],
        &[],
    );

    let report = analyze_portability(dir.path(), &graph, &ServiceTopology::default(), &config);
    let sdk: Vec<&PortabilityFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "portability-cloud-sdk-in-domain")
        .collect();
    assert_eq!(sdk.len(), DOMAIN_SDK_FIXTURES.len(), "{report:?}");
    assert_eq!(report.cloud_sdk_in_domain, DOMAIN_SDK_FIXTURES.len());
    let unique_ids: BTreeSet<&str> = sdk.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(unique_ids.len(), sdk.len(), "duplicate ids: {sdk:?}");
    for finding in &sdk {
        assert_valid_finding(finding, "portability-cloud-sdk-in-domain");
    }
    let combined = joined_details(&sdk);
    for &(rel, _, _) in DOMAIN_SDK_FIXTURES {
        assert!(combined.contains(rel), "missing `{rel}`:\n{combined}");
    }
    for &(rel, _, _) in INFRA_SDK_FIXTURES {
        assert!(
            !combined.contains(rel),
            "infra file must not fire `{rel}`:\n{combined}"
        );
    }
}

#[test]
fn cloud_sdk_imports_in_derived_domain_and_core_layers_detected() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "api/handler.ts",
        "import { S3Client } from \"@aws-sdk/client-s3\";\n",
    );
    write_file(dir.path(), "domain/billing.py", "import boto3\n");
    write_file(
        dir.path(),
        "core/storage.ts",
        "import { S3Client } from \"@aws-sdk/client-s3\";\n",
    );
    let graph = graph_with_files(
        dir.path(),
        &[
            ("api/handler.ts", Some("ts")),
            ("domain/billing.py", Some("py")),
            ("core/storage.ts", Some("ts")),
        ],
        &[
            ("api/handler.ts", "domain/billing.py"),
            ("domain/billing.py", "core/storage.ts"),
        ],
    );
    let config = Config {
        derive_layers: true,
        layers: vec![],
        ..Config::default()
    };

    let report = analyze_portability(dir.path(), &graph, &ServiceTopology::default(), &config);
    let sdk: Vec<&PortabilityFinding> = report
        .findings
        .iter()
        .filter(|f| f.rule == "portability-cloud-sdk-in-domain")
        .collect();
    assert_eq!(
        sdk.len(),
        2,
        "expected derived domain & core findings: {report:?}"
    );
    assert_eq!(report.cloud_sdk_in_domain, 2);
    for finding in &sdk {
        assert_valid_finding(finding, "portability-cloud-sdk-in-domain");
    }
    let combined: String = sdk
        .iter()
        .map(|f| format!("{} {} {}", f.id, f.service_or_file, f.message))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined.contains("domain/billing.py"), "{combined}");
    assert!(combined.contains("core/storage.ts"), "{combined}");
    assert!(!combined.contains("api/handler.ts"), "{combined}");
}

#[test]
fn terraform_direct_cloud_providers_detected_and_kpis_reported() {
    let cases = [
        (
            "aws",
            "services/orders",
            "services/orders/main.tf",
            AWS_DIRECT_TF,
        ),
        (
            "azurerm",
            "services/payments",
            "services/payments/main.tf",
            AZURE_DIRECT_TF,
        ),
        (
            "google",
            "services/analytics",
            "services/analytics/main.tf",
            GCP_DIRECT_TF,
        ),
    ];

    for (provider, module_dir, rel, body) in cases {
        let dir = tempfile::tempdir().expect("tempdir");
        write_file(dir.path(), rel, body);
        let graph = graph_with_files(dir.path(), &[], &[]);

        let report = analyze_portability(
            dir.path(),
            &graph,
            &ServiceTopology::default(),
            &Config::default(),
        );
        let tf: Vec<&PortabilityFinding> = report
            .findings
            .iter()
            .filter(|f| f.rule == "portability-single-cloud-terraform")
            .collect();
        assert_eq!(
            tf.len(),
            1,
            "expected 1 terraform finding for `{provider}`: {report:?}"
        );
        assert_valid_finding(tf[0], "portability-single-cloud-terraform");
        let detail = format!("{} {} {}", tf[0].id, tf[0].service_or_file, tf[0].message);
        assert!(detail.contains(provider), "{detail}");
        assert!(detail.contains(module_dir), "{detail}");
        assert_eq!(report.terraform_cloud_providers, 1, "{provider}");
        assert_eq!(report.unpinned_images, 0, "{provider}");
        assert_eq!(report.cloud_sdk_in_domain, 0, "{provider}");
    }
}

#[test]
fn terraform_separated_infra_and_portable_providers_produce_no_findings() {
    let separated = tempfile::tempdir().expect("tempdir");
    write_file(separated.path(), "infra/aws/main.tf", AWS_DIRECT_TF);
    write_file(separated.path(), "adapters/gcp/main.tf", GCP_DIRECT_TF);
    let sep_graph = graph_with_files(separated.path(), &[], &[]);
    let sep_report = analyze_portability(
        separated.path(),
        &sep_graph,
        &ServiceTopology::default(),
        &Config::default(),
    );
    assert!(
        sep_report
            .findings
            .iter()
            .all(|f| f.rule != "portability-single-cloud-terraform"),
        "infra/adapters separation must not trigger: {sep_report:?}"
    );
    assert_eq!(sep_report.terraform_cloud_providers, 2);

    let portable = tempfile::tempdir().expect("tempdir");
    write_file(portable.path(), "deploy/main.tf", PORTABLE_K8S_TF);
    let port_graph = graph_with_files(portable.path(), &[], &[]);
    let port_report = analyze_portability(
        portable.path(),
        &port_graph,
        &ServiceTopology::default(),
        &Config::default(),
    );
    assert!(
        port_report.findings.is_empty(),
        "portable k8s provider must not trigger: {port_report:?}"
    );
    assert_eq!(port_report.terraform_cloud_providers, 0);
}

#[test]
fn lookalikes_comments_and_pinned_digest_images_do_not_trigger() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "domain/aws_notes.rs",
        "pub fn notes() -> &'static str {\n    \"aws-sdk migration notes\"\n}\n",
    );
    write_file(
        dir.path(),
        "domain/comments.rs",
        "// boto3\n/* import com.amazonaws.services.s3; */\npub fn ok() {}\n",
    );
    write_file(
        dir.path(),
        "domain/comments.py",
        "# import boto3\n# from google.cloud import storage\nDOC = \"botocore\"\n",
    );
    write_file(
        dir.path(),
        "domain/comments.ts",
        "// import { S3Client } from \"@aws-sdk/client-s3\";\nexport const MSG = \"@google-cloud/storage\";\n",
    );
    write_file(dir.path(), "k8s/clean.yaml", CLEAN_K8S_YAML);
    write_file(dir.path(), "docker-compose.yml", CLEAN_COMPOSE_YAML);
    write_file(dir.path(), "deploy/lookalike.tf", PORTABLE_K8S_TF);
    let graph = graph_with_files(
        dir.path(),
        &[
            ("domain/aws_notes.rs", Some("rs")),
            ("domain/comments.rs", Some("rs")),
            ("domain/comments.py", Some("py")),
            ("domain/comments.ts", Some("ts")),
        ],
        &[],
    );
    let config = config_with_layers(
        vec![layer("domain", &["domain/**"], &[], LayerOrigin::Declared)],
        &[],
    );

    let report = analyze_portability(dir.path(), &graph, &ServiceTopology::default(), &config);
    assert!(
        report.findings.is_empty(),
        "lookalikes, comments, and pinned digest images must not trigger: {report:?}"
    );
    assert_eq!(report.unpinned_images, 0);
    assert_eq!(report.cloud_sdk_in_domain, 0);
    assert_eq!(report.terraform_cloud_providers, 0);
}

#[test]
fn excludes_from_config_are_respected_across_all_portability_checks() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(dir.path(), "vendor/k8s/deploy.yaml", UNPINNED_K8S_YAML);
    write_file(dir.path(), "vendor/domain/aws.py", "import boto3\n");
    write_file(dir.path(), "vendor/tf/main.tf", AWS_DIRECT_TF);
    write_file(dir.path(), "k8s/clean.yaml", CLEAN_K8S_YAML);

    let graph = graph_with_files(dir.path(), &[("vendor/domain/aws.py", Some("py"))], &[]);
    let config = config_with_layers(
        vec![layer(
            "domain",
            &["vendor/domain/**"],
            &[],
            LayerOrigin::Declared,
        )],
        &["vendor/**"],
    );

    let report = analyze_portability(dir.path(), &graph, &ServiceTopology::default(), &config);
    assert!(
        report.findings.is_empty(),
        "excluded paths must not produce findings: {report:?}"
    );
    assert_eq!(report.unpinned_images, 0);
    assert_eq!(report.cloud_sdk_in_domain, 0);
    assert_eq!(report.terraform_cloud_providers, 0);
    assert_eq!(report.truncated_findings, 0);
}

#[cfg(unix)]
#[test]
fn symlink_manifests_sources_and_terraform_are_refused_and_diagnosed() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("root tempdir");
    let outside = tempfile::tempdir().expect("outside tempdir");
    let ext_yaml = outside.path().join("deploy.yaml");
    let ext_py = outside.path().join("sdk.py");
    let ext_tf = outside.path().join("main.tf");
    fs::write(&ext_yaml, UNPINNED_K8S_YAML).expect("write external yaml");
    fs::write(&ext_py, "import boto3\n").expect("write external py");
    fs::write(&ext_tf, AWS_DIRECT_TF).expect("write external tf");

    for sub in ["k8s", "domain", "services"] {
        fs::create_dir_all(root.path().join(sub)).expect("create subdir");
    }
    symlink(&ext_yaml, root.path().join("k8s/escape.yaml")).expect("yaml symlink");
    symlink(&ext_py, root.path().join("domain/escape.py")).expect("py symlink");
    symlink(&ext_tf, root.path().join("services/escape.tf")).expect("tf symlink");
    symlink(outside.path(), root.path().join("linked-dir")).expect("dir symlink");

    let graph = graph_with_files(root.path(), &[("domain/escape.py", Some("py"))], &[]);
    let config = config_with_layers(
        vec![layer("domain", &["domain/**"], &[], LayerOrigin::Declared)],
        &[],
    );
    let report = analyze_portability(root.path(), &graph, &ServiceTopology::default(), &config);
    assert!(
        report.findings.is_empty(),
        "symlinked files must never produce findings: {report:?}"
    );
    assert_eq!(report.unpinned_images, 0);
    assert_eq!(report.cloud_sdk_in_domain, 0);
    assert_eq!(report.terraform_cloud_providers, 0);
    assert!(
        !report.diagnostics.is_empty(),
        "refused symlinks must emit diagnostics: {report:?}"
    );
}

#[test]
fn oversized_and_flow_bomb_files_are_guarded_with_diagnostics() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut oversized_yaml = String::from(
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: huge\nspec:\n  template:\n    spec:\n      containers:\n        - name: app\n          image: nginx:latest\n",
    );
    oversized_yaml.push_str(&"# padding line for size guard\n".repeat(40_000));
    write_file(dir.path(), "k8s/oversized.yaml", &oversized_yaml);

    let flow_bomb = format!("{}{}\n", "[".repeat(12_000), "]".repeat(12_000));
    write_file(dir.path(), "k8s/flow-bomb.yaml", &flow_bomb);

    let mut oversized_py = "# padding line for source size guard\n".repeat(30_000);
    oversized_py.push_str("import boto3\n");
    write_file(dir.path(), "domain/huge.py", &oversized_py);

    write_file(
        dir.path(),
        "k8s/valid.yaml",
        "apiVersion: apps/v1\nkind: Pod\nmetadata:\n  name: ok\nspec:\n  containers:\n    - name: app\n      image: nginx:latest\n",
    );
    let graph = graph_with_files(dir.path(), &[("domain/huge.py", Some("py"))], &[]);
    let config = config_with_layers(
        vec![layer("domain", &["domain/**"], &[], LayerOrigin::Declared)],
        &[],
    );

    let report = analyze_portability(dir.path(), &graph, &ServiceTopology::default(), &config);
    assert_eq!(
        report.findings.len(),
        1,
        "only valid manifest should produce finding: {report:?}"
    );
    assert_valid_finding(&report.findings[0], "portability-unpinned-image");
    assert_eq!(report.unpinned_images, 1);
    assert_eq!(report.cloud_sdk_in_domain, 0);
    assert!(
        report.diagnostics.len() >= 3,
        "expected diagnostics for oversized yaml, flow bomb, and oversized source: {:?}",
        report.diagnostics
    );
}

#[test]
fn findings_are_deterministically_sorted_and_capped_with_overflow_notice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let containers_per_file = 20usize;
    let num_files = (MAX_FINDINGS / containers_per_file) + 2;
    let expected_total = num_files * containers_per_file;

    for idx in 0..num_files {
        let mut yaml = format!(
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: deploy-{idx:03}\nspec:\n  template:\n    spec:\n      containers:\n"
        );
        for c in 0..containers_per_file {
            yaml.push_str(&format!(
                "        - name: c-{c:02}\n          image: example/svc-{c:02}:latest\n"
            ));
        }
        write_file(dir.path(), &format!("k8s/d-{idx:03}.yaml"), &yaml);
    }

    let graph = graph_with_files(dir.path(), &[], &[]);
    let topo = ServiceTopology::default();
    let cfg = Config::default();
    let first = analyze_portability(dir.path(), &graph, &topo, &cfg);
    let second = analyze_portability(dir.path(), &graph, &topo, &cfg);
    assert_eq!(first, second, "results must be deterministic across runs");
    assert_eq!(first.findings.len(), MAX_FINDINGS);
    assert!(first.truncated_findings > 0);
    assert_eq!(first.truncated_findings, expected_total - MAX_FINDINGS);
    assert_eq!(first.unpinned_images, expected_total);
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
fn scales_linearly_with_manifests_and_domain_files() {
    let build = |manifests: usize, containers: usize, domain_files: usize| {
        let dir = tempfile::tempdir().expect("tempdir");
        for m in 0..manifests {
            let mut yaml = format!(
                "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: svc-{m:03}\nspec:\n  template:\n    spec:\n      containers:\n"
            );
            for c in 0..containers {
                let image = if c == 0 {
                    "example/app:latest"
                } else {
                    "example/app:1.2.3"
                };
                yaml.push_str(&format!(
                    "        - name: c-{c:02}\n          image: {image}\n"
                ));
            }
            write_file(dir.path(), &format!("k8s/m-{m:03}.yaml"), &yaml);
        }
        let mut owned_paths = Vec::with_capacity(domain_files);
        for d in 0..domain_files {
            let rel = format!("domain/mod_{d:03}.py");
            write_file(dir.path(), &rel, "# note\nimport boto3\n");
            owned_paths.push(rel);
        }
        let refs: Vec<(&str, Option<&str>)> = owned_paths
            .iter()
            .map(|p| (p.as_str(), Some("py")))
            .collect();
        let graph = graph_with_files(dir.path(), &refs, &[]);
        (dir, graph)
    };

    let (small_dir, small_graph) = build(8, 4, 8);
    let (large_dir, large_graph) = build(16, 8, 32);
    let topo = ServiceTopology::default();
    let cfg = config_with_layers(
        vec![layer("domain", &["domain/**"], &[], LayerOrigin::Declared)],
        &[],
    );
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_portability(small_dir.path(), &small_graph, &topo, &cfg);
            assert_eq!(r.unpinned_images, 8);
            assert_eq!(r.cloud_sdk_in_domain, 8);
        },
        || {
            let r = analyze_portability(large_dir.path(), &large_graph, &topo, &cfg);
            assert_eq!(r.unpinned_images, 16);
            assert_eq!(r.cloud_sdk_in_domain, 32);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 10.0,
        "4x manifests*containers and domain files should scale linearly, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}

#[test]
fn scales_linearly_with_single_line_length() {
    let build = |repeats: usize| {
        let dir = tempfile::tempdir().expect("tempdir");
        let comment_line = format!(
            "// {}\n",
            "import boto3; import AWS from \"aws-sdk\"; ".repeat(repeats)
        );
        let literal_line = format!(
            "const note = \"{}\";\n",
            "@aws-sdk/client-s3 @google-cloud/storage ".repeat(repeats)
        );
        let content = format!("{comment_line}{literal_line}import AWS from \"aws-sdk\";\n");
        let mut owned_paths = Vec::new();
        for idx in 0..4 {
            let rel = format!("domain/long_{idx}.ts");
            write_file(dir.path(), &rel, &content);
            owned_paths.push(rel);
        }
        let refs: Vec<(&str, Option<&str>)> = owned_paths
            .iter()
            .map(|p| (p.as_str(), Some("ts")))
            .collect();
        let graph = graph_with_files(dir.path(), &refs, &[]);
        (dir, graph)
    };

    let (small_dir, small_graph) = build(2_000);
    let (large_dir, large_graph) = build(4_000);
    let topo = ServiceTopology::default();
    let cfg = config_with_layers(
        vec![layer("domain", &["domain/**"], &[], LayerOrigin::Declared)],
        &[],
    );
    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_portability(small_dir.path(), &small_graph, &topo, &cfg);
            assert_eq!(r.cloud_sdk_in_domain, 4);
        },
        || {
            let r = analyze_portability(large_dir.path(), &large_graph, &topo, &cfg);
            assert_eq!(r.cloud_sdk_in_domain, 4);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 3.5,
        "2x single-line length should scale linearly, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}
