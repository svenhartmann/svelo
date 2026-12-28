// SPEC: R7
//! Unit tests for Bitol ODCS v3.x document field parsing in `odcs_parse.rs`.
use serde_yaml_ng::{Mapping, Value};
use svelo_core::{DataContract, ServiceDiagnostic};

use crate::odcs_lines::LineMap;
use crate::odcs_parse::{get_any, parse_document, str_any};

fn yaml_mapping(raw: &str) -> Mapping {
    serde_yaml_ng::from_str::<Value>(raw)
        .expect("valid test yaml")
        .as_mapping()
        .expect("root mapping")
        .clone()
}

fn parse_yaml(raw: &str) -> (Option<DataContract>, Vec<ServiceDiagnostic>) {
    let map = yaml_mapping(raw);
    let mut lines = LineMap::scan(raw);
    parse_document(
        &map,
        "contracts/orders.odcs.yaml",
        "deadbeef".into(),
        Some("orders-svc".into()),
        &mut lines,
    )
}

#[test]
fn api_version_accepts_v3_variants_and_rejects_missing_or_unsupported() {
    // SPEC: R7
    for ver in ["v3", "v3.0.0", "v3.2.1", "3.1.0", "  v3.0  "] {
        let doc = format!("apiVersion: \"{ver}\"\nkind: DataContract\nid: c1\n");
        let (contract, diags) = parse_yaml(&doc);
        assert!(contract.is_some(), "expected {ver:?} to parse");
        assert!(diags.is_empty(), "unexpected diags for {ver:?}: {diags:?}");
    }

    let snake = "api_version: v3.1.0\nid: c_snake\n";
    let (c_snake, diags_snake) = parse_yaml(snake);
    assert_eq!(c_snake.unwrap().api_version, "v3.1.0");
    assert!(diags_snake.is_empty());

    let (missing, m_diags) = parse_yaml("kind: DataContract\nid: c2\n");
    assert!(missing.is_none());
    assert_eq!(m_diags.len(), 1);
    assert!(m_diags[0].message.contains("missing apiVersion"));

    for bad in ["v2.2.2", "2.0.0", "v30", "v4.0.0"] {
        let doc = format!("apiVersion: {bad}\nid: c3\n");
        let (res, diags) = parse_yaml(&doc);
        assert!(res.is_none(), "expected {bad} to be rejected");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Unsupported ODCS apiVersion"));
    }
}

#[test]
fn missing_id_uses_file_fallback_and_missing_name_uses_id() {
    // SPEC: R7
    let doc = "\
# leading comment
apiVersion: v3.1.0
kind: DataContract
id: \"   \"
version: 2.0.0
status: ACTIVE
domain: billing
";
    let (contract, diags) = parse_yaml(doc);
    let c = contract.expect("contract should still parse");
    assert_eq!(diags.len(), 1);
    assert!(diags[0].message.contains("missing `id`"));
    assert_eq!(c.id, "file:contracts/orders.odcs.yaml");
    assert_eq!(c.name, "file:contracts/orders.odcs.yaml");
    assert_eq!(c.version, "2.0.0");
    assert_eq!(c.status, "active");
    assert_eq!(c.domain.as_deref(), Some("billing"));
    assert_eq!(c.line, 3);
    assert_eq!(c.sha256, "deadbeef");
    assert_eq!(c.service.as_deref(), Some("orders-svc"));
}

