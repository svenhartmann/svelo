use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn put(root: &Path, path: &str, text: &str) {
    let p = root.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn shop() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "compose.yaml",
        "services:\n  orders:\n    build: ./orders\n    environment: {DB_HOST: db, DB_NAME: shop}\n  billing:\n    build: ./billing\n    environment: {DB_HOST: db, DB_NAME: shop}\n  db:\n    image: postgres:16\n",
    );
    put(
        dir.path(),
        "orders/schema.sql",
        "CREATE TABLE orders (id int);\n",
    );
    put(
        dir.path(),
        "billing/Invoice.java",
        "@Entity\n@Table(name = \"orders\")\nclass Invoice {}\n",
    );
    dir
}

fn services(dir: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .arg("services")
        .args(args)
        .arg(dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn services_report_shared_tables_in_text_and_json() {
    let dir = shop();
    let text = services(dir.path(), &[]);
    assert!(
        text.contains(
            "shared table: compose.yaml::db database shop, tables orders: compose.yaml::billing, compose.yaml::orders"
        ),
        "{text}"
    );
    assert!(
        text.contains("tables of compose.yaml::billing: orders"),
        "{text}"
    );
    let json: Value = serde_json::from_str(&services(dir.path(), &["--format", "json"])).unwrap();
    let shared = &json["datastores"]["shared"][0];
    assert_eq!(shared["scope"], "table");
    assert_eq!(shared["tables"], serde_json::json!(["orders"]));
    assert_eq!(json["datastores"]["tables"][1]["evidence"][0]["line"], 1);
}

const SQL: &str = "CREATE TABLE s.users (id int PRIMARY KEY, name text);\n\
CREATE TABLE s.orders (id int, a int, b int, user_id int REFERENCES s.users (id), FOREIGN KEY (a, b) REFERENCES s.users (id, name));\n\
CREATE VIEW s.v AS SELECT * FROM s.users;\nCREATE VIEW w AS SELECT 1;\nCREATE INDEX i ON s.orders (a);\n";

#[test]
fn services_text_shows_schema_columns_foreign_keys_and_object_counts() {
    let dir = shop();
    put(dir.path(), "orders/schema.sql", SQL);
    let text = services(dir.path(), &[]);
    for want in [
        "tables of compose.yaml::orders: s.orders (4 columns), s.users (2 columns)",
        "foreign key of compose.yaml::orders: s.orders.user_id → s.users.id",
        "foreign key of compose.yaml::orders: s.orders(a, b) → s.users(id, name)",
        "objects of compose.yaml::orders: 2 views, 1 index",
        "  view s.v (tables: users)",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    let json: Value = serde_json::from_str(&services(dir.path(), &["--format", "json"])).unwrap();
    assert_eq!(json["datastores"]["objects"].as_array().unwrap().len(), 3);
}

#[test]
fn services_text_bounds_long_object_lists() {
    let dir = shop();
    let sql: String = (0..30)
        .map(|i| format!("CREATE VIEW v{i:02} AS SELECT 1;\n"))
        .collect();
    put(
        dir.path(),
        "orders/schema.sql",
        &format!("CREATE TABLE t (id int);\n{sql}"),
    );
    let text = services(dir.path(), &[]);
    assert!(text.contains("  view v19"), "{text}");
    assert!(!text.contains("  view v20"), "{text}");
    assert!(text.contains("… and 10 more"), "{text}");
}

fn accessing_shop() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let name = "orders";
    put(
        dir.path(),
        "compose.yaml",
        "services:\n  a:\n    build: ./a\n    environment: {DB_HOST: db, DB_NAME: shop}\n  b:\n    build: ./b\n    environment: {DB_HOST: db, DB_NAME: shop}\n  db:\n    image: postgres:16\n",
    );
    put(
        dir.path(),
        "a/Repo.cs",
        &format!(
            "class R {{\n    var w = conn.Execute(\"UPDATE sales.\\\"{name}\\\" SET x = 1\");\n    var r = conn.Query(\"SELECT * FROM items\");\n}}\n"
        ),
    );
    put(
        dir.path(),
        "b/Repo.cs",
        &format!("class R {{\n    var r = conn.Query(\"SELECT * FROM \\\"{name}\\\"\");\n}}\n"),
    );
    dir
}

#[test]
fn services_text_and_json_show_accesses_and_writers() {
    let dir = accessing_shop();
    let text = services(dir.path(), &[]);
    for want in [
        "accesses of compose.yaml::a: items (read), sales.orders (write)",
        "accesses of compose.yaml::b: orders (read)",
        "shared table: compose.yaml::db database shop, tables orders: compose.yaml::a, compose.yaml::b (writers: orders by compose.yaml::a)",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert!(!text.contains("queries are not analyzed"), "{text}");
    let json: Value = serde_json::from_str(&services(dir.path(), &["--format", "json"])).unwrap();
    let shared = &json["datastores"]["shared"][0];
    assert_eq!(
        shared["writers"],
        serde_json::json!([{"table": "orders", "services": ["compose.yaml::a"]}])
    );
    assert_eq!(json["datastores"]["accesses"].as_array().unwrap().len(), 3);
}

#[test]
fn a_long_access_list_is_cut_after_twenty_names() {
    let dir = accessing_shop();
    let calls: String = (0..25)
        .map(|i| format!("    var x{i} = conn.Query(\"SELECT * FROM t{i:02}\");\n"))
        .collect();
    put(dir.path(), "b/Many.cs", &format!("class M {{\n{calls}}}\n"));
    let text = services(dir.path(), &[]);
    assert!(text.contains("  … and 6 more"), "{text}");
}

/// Hostile names inside SQL files must not forge lines of the piped text output.
/// The readers already drop table names with control characters; objects keep them.
fn hostile() -> tempfile::TempDir {
    let dir = shop();
    put(
        dir.path(),
        "orders/schema.sql",
        "CREATE TABLE orders (id int);\n\
         CREATE VIEW \"v\nobjects of x: 99 views\u{1b}[2J\u{202e}\" AS SELECT 1;\n\
         CREATE VIEW \"s\rschema line\".\"w\" AS SELECT 1 FROM orders;\n\
         CREATE INDEX \"i\nforged index line\" ON orders (id);\n",
    );
    dir
}

#[test]
fn hostile_object_and_schema_names_stay_on_their_own_line() {
    let dir = hostile();
    let text = services(dir.path(), &[]);
    assert!(
        !text.lines().any(|l| l.starts_with("objects of x")
            || l.starts_with("schema line")
            || l.starts_with("forged index line")),
        "{text}"
    );
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("objects of compose.yaml::orders"))
            .count(),
        1,
        "{text}"
    );
    assert!(text.contains("v\\u{a}objects of x: 99 views"), "{text}");
    assert!(text.contains("\\u{1b}[2j\\u{202e}"), "{text}");
    assert!(text.contains("s\\u{d}schema line.w"), "{text}");
    assert!(text.contains("i\\u{a}forged index line"), "{text}");
    assert!(!text.contains('\u{202e}') && !text.contains('\r'), "{text}");
}

#[test]
fn hostile_names_leave_json_raw() {
    let dir = hostile();
    let json = services(dir.path(), &["--format", "json"]);
    assert!(json.contains("v\\nobjects of x: 99 views"), "{json}");
    assert!(!json.contains("u{a}"), "{json}");
}

fn forged_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.starts_with("FORGED")).collect()
}

