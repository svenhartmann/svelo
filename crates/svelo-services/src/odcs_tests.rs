//! Tests for ODCS v3.x discovery, parsing, lookalikes, diagnostics, correlation,
//! baseline comparison, project sets and linear-time line scanning (ADR 0027).
use crate::odcs_changes::{compare_odcs_baseline, save_odcs_baseline};
use crate::services::{analyze_service_set, analyze_services};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
}

const SAMPLE_ODCS: &str = r#"# Order contract
apiVersion: v3.2.0
kind: DataContract
id: urn:datacontract:shop:orders
name: orders_contract # trailing comment
version: 1.0.0
status: active
domain: checkout
description:
  purpose: Web-shop orders exposed for billing and analytics.
ai_context:
  instructions: Use order_total for gross revenue reporting.
servers:
  - server: prod_pg
    type: postgresql
    environment: prod
    database: shop
    schema: public
team:
  name: checkout-team
  members:
    - username: alice@example.com
      role: Data Owner
roles:
  - role: analytics_reader
    access: read
schema:
  - name:
      orders
    physicalType: table
    properties:
      - name: order_id
        logicalType: string
        physicalType: varchar(36)
        primaryKey: true
        nullable: false
      - name: customer_id
        logicalType: string
        required: true
        classification: pii
      - name: order_total
        logicalType: decimal
        semanticRole: measure
        quality:
          - type: nonNegative
            mustBe: "true"
quality:
  - type: freshness
    description: Updated hourly
    mustBeLessThan: 1 hour
slaProperties:
  - property: latency
    value: 60
    unit: seconds
"#;

#[test]
fn parses_odcs_v3_with_wrapped_lines_and_correlates_ddl_and_accesses() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "compose.yaml",
        r#"services:
  orders-svc:
    build: ./orders
    environment:
      DATABASE_URL: postgres://db:5432/shop
  billing-svc:
    build: ./billing
    environment:
      DATABASE_URL: postgres://db:5432/shop
  db:
    image: postgres:16
"#,
    );
    write(dir.path(), "orders/contracts/orders.odcs.yaml", SAMPLE_ODCS);
    write(
        dir.path(),
        "orders/migrations/V1__orders.sql",
        r#"CREATE TABLE public.orders (
    order_id VARCHAR(36) PRIMARY KEY,
    customer_id VARCHAR(36) NULL
);"#,
    );
    write(
        dir.path(),
        "billing/BillingRepo.cs",
        r#"class BillingRepo {
    void Run(System.Data.IDbConnection c) {
        c.Query("SELECT order_id FROM orders");
        c.Execute("UPDATE orders SET customer_id = 'x'");
    }
}"#,
    );

    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(report.data_contracts.contracts.len(), 1);
    let c = &report.data_contracts.contracts[0];
    assert_eq!(c.id, "urn:datacontract:shop:orders");
    assert_eq!(c.name, "orders_contract");
    assert_eq!(c.api_version, "v3.2.0");
    assert_eq!(c.domain.as_deref(), Some("checkout"));
    assert_eq!(c.service.as_deref(), Some("compose.yaml::orders-svc"));
    assert_eq!(c.line, 3);
    assert_eq!(
        c.servers[0].matched_datastore.as_deref(),
        Some("compose.yaml::db")
    );
    assert_eq!(
        c.team.as_ref().unwrap().name.as_deref(),
        Some("checkout-team")
    );
    assert_eq!(c.sla.len(), 1);
    assert_eq!(c.quality.len(), 2);
    assert!(c.ai_context.as_deref().unwrap().contains("gross revenue"));

    let obj = &c.objects[0];
    assert_eq!(obj.name, "orders");
    // Wrapped YAML `name:\n  orders` points to the declaring value line (29).
    assert_eq!(obj.line, 29);
    assert_eq!(obj.matched_tables, vec!["compose.yaml::orders-svc::orders"]);
    assert_eq!(obj.consumers, vec!["compose.yaml::billing-svc"]);
    assert_eq!(obj.writers, vec!["compose.yaml::billing-svc"]);

    let kinds: Vec<(&str, &str)> = report
        .data_contracts
        .findings
        .iter()
        .map(|f| (f.kind.as_str(), f.subject.as_str()))
        .collect();
    assert!(kinds.contains(&("contract_column_drift", "orders.order_total")));
    assert!(kinds.contains(&("contract_column_drift", "orders.customer_id")));
    assert!(kinds.contains(&("contract_undeclared_writer", "orders")));
}

#[test]
fn rejects_lookalikes_without_contracts_or_diagnostics() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "k8s/deploy.yaml",
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n",
    );
    write(
        dir.path(),
        "api/openapi.yaml",
        "openapi: 3.1.0\ninfo:\n  title: DataContract API\n  version: 1.0\npaths: {}\n",
    );
    write(
        dir.path(),
        "events/asyncapi.yaml",
        "asyncapi: 3.0.0\ninfo:\n  title: DataContract Events\n  version: 1.0\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert!(report.data_contracts.is_empty());
    assert!(report.complete);
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("data_contracts")
    );
}