#[test]
fn description_purpose_supports_string_and_mapping_precedence() {
    // SPEC: R7
    let as_str = "apiVersion: v3.0.0\nid: d1\ndescription: Direct purpose\n";
    assert_eq!(
        parse_yaml(as_str).0.unwrap().purpose.as_deref(),
        Some("Direct purpose")
    );

    let blank = "apiVersion: v3.0.0\nid: d2\ndescription: \"   \"\n";
    assert_eq!(parse_yaml(blank).0.unwrap().purpose, None);

    let with_usage =
        "apiVersion: v3.0.0\nid: d3\ndescription:\n  usage: Daily ETL\n  limitations: No PII\n";
    assert_eq!(
        parse_yaml(with_usage).0.unwrap().purpose.as_deref(),
        Some("Daily ETL")
    );

    let with_limits = "apiVersion: v3.0.0\nid: d4\ndescription:\n  limitations: Read only\n";
    assert_eq!(
        parse_yaml(with_limits).0.unwrap().purpose.as_deref(),
        Some("Read only")
    );

    let wrong_type = "apiVersion: v3.0.0\nid: d5\ndescription:\n  - item1\n";
    assert_eq!(parse_yaml(wrong_type).0.unwrap().purpose, None);
}

#[test]
fn servers_parse_aliases_and_report_malformed_shapes() {
    // SPEC: R7
    let good = "\
apiVersion: v3.1.0
id: s1
servers:
  - name: warehouse
    kind: BigQuery
    environment: prod
    catalog: analytics
    dataset: Sales_Mart
  - type: POSTGRES
  - not_an_object
";
    let (contract, diags) = parse_yaml(good);
    let c = contract.unwrap();
    assert_eq!(diags.len(), 1);
    assert!(diags[0].message.contains("server entry is not an object"));
    assert_eq!(c.servers.len(), 2);
    assert_eq!(c.servers[0].server, "warehouse");
    assert_eq!(c.servers[0].kind, "bigquery");
    assert_eq!(c.servers[0].environment.as_deref(), Some("prod"));
    assert_eq!(c.servers[0].database.as_deref(), Some("analytics"));
    assert_eq!(c.servers[0].schema.as_deref(), Some("sales_mart"));
    assert_eq!(c.servers[1].server, "unnamed");
    assert_eq!(c.servers[1].kind, "postgres");

    let not_list = "apiVersion: v3.1.0\nid: s2\nservers:\n  server: prod\n";
    let (c2, d2) = parse_yaml(not_list);
    assert!(c2.unwrap().servers.is_empty());
    assert_eq!(d2.len(), 1);
    assert!(d2[0].message.contains("`servers` is not a list"));
}

#[test]
fn schema_objects_split_physical_names_and_fall_back_to_default_schema() {
    // SPEC: R7
    let doc = "\
apiVersion: v3.1.0
id: obj1
name: orders
servers:
  - server: pg
    schema: Public
schema:
  - name: orders
    physicalName: prod.Billing.orders_v2
    physicalType: table
    deprecated: true
    description: Orders table
  - name: bare_table
    physical_name: raw_items
  - name: implicit_phys
  - name: trailing_dot
    physicalName: \"Audit.\"
";
    let (contract, diags) = parse_yaml(doc);
    assert!(diags.is_empty());
    let objs = contract.unwrap().objects;
    assert_eq!(objs.len(), 4);

    assert_eq!(objs[0].name, "orders");
    assert_eq!(objs[0].schema.as_deref(), Some("billing"));
    assert_eq!(objs[0].physical_name.as_deref(), Some("orders_v2"));
    assert_eq!(objs[0].physical_type.as_deref(), Some("table"));
    assert!(objs[0].deprecated);
    assert_eq!(objs[0].line, 8);

    assert_eq!(objs[1].schema.as_deref(), Some("public"));
    assert_eq!(objs[1].physical_name.as_deref(), Some("raw_items"));

    assert_eq!(objs[2].schema.as_deref(), Some("public"));
    assert_eq!(objs[2].physical_name, None);

    assert_eq!(objs[3].schema.as_deref(), Some("audit"));
    assert_eq!(objs[3].physical_name, None);
}