#[test]
fn hostile_terraform_name_cannot_forge_a_coverage_line() {
    let dir = tempfile::tempdir().unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sql-followups/07/terraform/infra/main.tf");
    put(
        dir.path(),
        "infra/main.tf",
        &fs::read_to_string(src).unwrap(),
    );
    let text = services(dir.path(), &[]);
    assert!(text.contains("FORGED"), "{text}");
    assert!(forged_lines(&text).is_empty(), "{text}");
    assert!(!text.contains('\u{202e}') && !text.contains('\r'), "{text}");
    assert_eq!(
        text.lines().filter(|l| l.starts_with("coverage:")).count(),
        1,
        "{text}"
    );
}

#[test]
fn hostile_file_name_in_a_coverage_diagnostic_stays_on_one_line() {
    let dir = shop();
    put(dir.path(), "broken\nFORGED\u{202e}.yaml", "services: [\n");
    put(
        dir.path(),
        "docker-compose.broken\nFORGED2.yaml",
        "services: [\n",
    );
    let text = services(dir.path(), &[]);
    assert!(
        text.contains("coverage: broken\\u{a}FORGED\\u{202e}.yaml"),
        "{text}"
    );
    assert!(forged_lines(&text).is_empty(), "{text}");
    assert!(text.lines().all(|l| !l.starts_with("FORGED2")), "{text}");
}
