// SPEC: R7
//! Unit tests for SQL DDL parsing, dialect resolution, TableDef merging,
//! word-scan fallback, and schema tracking in `service_tables_sql.rs`.
use std::collections::BTreeMap;
use svelo_core::{Datastore, DatastoreUsage, DbObjectKind, ServiceDatastores, TableColumn};

use super::objects::Found;
use super::sql_ddl::{
    Dialect, Mention, Note, TableDef, dialect_of, read, remember, scan_words, settle, table,
};

fn run_sql(text: &str, dialect: Dialect) -> (Vec<Mention>, Vec<TableDef>, Vec<Note>, Vec<Found>) {
    let (mut found, mut defs, mut notes, mut objs) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    read(text, dialect, &mut found, &mut defs, &mut notes, &mut objs);
    (found, defs, notes, objs)
}

fn datastores_with(pairs: &[(&str, &str, Option<&str>)]) -> ServiceDatastores {
    let mut nodes = Vec::new();
    let mut usages = Vec::new();
    for (idx, &(service, ds_id, engine)) in pairs.iter().enumerate() {
        let id = format!("{ds_id}-{idx}");
        nodes.push(Datastore {
            id: id.clone(),
            engine: engine.map(str::to_owned),
            service: None,
            host: None,
            port: None,
            evidence: vec![],
        });
        usages.push(DatastoreUsage {
            service: service.to_owned(),
            datastore: id,
            database: None,
            evidence: vec![],
            tables: vec![],
        });
    }
    ServiceDatastores {
        nodes,
        usages,
        shared: vec![],
        note: String::new(),
        tables: vec![],
        objects: vec![],
        accesses: vec![],
    }
}

#[test]
fn dialect_of_resolves_single_relational_engine_and_ignores_non_table_engines() {
    // SPEC: R7
    let ds = datastores_with(&[
        ("pg", "db", Some("postgresql")),
        ("pg", "cache", Some("redis")),
        ("pg_alias", "db1", Some("postgres")),
        ("pg_alias", "db2", Some("postgresql")),
        ("my", "db1", Some("mysql")),
        ("my", "db2", Some("mariadb")),
        ("ms", "db", Some("sqlserver")),
        ("ora", "db", Some("oracle")),
        ("lite", "db", Some("sqlite")),
        ("other", "db", Some("cockroachdb")),
        ("mixed", "db1", Some("postgres")),
        ("mixed", "db2", Some("mysql")),
    ]);
    assert!(dialect_of(&ds, "pg") == Dialect::Postgres);
    assert!(dialect_of(&ds, "pg_alias") == Dialect::Postgres);
    assert!(dialect_of(&ds, "my") == Dialect::MySql);
    assert!(dialect_of(&ds, "ms") == Dialect::MsSql);
    assert!(dialect_of(&ds, "ora") == Dialect::Oracle);
    assert!(dialect_of(&ds, "lite") == Dialect::Sqlite);
    assert!(dialect_of(&ds, "other") == Dialect::Generic);
    assert!(dialect_of(&ds, "mixed") == Dialect::Generic);
    assert!(dialect_of(&ds, "unknown_svc") == Dialect::Generic);
}

#[test]
fn create_table_extracts_schema_columns_primary_and_foreign_keys() {
    // SPEC: R7
    let sql = "\
CREATE TABLE Public.Orders (
    id BIGINT PRIMARY KEY,
    customer_id BIGINT NOT NULL REFERENCES billing.customers(id),
    note VARCHAR(120),
    tenant_id INT NOT NULL,
    FOREIGN KEY (tenant_id, customer_id) REFERENCES Core.Tenants (id, owner_id)
);";
    let (found, defs, notes, objs) = run_sql(sql, Dialect::Postgres);
    assert!(notes.is_empty());
    assert!(objs.is_empty());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name.as_deref(), Some("orders"));
    assert_eq!(found[0].line, 1);
    assert_eq!(found[0].pointer, "CREATE TABLE");

    assert_eq!(defs.len(), 1);
    let def = &defs[0];
    assert_eq!(def.name, "orders");
    assert_eq!(def.schema.as_deref(), Some("public"));
    assert_eq!(def.primary_key, vec!["id"]);
    assert_eq!(def.columns.len(), 4);
    assert!(!def.columns[0].nullable);
    assert!(!def.columns[1].nullable);
    assert!(def.columns[2].nullable);
    assert_eq!(def.foreign_keys.len(), 2);
    assert_eq!(
        def.foreign_keys[0].referred_schema.as_deref(),
        Some("billing")
    );
    assert_eq!(def.foreign_keys[0].referred_table, "customers");
    assert_eq!(def.foreign_keys[0].columns, vec!["customer_id"]);
    assert_eq!(def.foreign_keys[1].referred_schema.as_deref(), Some("core"));
    assert_eq!(def.foreign_keys[1].referred_table, "tenants");
    assert_eq!(
        def.foreign_keys[1].columns,
        vec!["tenant_id", "customer_id"]
    );
    assert_eq!(def.foreign_keys[1].referred_columns, vec!["id", "owner_id"]);
}