#[test]
fn schema_malformed_entries_emit_diagnostics_without_dropping_valid_objects() {
    // SPEC: R7
    let not_list = "apiVersion: v3.1.0\nid: sc1\nschema:\n  name: orders\n";
    let (c1, d1) = parse_yaml(not_list);
    assert!(c1.unwrap().objects.is_empty());
    assert_eq!(d1.len(), 1);
    assert!(d1[0].message.contains("`schema` is not a list"));

    let mixed = "\
apiVersion: v3.1.0
id: sc2
schema:
  - bad_scalar
  - physicalType: table
  - name: valid_tbl
";
    let (c2, d2) = parse_yaml(mixed);
    let objs = c2.unwrap().objects;
    assert_eq!(objs.len(), 1);
    assert_eq!(objs[0].name, "valid_tbl");
    assert_eq!(d2.len(), 2);
    assert!(d2[0].message.contains("schema entry is not an object"));
    assert!(d2[1].message.contains("schema object is missing `name`"));
}

#[test]
fn properties_parse_types_nullable_precedence_and_nested_quality() {
    // SPEC: R7
    let doc = "\
apiVersion: v3.1.0
id: p1
schema:
  - name: invoices
    properties:
      - scalar_ignored
      - logicalType: string
      - name: id
        logical_type: string
        physical_type: uuid
        primary_key: true
        nullable: true
        required: true
        deprecated: true
        classification: restricted
        role: identifier
        description: Primary key
      - name: amount
        logicalType: decimal
        required: true
        semanticRole: measure
        quality:
          - metric: positive
            mustBeGreaterThan: \"0\"
      - name: memo
        required: false
      - name: raw_note
";
    let (contract, diags) = parse_yaml(doc);
    assert!(diags.is_empty());
    let c = contract.unwrap();
    let props = &c.objects[0].properties;
    assert_eq!(props.len(), 4);

    assert_eq!(props[0].name, "id");
    assert_eq!(props[0].logical_type.as_deref(), Some("string"));
    assert_eq!(props[0].physical_type.as_deref(), Some("uuid"));
    assert!(props[0].primary_key);
    assert_eq!(props[0].nullable, Some(true));
    assert!(props[0].deprecated);
    assert_eq!(props[0].classification.as_deref(), Some("restricted"));
    assert_eq!(props[0].semantic_role.as_deref(), Some("identifier"));
    assert_eq!(props[0].description.as_deref(), Some("Primary key"));

    assert_eq!(props[1].nullable, Some(false));
    assert_eq!(props[1].semantic_role.as_deref(), Some("measure"));
    assert_eq!(props[2].nullable, Some(true));
    assert_eq!(props[3].nullable, None);

    assert_eq!(c.quality.len(), 1);
    assert_eq!(c.quality[0].kind, "positive");
    assert_eq!(c.quality[0].rule.as_deref(), Some("0"));
    assert_eq!(c.quality[0].column.as_deref(), Some("invoices.amount"));
}

#[test]
fn team_supports_mapping_and_sequence_forms_with_member_fallbacks() {
    // SPEC: R7
    let map_doc = "\
apiVersion: v3.1.0
id: t1
team:
  name: core-data
  description: Owns ledgers
  members:
    - username: alice
      role: owner
    - name: bob
    - email: carol@example.com
      role: steward
    - role: missing_identity
";
    let team = parse_yaml(map_doc).0.unwrap().team.unwrap();
    assert_eq!(team.name.as_deref(), Some("core-data"));
    assert_eq!(team.description.as_deref(), Some("Owns ledgers"));
    assert_eq!(team.members.len(), 3);
    assert_eq!(team.members[0].username, "alice");
    assert_eq!(team.members[1].username, "bob");
    assert_eq!(team.members[2].username, "carol@example.com");

    let seq_doc = "\
apiVersion: v3.0.2
id: t2
team:
  - username: dave
    role: lead
";
    let seq_team = parse_yaml(seq_doc).0.unwrap().team.unwrap();
    assert_eq!(seq_team.name, None);
    assert_eq!(seq_team.members.len(), 1);
    assert_eq!(seq_team.members[0].username, "dave");

    let bad_doc = "apiVersion: v3.1.0\nid: t3\nteam: plain_string\n";
    assert!(parse_yaml(bad_doc).0.unwrap().team.is_none());
}

