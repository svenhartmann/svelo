//! Tests of the ruby reader (ticket 15): ActiveRecord migrations, schema.rb and models.
use super::support::*;
use std::{fs, path::Path};
use svelo_engine::{
    analyze_services,
    core::{ServiceTable, ServiceTopology},
};

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/15")
}

fn copy(from: &Path, to: &str, dir: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let p = entry.unwrap().path();
        let name = format!("{to}/{}", p.file_name().unwrap().to_str().unwrap());
        if p.is_dir() {
            copy(&p, &name, dir);
        } else {
            put(dir, &name, &fs::read_to_string(&p).unwrap());
        }
    }
}

/// One service `a` (PostgreSQL) holding the given subdirectories of the fixture root.
fn site(dirs: &[&str]) -> ServiceTopology {
    let dir = sql_site("postgres://u:p@db:5432/shop", "postgres:16", &[]);
    for d in dirs {
        copy(&root().join(d), &format!("a/{d}"), dir.path());
    }
    analyze_services(dir.path()).unwrap()
}

fn table<'a>(r: &'a ServiceTopology, name: &str) -> &'a ServiceTable {
    r.datastores
        .tables
        .iter()
        .find(|t| t.service == "compose.yaml::a" && t.name == name)
        .unwrap_or_else(|| panic!("no table {name}: {:?}", tables(r, "compose.yaml::a")))
}

fn lines(r: &ServiceTopology, name: &str, file: &str) -> Vec<u32> {
    let mut v: Vec<u32> = table(r, name)
        .evidence
        .iter()
        .filter(|e| e.file.ends_with(file))
        .filter_map(|e| e.line)
        .collect();
    v.sort();
    v
}

#[test]
fn migrations_schema_and_models_name_their_tables() {
    let r = site(&["migrate", "db", "app", "lib"]);
    assert_eq!(
        tables(&r, "compose.yaml::a"),
        [
            "accounts",
            "admins",
            "app_users",
            "guests",
            "invoices",
            "memberships",
            "new_name",
            "old_name",
            "orders",
            "reports",
            "shipments",
            "users",
            "wrapped_items"
        ]
    );
    assert_eq!(table(&r, "reports").schema.as_deref(), Some("sales"));
    assert_eq!(table(&r, "guests").schema.as_deref(), Some("auth"));
    assert_eq!(table(&r, "orders").schema, None);
    assert_eq!(r.diagnostics.len(), 0, "{:?}", r.diagnostics);
}

#[test]
fn evidence_is_the_line_of_the_name_token() {
    let r = site(&["migrate", "db", "app"]);
    let m = "20240101_create_orders.rb";
    assert_eq!(lines(&r, "wrapped_items", m), [11]);
    assert_eq!(lines(&r, "shipments", m), [15]);
    assert_eq!(lines(&r, "old_name", m), [18]);
    assert_eq!(lines(&r, "accounts", m), [19]);
    assert_eq!(lines(&r, "admins", "user.rb"), [7]);
    assert_eq!(lines(&r, "orders", "schema.rb"), [2]);
}

#[test]
fn schema_rb_and_structure_sql_give_one_table() {
    let r = site(&["db"]);
    assert_eq!(tables(&r, "compose.yaml::a"), ["orders", "users"]);
    let files: Vec<&str> = table(&r, "orders")
        .evidence
        .iter()
        .map(|e| e.file.as_str())
        .collect();
    assert!(files.iter().any(|f| f.ends_with("schema.rb")), "{files:?}");
    assert!(
        files.iter().any(|f| f.ends_with("structure.sql")),
        "{files:?}"
    );
}

#[test]
fn unreadable_forms_yield_a_diagnostic_with_the_file() {
    for (file, tables_left, message) in [
        ("interpolated.rb", 0, "not a literal"),
        ("constant.rb", 0, "not a literal"),
        ("model_constant.rb", 0, "not a literal"),
        ("model_method.rb", 0, "not a literal"),
        ("join_table.rb", 0, "join table"),
        ("unterminated.rb", 1, "unterminated"),
    ] {
        let dir = sql_site("postgres://u:p@db:5432/shop", "postgres:16", &[]);
        let text = fs::read_to_string(root().join("unread").join(file)).unwrap();
        put(dir.path(), &format!("a/{file}"), &text);
        let r = analyze_services(dir.path()).unwrap();
        assert_eq!(tables(&r, "compose.yaml::a").len(), tables_left, "{file}");
        let d: Vec<_> = r
            .diagnostics
            .iter()
            .filter(|d| d.message.contains(message))
            .collect();
        assert_eq!(d.len(), 1, "{file}: {:?}", r.diagnostics);
        assert!(d[0].file.ends_with(file), "{file}");
    }
}

#[test]
fn a_table_before_a_closing_brace_is_read() {
    let r = site(&["braces"]);
    assert_eq!(tables(&r, "compose.yaml::a"), ["audits", "braced"]);
    assert_eq!(r.diagnostics.len(), 0, "{:?}", r.diagnostics);
}