#[test]
fn dialects_handle_quoted_identifiers_and_tsql_go_batches() {
    // SPEC: R7
    let pg = r#"CREATE TABLE "Sales"."OrderItems" ("id" INT NOT NULL, PRIMARY KEY ("id"));"#;
    let (_, pg_defs, pg_notes, _) = run_sql(pg, Dialect::Postgres);
    assert!(pg_notes.is_empty());
    assert_eq!(pg_defs[0].schema.as_deref(), Some("sales"));
    assert_eq!(pg_defs[0].name, "orderitems");
    assert_eq!(pg_defs[0].primary_key, vec!["id"]);

    let mysql = "CREATE TABLE `Shop`.`Items` (`sku` VARCHAR(32) PRIMARY KEY);";
    let (_, my_defs, my_notes, _) = run_sql(mysql, Dialect::MySql);
    assert!(my_notes.is_empty());
    assert_eq!(my_defs[0].schema.as_deref(), Some("shop"));
    assert_eq!(my_defs[0].name, "items");

    let tsql = "\
CREATE TABLE [dbo].[Accounts] (
    [id] INT NOT NULL
)
GO
ALTER TABLE [dbo].[Accounts]
    ADD CONSTRAINT pk_acc PRIMARY KEY ([id])
go
";
    let (found, defs, notes, _) = run_sql(tsql, Dialect::MsSql);
    assert!(notes.is_empty());
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].line, 1);
    assert_eq!(found[1].line, 5);
    assert_eq!(defs.len(), 2);
    assert_eq!(defs[0].schema.as_deref(), Some("dbo"));
    assert_eq!(defs[0].name, "accounts");
    assert_eq!(defs[1].primary_key, vec!["id"]);
}

#[test]
fn alter_table_adds_columns_and_constraints_and_handles_drop_column() {
    // SPEC: R7
    let sql = "\
ALTER TABLE app.users ADD COLUMN email TEXT NOT NULL;
ALTER TABLE app.users ADD CONSTRAINT fk_org FOREIGN KEY (org_id) REFERENCES app.orgs(id);
ALTER TABLE app.users DROP COLUMN legacy;
";
    let (found, defs, notes, _) = run_sql(sql, Dialect::Postgres);
    assert!(notes.is_empty());
    assert_eq!(found.len(), 3);
    assert!(found.iter().all(|m| m.pointer == "ALTER TABLE"));
    assert_eq!(defs.len(), 3);
    assert_eq!(defs[0].columns.len(), 1);
    assert_eq!(defs[0].columns[0].name, "email");
    assert!(!defs[0].columns[0].nullable);
    assert_eq!(defs[1].foreign_keys.len(), 1);
    assert_eq!(defs[1].foreign_keys[0].referred_table, "orgs");
    assert!(defs[2].columns.is_empty());
    assert!(defs[2].foreign_keys.is_empty());
}

#[test]
fn table_def_merge_orders_schema_dedups_and_marks_pk_non_nullable() {
    // SPEC: R7
    let sql = "\
CREATE TABLE zeta.accounts (id INT, email TEXT);
ALTER TABLE alpha.accounts ADD COLUMN email TEXT NOT NULL;
ALTER TABLE alpha.accounts ADD COLUMN code TEXT;
ALTER TABLE beta.accounts ADD CONSTRAINT pk_a PRIMARY KEY (id, code);
";
    let (_, defs, notes, _) = run_sql(sql, Dialect::Postgres);
    assert!(notes.is_empty());
    let mut merged = TableDef::default();
    merged.name = "accounts".into();
    for d in defs {
        merged.merge(d);
    }
    assert_eq!(merged.schema.as_deref(), Some("alpha"));
    assert_eq!(merged.primary_key, vec!["id", "code"]);
    let by_name: BTreeMap<&str, &TableColumn> = merged
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();
    assert_eq!(merged.columns.len(), 3);
    assert!(!by_name["id"].nullable);
    assert!(!by_name["code"].nullable);
    assert!(by_name["email"].nullable);
}

#[test]
fn temporary_tables_and_views_follow_distinct_paths() {
    // SPEC: R7
    let sql = "\
CREATE TEMPORARY TABLE scratch (id INT);
CREATE VIEW active_orders AS SELECT id FROM orders;
";
    let (found, defs, notes, objs) = run_sql(sql, Dialect::Postgres);
    assert!(found.is_empty());
    assert!(defs.is_empty());
    assert!(notes.is_empty());
    assert_eq!(objs.len(), 1);
    assert_eq!(objs[0].kind, DbObjectKind::View);
    assert_eq!(objs[0].name, "active_orders");
    assert_eq!(objs[0].tables, vec!["orders"]);
}