#[test]
fn emits_diagnostics_for_unsupported_versions_and_unread_forms() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "contracts/old_v2.yaml",
        "apiVersion: v2.2.2\nkind: DataContract\nid: legacy\n",
    );
    write(
        dir.path(),
        "contracts/broken.yaml",
        "kind: DataContract\napiVersion: v3.1.0\nschema: [unterminated\n",
    );
    write(
        dir.path(),
        "contracts/missing_id.yaml",
        "apiVersion: v3.1.0\nkind: DataContract\nschema: not_a_list\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert!(!report.complete);
    let msgs: Vec<&str> = report
        .data_contracts
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("Unsupported ODCS apiVersion"))
    );
    assert!(msgs.iter().any(|m| m.contains("could not be parsed")));
    assert!(msgs.iter().any(|m| m.contains("missing `id`")));
    assert!(msgs.iter().any(|m| m.contains("`schema` is not a list")));
}

#[test]
fn detects_missing_table_deprecated_usage_and_shared_contract_enrichment() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "compose.yaml",
        r#"services:
  a:
    build: ./a
    environment:
      DATABASE_URL: postgres://db:5432/app
  b:
    build: ./b
    environment:
      DATABASE_URL: postgres://db:5432/app
  db:
    image: postgres:16
"#,
    );
    write(
        dir.path(),
        "a/V1.sql",
        "CREATE TABLE items (id INT PRIMARY KEY);",
    );
    write(
        dir.path(),
        "b/V1.sql",
        "CREATE TABLE items (id INT PRIMARY KEY);",
    );
    write(
        dir.path(),
        "b/Read.cs",
        "class R { void F(System.Data.IDbConnection c) { c.Query(\"SELECT id FROM items\"); } }",
    );
    write(
        dir.path(),
        "a/contracts.yaml",
        r#"apiVersion: v3.2.0
kind: DataContract
id: urn:dc:items
name: items
status: deprecated
schema:
  - name: items
    properties:
      - name: id
        primaryKey: true
"#,
    );
    write(
        dir.path(),
        "a/ghost.yaml",
        r#"apiVersion: v3.2.0
kind: DataContract
id: urn:dc:ghost
name: ghost
status: active
schema:
  - name: missing_tbl
"#,
    );
    let report = analyze_services(dir.path()).unwrap();
    assert!(
        report
            .data_contracts
            .findings
            .iter()
            .any(|f| f.kind == "contract_table_missing" && f.subject == "missing_tbl")
    );
    assert!(
        report
            .data_contracts
            .findings
            .iter()
            .any(|f| f.kind == "contract_deprecated_usage" && f.subject == "items")
    );
    assert!(
        report
            .datastores
            .shared
            .iter()
            .any(|s| s.contracts.iter().any(|c| c.contract_id == "urn:dc:items"))
    );
}

#[test]
fn baseline_diff_classifies_breaking_review_and_info_changes() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "contracts/orders.yaml", SAMPLE_ODCS);
    let first = analyze_services(dir.path()).unwrap();
    let saved = save_odcs_baseline(dir.path(), &first).unwrap();
    assert_eq!(saved.comparison_status, "unchanged");

    let updated = SAMPLE_ODCS
        .replace("status: active", "status: deprecated")
        .replace(
            "      - name: order_total\n        logicalType: decimal\n",
            "      - name: order_total_cents\n        logicalType: integer\n        nullable: false\n      - name: note\n        logicalType: string\n",
        );
    write(dir.path(), "contracts/orders.yaml", &updated);
    let second = analyze_services(dir.path()).unwrap();
    let cmp = compare_odcs_baseline(dir.path(), &second);
    assert_eq!(cmp.comparison_status, "changed");
    assert!(
        cmp.changes
            .iter()
            .any(|c| c.kind == "removed_property" && c.severity == "breaking")
    );
    assert!(
        cmp.changes
            .iter()
            .any(|c| c.kind == "required_added" && c.severity == "breaking")
    );
    assert!(
        cmp.changes
            .iter()
            .any(|c| c.kind == "status_changed" && c.severity == "review")
    );
    assert!(
        cmp.changes
            .iter()
            .any(|c| c.kind == "added_property" && c.severity == "info")
    );
}

#[test]
fn project_set_merges_contracts_across_repositories() {
    let primary = TempDir::new().unwrap();
    let secondary = TempDir::new().unwrap();
    write(
        primary.path(),
        "compose.yaml",
        "services:\n  orders-svc:\n    build: ./orders\n",
    );
    write(
        primary.path(),
        "orders/V1.sql",
        "CREATE TABLE orders (order_id INT PRIMARY KEY);",
    );
    write(secondary.path(), "contracts/orders.yaml", SAMPLE_ODCS);

    let merged =
        analyze_service_set(&[primary.path().to_path_buf(), secondary.path().to_path_buf()])
            .unwrap();
    assert_eq!(merged.data_contracts.contracts.len(), 1);
    assert!(!merged.data_contracts.contracts[0].origins.is_empty());
    assert!(
        !merged.data_contracts.contracts[0].objects[0]
            .matched_tables
            .is_empty()
    );
}