#[test]
fn roles_sla_and_ai_context_cover_scalars_and_json_fallback() {
    // SPEC: R7
    let doc = "\
apiVersion: v3.1.0
id: r1
roles:
  - role: reader
    access: read
    description: BI read role
  - name: writer
  - access: orphan_without_name
sla_properties:
  - property: freshness
    value: 15
    unit: minutes
    description: Max lag
  - name: pii_masked
    value: true
  - property: window
    value: daily
  - property: ignored_seq_val
    value: [1, 2]
  - unit: missing_property
aiContext:
  custom_key: custom_val
";
    let c = parse_yaml(doc).0.unwrap();
    assert_eq!(c.roles.len(), 2);
    assert_eq!(c.roles[0].role, "reader");
    assert_eq!(c.roles[0].access.as_deref(), Some("read"));
    assert_eq!(c.roles[1].role, "writer");

    assert_eq!(c.sla.len(), 4);
    assert_eq!(c.sla[0].value.as_deref(), Some("15"));
    assert_eq!(c.sla[0].unit.as_deref(), Some("minutes"));
    assert_eq!(c.sla[1].property, "pii_masked");
    assert_eq!(c.sla[1].value.as_deref(), Some("true"));
    assert_eq!(c.sla[2].value.as_deref(), Some("daily"));
    assert_eq!(c.sla[3].value, None);

    assert_eq!(
        c.ai_context.as_deref(),
        Some(r#"{"custom_key":"custom_val"}"#)
    );

    let ai_str = "apiVersion: v3.1.0\nid: r2\nai_context: Use for finance\n";
    assert_eq!(
        parse_yaml(ai_str).0.unwrap().ai_context.as_deref(),
        Some("Use for finance")
    );
    let ai_sum = "apiVersion: v3.1.0\nid: r3\nai_context:\n  summary: Summary text\n";
    assert_eq!(
        parse_yaml(ai_sum).0.unwrap().ai_context.as_deref(),
        Some("Summary text")
    );
}

#[test]
fn quality_list_resolves_kind_and_rule_precedence_across_scopes() {
    // SPEC: R7
    let doc = "\
apiVersion: v3.1.0
id: q1
quality:
  - type: sql
    query: SELECT COUNT(*) FROM orders
    mustBe: \"0\"
  - rule: custom_rule
    mustBeLessThan: 5m
  - description: Fallback kind
schema:
  - name: orders
    quality:
      - metric: rowCount
        mustBeGreaterThan: \"10\"
";
    let q = parse_yaml(doc).0.unwrap().quality;
    assert_eq!(q.len(), 4);
    assert_eq!(q[0].kind, "sql");
    assert_eq!(q[0].rule.as_deref(), Some("SELECT COUNT(*) FROM orders"));
    assert_eq!(q[0].column, None);
    assert_eq!(q[1].kind, "custom_rule");
    assert_eq!(q[1].rule.as_deref(), Some("5m"));
    assert_eq!(q[2].kind, "custom");
    assert_eq!(q[2].rule, None);
    assert_eq!(q[3].kind, "rowCount");
    assert_eq!(q[3].column.as_deref(), Some("orders"));
    assert_eq!(q[3].rule.as_deref(), Some("10"));
}

#[test]
fn get_any_and_str_any_respect_key_order_and_trim_blanks() {
    // SPEC: R7
    let map = yaml_mapping("first: \"  trimmed  \"\nsecond: fallback\nblank: \"   \"\nnum: 42\n");
    assert_eq!(
        get_any(&map, &["missing", "num"]).and_then(Value::as_u64),
        Some(42)
    );
    assert_eq!(
        str_any(&map, &["first", "second"]).as_deref(),
        Some("trimmed")
    );
    assert_eq!(
        str_any(&map, &["missing", "second"]).as_deref(),
        Some("fallback")
    );
    assert_eq!(str_any(&map, &["blank", "second"]), None);
    assert_eq!(str_any(&map, &["num"]), None);
}