#[test]
fn invalid_sql_and_tokenizer_errors_emit_notes_and_fallback_to_word_scan() {
    // SPEC: R7
    let bad_parse = "CREATE TABLE broken (id INT ??? INVALID);";
    let (found, defs, notes, _) = run_sql(bad_parse, Dialect::Generic);
    assert!(defs.is_empty());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name.as_deref(), Some("broken"));
    assert_eq!(notes.len(), 1);
    assert!(!notes[0].gap);
    assert!(notes[0].message.contains("statement not read by sqlparser"));

    let bad_token = "CREATE TABLE kept (id INT);\nSELECT 'unterminated";
    let (t_found, t_defs, t_notes, _) = run_sql(bad_token, Dialect::Generic);
    assert!(t_defs.is_empty());
    assert_eq!(t_found.len(), 1);
    assert_eq!(t_found[0].name.as_deref(), Some("kept"));
    assert_eq!(t_notes.len(), 1);
    assert!(!t_notes[0].gap);
    assert!(t_notes[0].message.contains("SQL not tokenized"));
}

#[test]
fn deep_types_unread_fks_and_overlong_statements_emit_diagnostics() {
    // SPEC: R7
    let mut ty = String::from("INT");
    for _ in 0..35 {
        ty = format!("ARRAY<{ty}>");
    }
    let deep_sql = format!("CREATE TABLE nested (payload {ty});");
    let (_, defs, notes, _) = run_sql(&deep_sql, Dialect::Generic);
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].columns[0].data_type, "");
    assert!(
        notes
            .iter()
            .any(|n| n.message.contains("nested more than 32 levels"))
    );

    let bad_fk = "CREATE TABLE items (owner_id INT REFERENCES bad$target(id));";
    let (_, fk_defs, fk_notes, _) = run_sql(bad_fk, Dialect::Generic);
    assert_eq!(fk_defs.len(), 1);
    assert!(fk_defs[0].foreign_keys.is_empty());
    assert!(fk_notes.iter().any(|n| {
        n.message
            .contains("foreign key target not read (1 in this statement)")
    }));

    let cols: String = (0..6_000)
        .map(|i| format!("c{i} INT"))
        .collect::<Vec<_>>()
        .join(",");
    let huge_sql = format!("CREATE TABLE wide ({cols});");
    let (h_found, h_defs, h_notes, _) = run_sql(&huge_sql, Dialect::Generic);
    assert!(h_defs.is_empty());
    assert_eq!(h_found.len(), 1);
    assert_eq!(h_found[0].name.as_deref(), Some("wide"));
    assert!(
        h_notes
            .iter()
            .any(|n| n.message.contains("more than 20000 tokens"))
    );
}

#[test]
fn empty_and_non_ddl_inputs_produce_no_tables_or_notes() {
    // SPEC: R7
    for input in [
        "",
        "   \n\t\n",
        "-- comment only\n/* block */\n",
        "SELECT id FROM orders;\nINSERT INTO orders VALUES (1);",
    ] {
        let (found, defs, notes, objs) = run_sql(input, Dialect::Postgres);
        assert!(found.is_empty(), "unexpected mentions for {input:?}");
        assert!(defs.is_empty(), "unexpected defs for {input:?}");
        assert!(notes.is_empty(), "unexpected notes for {input:?}");
        assert!(objs.is_empty(), "unexpected objs for {input:?}");
    }
}

#[test]
fn table_and_scan_words_handle_quoting_keywords_placeholders_and_offsets() {
    // SPEC: R7
    assert_eq!(table("Public.Orders").as_deref(), Some("orders"));
    assert_eq!(table("`shop`.`line_items`").as_deref(), Some("line_items"));
    assert_eq!(table("[dbo].[Users]").as_deref(), Some("users"));
    assert_eq!(table("\"Audit_Log\"").as_deref(), Some("audit_log"));
    assert_eq!(table("${table_name}"), None);
    assert_eq!(table("#temp_tbl"), None);
    assert_eq!(table("\"\""), None);

    let text = "\
CREATE TABLE IF NOT EXISTS public.orders (id INT);
ALTER TABLE ONLY \"customers\" ADD COLUMN x INT;
CREATE TABLE ${dyn_name} (id INT);";
    let mut found = Vec::new();
    scan_words(text, 10, &mut found);
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].name.as_deref(), Some("orders"));
    assert_eq!(found[0].line, 11);
    assert_eq!(found[0].pointer, "CREATE TABLE");
    assert_eq!(found[1].name.as_deref(), Some("customers"));
    assert_eq!(found[1].line, 12);
    assert_eq!(found[1].pointer, "ALTER TABLE");
    assert_eq!(found[2].name, None);
    assert_eq!(found[2].line, 13);
}

#[test]
fn remember_and_settle_pick_smallest_schema_and_prefer_def_schema() {
    // SPEC: R7
    let mut schemas = BTreeMap::new();
    remember(&mut schemas, "svc", Some("orders"), Some("zeta".into()));
    remember(&mut schemas, "svc", Some("orders"), Some("alpha".into()));
    remember(&mut schemas, "svc", Some("orders"), Some("mid".into()));
    remember(&mut schemas, "svc", None, Some("ignored".into()));
    remember(&mut schemas, "svc", Some("orders"), None);

    assert_eq!(
        settle(Some("explicit".into()), &mut schemas, "svc", "orders").as_deref(),
        Some("explicit")
    );
    assert_eq!(
        settle(None, &mut schemas, "svc", "orders").as_deref(),
        Some("alpha")
    );
    assert_eq!(settle(None, &mut schemas, "svc", "orders"), None);
}
