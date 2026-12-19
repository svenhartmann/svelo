//! Tests for Apache Ossie semantic model discovery, version checks, lookalikes,
//! correlation against ODCS & DDL tables, findings and project sets (ADR 0027).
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

const SAMPLE_OSSIE: &str = r#"# yaml-language-server: $schema=../core-spec/ossie-schema.json
version: "0.3.0.dev0"
name: sales_analytics
description: Sales and customer analytics model
ai_context:
  instructions: Use order_revenue for official gross revenue reporting.
datasets:
  - name: orders
    source: sales.public.orders
    primary_key: [order_id]
    fields:
      - name: order_id
        datatype: Integer
      - name: order_date
        expression:
          sql: o_date
        dimension:
          is_time: true
      - name: customer_id
        datatype: Integer
      - name: amount
        datatype: Decimal
  - name: customers
    source: sales.public.customers
    primary_key: [customer_id]
    fields:
      - name: customer_id
        datatype: Integer
      - name: customer_name
        datatype: String
relationships:
  - name: orders_to_customers
    left_dataset: orders
    right_dataset: customers
    keys:
      - left_field: customer_id
        right_field: customer_id
    cardinality: many_to_one
metrics:
  - name: order_revenue
    description: Total gross revenue
    expression:
      sql: SUM(orders.amount)
    datatype: Decimal
"#;

#[test]
fn parses_ossie_model_and_correlates_with_odcs_and_ddl() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "compose.yaml",
        "services:\n  orders:\n    build: ./orders\n",
    );
    write(
        dir.path(),
        "orders/V1.sql",
        "CREATE TABLE public.orders (order_id INT PRIMARY KEY, customer_id INT, amount DECIMAL);",
    );
    write(
        dir.path(),
        "orders/orders.odcs.yaml",
        r#"apiVersion: v3.2.0
kind: DataContract
id: urn:dc:orders
name: orders
status: deprecated
schema:
  - name: orders
    physicalName: public.orders
"#,
    );
    write(dir.path(), "osi/sales.yaml", SAMPLE_OSSIE);

    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(report.semantic_models.models.len(), 1);
    let m = &report.semantic_models.models[0];
    assert_eq!(m.name, "sales_analytics");
    assert_eq!(m.version, "0.3.0.dev0");
    assert_eq!(m.datasets.len(), 2);
    assert_eq!(m.relationships.len(), 1);
    assert_eq!(m.metrics.len(), 1);
    assert!(m.datasets[0].fields[1].is_time_dimension);
    assert_eq!(
        m.datasets[0].fields[1].expression_sql.as_deref(),
        Some("o_date")
    );
    assert_eq!(m.datasets[0].matched_contracts, vec!["urn:dc:orders"]);
    assert_eq!(
        m.datasets[0].matched_tables,
        vec!["compose.yaml::orders::orders"]
    );

    let kinds: Vec<(&str, &str)> = report
        .semantic_models
        .findings
        .iter()
        .map(|f| (f.kind.as_str(), f.subject.as_str()))
        .collect();
    assert!(kinds.contains(&("semantic_deprecated_source", "orders")));
    assert!(kinds.contains(&("semantic_unresolved_source", "customers")));
}

#[test]
fn rejects_dbt_openapi_compose_and_odcs_lookalikes() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "dbt/schema.yml",
        "version: 2\nmodels:\n  - name: orders\n    description: dbt model\n",
    );
    write(
        dir.path(),
        "api/openapi.yaml",
        "openapi: 3.1.0\ninfo:\n  title: datasets\n  version: 1.0\n",
    );
    write(
        dir.path(),
        "compose.yaml",
        "version: '3.9'\nservices:\n  datasets:\n    image: alpine\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert!(report.semantic_models.is_empty());
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("semantic_models")
    );
}

#[test]
fn emits_diagnostics_for_unsupported_versions_and_broken_relationships() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "osi/future.yaml",
        "# $schema: ossie-schema.json\nversion: \"9.0.0\"\nname: future\ndatasets: []\n",
    );
    write(
        dir.path(),
        "osi/broken.yaml",
        r#"version: "0.2.0"
name: broken_rel
datasets:
  - name: orders
    source: public.orders
    fields:
      - name: id
relationships:
  - name: bad_target
    left_dataset: orders
    right_dataset: missing_ds
  - name: bad_field
    left_dataset: orders
    right_dataset: orders
    keys:
      - left_field: unknown_col
        right_field: id
"#,
    );
    let report = analyze_services(dir.path()).unwrap();
    assert!(!report.complete);
    assert!(
        report
            .semantic_models
            .diagnostics
            .iter()
            .any(|d| d.message.contains("Unsupported Apache Ossie spec version"))
    );
    let broken: Vec<&str> = report
        .semantic_models
        .findings
        .iter()
        .filter(|f| f.kind == "semantic_broken_relationship")
        .map(|f| f.subject.as_str())
        .collect();
    assert!(broken.contains(&"bad_target"));
    assert!(broken.contains(&"bad_field"));
}

#[test]
fn project_set_merges_ossie_models_against_primary_tables() {
    let primary = TempDir::new().unwrap();
    let analytics = TempDir::new().unwrap();
    write(
        primary.path(),
        "compose.yaml",
        "services:\n  orders:\n    build: ./orders\n",
    );
    write(
        primary.path(),
        "orders/V1.sql",
        "CREATE TABLE public.orders (order_id INT PRIMARY KEY);",
    );
    write(analytics.path(), "osi/sales.yaml", SAMPLE_OSSIE);

    let merged =
        analyze_service_set(&[primary.path().to_path_buf(), analytics.path().to_path_buf()])
            .unwrap();
    assert_eq!(merged.semantic_models.models.len(), 1);
    assert!(!merged.semantic_models.models[0].origins.is_empty());
    assert!(
        !merged.semantic_models.models[0].datasets[0]
            .matched_tables
            .is_empty()
    );
}
