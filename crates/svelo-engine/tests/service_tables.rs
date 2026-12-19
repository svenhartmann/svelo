//! Table evidence from a service's own source (ADR 0012).
use svelo_engine::{
    analyze_services,
    core::{ServiceTopology, SharedDatastore, SharedDatastoreScope},
};
use svelo_test_support::test_clock;
#[path = "support/service_support.rs"]
mod support;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fs,
    path::Path,
};
use support::*;

thread_local! {
    /// Growths of one block to 4 MiB or more on this thread (the file read stops below) (see `sql_scan_never_regrows_large_blocks`).
    static BIG_REALLOCS: Cell<usize> = const { Cell::new(0) };
    /// Live heap bytes of this thread and their peak since the last reset (see `sql_ddl_files_leave_no_definitions_behind`).
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

fn grow(n: usize) {
    LIVE.with(|l| {
        l.set(l.get() + n);
        PEAK.with(|p| p.set(p.get().max(l.get())));
    });
}

fn shrink(n: usize) {
    LIVE.with(|l| l.set(l.get().saturating_sub(n)));
}

struct CountingAlloc;

// SAFETY: every call is forwarded unchanged to `System`.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        grow(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        shrink(l.size());
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if new >= 4 << 20 {
            BIG_REALLOCS.with(|c| c.set(c.get() + 1));
        }
        shrink(l.size());
        grow(new);
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const COMPOSE: &str = "services:
  orders:
    build: ./orders
    environment:
      DATABASE_URL: postgres://u:p@db:5432/shop
      CACHE_URL: redis://cache:6379/0
  billing:
    build: ./billing
    environment: [DB_HOST=db, DB_NAME=shop]
  reporting:
    build: ./reporting
    environment: [DB_HOST=db, DB_NAME=shop]
  db:
    image: postgres:16
  cache:
    image: redis:7
";

fn shop() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", COMPOSE);
    // C#: DbSet names, [Table] and ToTable overrides, a migration.
    put(
        root,
        "orders/Data/ShopContext.cs",
        r#"public class ShopContext : DbContext {
    public DbSet<Order> Orders { get; set; }
    public DbSet<Customer> Customers { get; set; }
    public DbSet<Audit> Audits => Set<Audit>();
    protected override void OnModelCreating(ModelBuilder b) {
        b.Entity<Audit>(e => e.ToTable("audit_log"));
        b.Entity<Order>().HasKey(o => o.Id);
        b.Entity<Secret>().ToTable(tableName);
    }
}
[Table("customer")]
public class Customer { }
"#,
    );
    put(
        root,
        "orders/Migrations/20240101_Init.cs",
        r#"migrationBuilder.CreateTable(
    name: "Payments",
    columns: table => new { });"#,
    );
    // Java: JPA entities, Flyway SQL, an unreadable table name.
    put(
        root,
        "billing/src/main/java/Invoice.java",
        "@Entity\n@Table(name = \"orders\")\npublic class Invoice {}\n",
    );
    put(
        root,
        "billing/src/main/java/LineItem.java",
        "@Entity\npublic class LineItem {}\n",
    );
    put(
        root,
        "billing/src/main/java/Dynamic.java",
        "@Entity\n@Table(name = Names.TABLE)\npublic class Dynamic {}\n",
    );
    put(
        root,
        "billing/src/main/resources/db/migration/V1__init.sql",
        "CREATE TABLE IF NOT EXISTS invoices (id int);\nALTER TABLE public.\"Payments\" ADD COLUMN x int;\n",
    );
    // Tests never count as a service's tables.
    put(
        root,
        "billing/src/test/java/Fake.java",
        "@Entity\n@Table(name = \"reports\")\nclass Fake {}\n",
    );
    // Python SQLAlchemy and Kotlin.
    put(
        root,
        "reporting/models.py",
        "class Report(Base):\n    __tablename__ = \"reports\"\n",
    );
    put(
        root,
        "reporting/Summary.kt",
        "@Entity\n@Table(name = \"summaries\")\nclass Summary(val id: Long)\n",
    );
    dir
}

#[test]
fn source_tables_are_attributed_to_their_service() {
    let dir = shop();
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        tables(&report, "compose.yaml::orders"),
        ["audit_log", "customer", "orders", "payments"]
    );
    assert_eq!(
        tables(&report, "compose.yaml::billing"),
        ["invoices", "line_item", "orders", "payments"]
    );
    assert_eq!(
        tables(&report, "compose.yaml::reporting"),
        ["reports", "summaries"]
    );
    let evidence = &report
        .datastores
        .tables
        .iter()
        .find(|t| t.service == "compose.yaml::billing" && t.name == "invoices")
        .unwrap()
        .evidence[0];
    assert_eq!(
        evidence.file,
        "billing/src/main/resources/db/migration/V1__init.sql"
    );
    assert_eq!(evidence.line, Some(1));
    // Names from constants or variables stay unknown and are reported as gaps.
    for (file, service) in [
        ("billing/src/main/java/Dynamic.java", "billing"),
        ("orders/Data/ShopContext.cs", "orders"),
    ] {
        assert!(
            report.diagnostics.iter().any(|d| d.file == file
                && d.service.as_deref() == Some(service)
                && d.message.contains("not a literal")),
            "{file}: {:?}",
            report.diagnostics
        );
    }
    assert!(!report.complete);
}

#[test]
fn services_on_one_database_with_a_common_table_share_that_table() {
    let dir = shop();
    let report = analyze_services(dir.path()).unwrap();
    let shared: Vec<_> = report
        .datastores
        .shared
        .iter()
        .filter(|s| s.database.as_deref() == Some("shop"))
        .collect();
    assert_eq!(shared.len(), 1, "{shared:?}");
    assert_eq!(shared[0].scope, SharedDatastoreScope::Table);
    assert_eq!(shared[0].tables, ["orders", "payments"]);
    assert!(!shared[0].disjoint_tables);
    // The tables go to the one relational datastore usage, never to the cache.
    let usage = |store: &str| {
        report
            .datastores
            .usages
            .iter()
            .find(|u| u.service == "compose.yaml::orders" && u.datastore == store)
            .unwrap()
            .tables
            .clone()
    };
    assert_eq!(
        usage("compose.yaml::db"),
        ["audit_log", "customer", "orders", "payments"]
    );
    assert!(usage("compose.yaml::cache").is_empty());
}

#[test]
fn services_on_one_database_with_disjoint_tables_are_reported_as_disjoint() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "compose.yaml",
        "services:
  a:
    build: ./a
    environment: [DB_HOST=db, DB_NAME=shop]
  b:
    build: ./b
    environment: [DB_HOST=db, DB_NAME=shop]
  c:
    build: ./c
    environment: [DB_HOST=db, DB_NAME=other]
  db:
    image: postgres:16
",
    );
    put(root, "a/schema.sql", "create table alpha (id int);\n");
    put(root, "b/schema.sql", "CREATE TABLE beta (id int);\n");
    let report = analyze_services(root).unwrap();
    let shop = report
        .datastores
        .shared
        .iter()
        .find(|s| s.database.as_deref() == Some("shop"))
        .unwrap();
    assert_eq!(shop.scope, SharedDatastoreScope::Database);
    assert!(shop.disjoint_tables);
    assert!(shop.tables.is_empty());
    // c has no known tables: the server-level finding claims nothing about tables.
    let server = report
        .datastores
        .shared
        .iter()
        .find(|s| s.scope == SharedDatastoreScope::Server)
        .unwrap();
    assert!(!server.disjoint_tables);
}

fn two_on_shop(a: &str, b: &str) -> String {
    format!(
        "services:
  a:
    build: {a}
    environment: [DB_HOST=db, DB_NAME=shop]
  b:
    build: {b}
    environment: [DB_HOST=db, DB_NAME=shop]
  db:
    image: postgres:16
"
    )
}

fn shop_share(report: &ServiceTopology) -> &SharedDatastore {
    report
        .datastores
        .shared
        .iter()
        .find(|s| s.database.as_deref() == Some("shop"))
        .unwrap()
}

#[test]
fn a_migration_with_multibyte_text_near_create_table_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", COMPOSE);
    // One of the two puts the 300-byte window end inside a two-byte `ü`.
    let umlauts = "ü".repeat(200);
    for (file, pad) in [("A", ""), ("B", " ")] {
        put(
            root,
            &format!("orders/Migrations/{file}.cs"),
            &format!("migrationBuilder.CreateTable({pad}name: \"Users\", // {umlauts}\n"),
        );
    }
    let report = analyze_services(root).unwrap();
    assert_eq!(tables(&report, "compose.yaml::orders"), ["users"]);
}

#[test]
fn services_with_the_same_build_context_get_no_tables_and_no_false_sharing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", &two_on_shop(".", "."));
    put(root, "schema.sql", "CREATE TABLE orders (id int);\n");
    let report = analyze_services(root).unwrap();
    assert!(tables(&report, "compose.yaml::a").is_empty());
    assert!(tables(&report, "compose.yaml::b").is_empty());
    let shop = shop_share(&report);
    assert_eq!(shop.scope, SharedDatastoreScope::Database, "{shop:?}");
    assert!(!shop.disjoint_tables);
    for service in ["a", "b"] {
        assert!(
            report.diagnostics.iter().any(|d| d.file == "schema.sql"
                && d.service.as_deref() == Some(service)
                && d.message.contains("same source directory")),
            "{service}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn discovery_exclusions_and_ignores_apply_and_only_test_directories_are_tests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", &two_on_shop("./a", "./b"));
    put(
        root,
        "svelo.toml",
        "[project]\nexclude = [\"a/legacy/**\"]\n",
    );
    put(root, ".gitignore", "generated/\n");
    let entity = |t: &str| format!("@Entity\n@Table(name = \"{t}\")\npublic class X {{}}\n");
    put(root, "a/legacy/Old.java", &entity("legacy"));
    put(root, "a/generated/Gen.java", &entity("generated"));
    put(root, "a/latest-news/News.java", &entity("news"));
    put(root, "a/Contest.java", &entity("contest"));
    put(root, "a/test/Fake.java", &entity("fake"));
    put(root, "a/Shop.Tests/Fake.java", &entity("fake_project"));
    for (path, table) in [
        ("a/Shop.UnitTests/Fake.java", "unit"),
        ("a/Shop.IntegrationTests/Fake.java", "integration"),
        ("a/src/integrationTest/java/Fake.java", "gradle_integration"),
        ("a/src/testFixtures/java/Fake.java", "fixtures"),
        // Production code whose names merely contain "test".
        ("a/latest/Latest.java", "latest"),
        ("a/Testimonials/Quote.java", "testimonials"),
        ("a/Attestation/Proof.java", "attestation"),
        ("a/ABTest/Variant.java", "abtest"),
    ] {
        put(root, path, &entity(table));
    }
    let model = |t: &str| format!("class M(Base):\n    __tablename__ = \"{t}\"\n");
    put(root, "a/test_models.py", &model("pytest_prefix"));
    put(root, "a/models_test.py", &model("pytest_suffix"));
    // A fake DbContext in each service's unit test project names no shared table.
    let fake = "class Fake : DbContext {\n    public DbSet<Order> Orders { get; set; }\n}\n";
    put(root, "a/Shop.UnitTests/Fake.cs", fake);
    put(root, "b/Shop.UnitTests/Fake.cs", fake);
    let report = analyze_services(root).unwrap();
    assert_eq!(
        tables(&report, "compose.yaml::a"),
        [
            "abtest",
            "attestation",
            "contest",
            "latest",
            "news",
            "testimonials"
        ]
    );
    assert_eq!(shop_share(&report).scope, SharedDatastoreScope::Database);
}

#[test]
fn files_beyond_the_per_service_file_limit_are_a_gap() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", &two_on_shop("./a", "./b"));
    for i in 0..5_001 {
        put(
            root,
            &format!("a/t{i}.sql"),
            &format!("create table t{i} (id int);\n"),
        );
    }
    put(root, "b/schema.sql", "CREATE TABLE beta (id int);\n");
    let report = analyze_services(root).unwrap();
    assert_eq!(tables(&report, "compose.yaml::a").len(), 5_000);
    assert!(!shop_share(&report).disjoint_tables);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.service.as_deref() == Some("a")
                && d.message.contains("stopped after 5000 files")),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn shared_build_context_files_count_against_each_service_and_report_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", &two_on_shop(".", "."));
    for i in 0..5_002 {
        put(
            root,
            &format!("t{i}.sql"),
            &format!("create table t{i} (id int);\n"),
        );
    }
    let report = analyze_services(root).unwrap();
    for service in ["a", "b"] {
        let mine = |text: &str| {
            report
                .diagnostics
                .iter()
                .filter(|d| d.service.as_deref() == Some(service) && d.message.contains(text))
                .count()
        };
        assert_eq!(mine("same source directory"), 1, "{service}");
        assert_eq!(mine("stopped after 5000 files"), 1, "{service}");
    }
}

#[test]
fn skipped_files_are_gaps_and_latin1_files_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", &two_on_shop("./a", "./b"));
    put(root, "a/schema.sql", "create table alpha (id int);\n");
    put(root, "b/schema.sql", "CREATE TABLE beta (id int);\n");
    // Latin-1 `é` in a comment, as older SQL scripts have.
    fs::write(
        root.join("b/latin1.sql"),
        b"-- caf\xe9\nCREATE TABLE gamma (id int);\n",
    )
    .unwrap();
    put(root, "b/huge.sql", &"-- padding\n".repeat(100_000));
    let report = analyze_services(root).unwrap();
    assert_eq!(tables(&report, "compose.yaml::b"), ["beta", "gamma"]);
    assert!(!shop_share(&report).disjoint_tables);
    assert!(
        report.diagnostics.iter().any(|d| d.file == "b/huge.sql"
            && d.service.as_deref() == Some("b")
            && d.message.contains("not read: larger than 1 MiB")
            && !d.message.contains("dependency")),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn a_local_dbset_variable_is_no_table() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", COMPOSE);
    put(
        root,
        "orders/Data/Repository.cs",
        "class Repository<TEntity> {\n    public void Add(TEntity e) {\n        DbSet<TEntity> dbSet = _context.Set<TEntity>();\n    }\n    public DbSet<Order> Orders => Set<Order>();\n}\n",
    );
    let report = analyze_services(root).unwrap();
    assert_eq!(tables(&report, "compose.yaml::orders"), ["orders"]);
}

// ---- ticket 08: sqlparser reads `.sql` per statement ----

fn table_json(report: &ServiceTopology, name: &str) -> serde_json::Value {
    let t = report
        .datastores
        .tables
        .iter()
        .find(|t| t.service == "compose.yaml::a" && t.name == name)
        .unwrap_or_else(|| panic!("no table {name}: {:?}", report.datastores.tables));
    serde_json::to_value(t).unwrap()
}

/// (name, lowercase type, nullable) per column.
fn columns(v: &serde_json::Value) -> Vec<(String, String, bool)> {
    v["columns"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| {
                    (
                        c["name"].as_str().unwrap().to_owned(),
                        c["data_type"].as_str().unwrap().to_lowercase(),
                        c["nullable"].as_bool().unwrap(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn postgres_ddl_gives_schema_columns_keys_and_foreign_keys() {
    let dir = pg_site(&[("db/V1__init.sql", "pg/V1__init.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    let customers = table_json(&report, "customers");
    assert_eq!(customers["schema"], "public");
    assert_eq!(
        columns(&customers),
        [
            ("id".into(), "integer".into(), false),
            ("email".into(), "varchar(200)".into(), false),
            ("note".into(), "text".into(), true),
        ]
    );
    assert_eq!(strings(&customers["primary_key"]), ["id"]);
    // Evidence is the line of the CREATE keyword.
    assert_eq!(customers["evidence"][0]["line"], 1);
    let orders = table_json(&report, "orders");
    assert_eq!(orders["schema"], "sales");
    assert_eq!(strings(&orders["primary_key"]), ["id"]);
    let fk = &orders["foreign_keys"][0];
    assert_eq!(strings(&fk["columns"]), ["customer_id"]);
    assert_eq!(fk["referred_schema"], "public");
    assert_eq!(fk["referred_table"], "customers");
    assert_eq!(strings(&fk["referred_columns"]), ["id"]);
    // ALTER TABLE ONLY .. ADD CONSTRAINT .. FOREIGN KEY lands on its table.
    let lines = table_json(&report, "order_lines");
    let fk = &lines["foreign_keys"][0];
    assert_eq!(strings(&fk["columns"]), ["order_id"]);
    assert_eq!(fk["referred_table"], "orders");
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn sql_server_brackets_and_go_batches_are_read() {
    let dir = sql_site(
        "sqlserver://u:p@db:1433/shop",
        "mcr.microsoft.com/mssql/server:2022",
        &[("db/V1.sql", "mssql/V1.sql")],
    );
    let report = analyze_services(dir.path()).unwrap();
    let items = table_json(&report, "order items");
    assert_eq!(items["schema"], "dbo");
    assert_eq!(strings(&items["primary_key"]), ["id"]);
    assert_eq!(
        columns(&items),
        [
            ("Id".into(), "int".into(), false),
            ("Sku".into(), "nvarchar(50)".into(), true),
        ]
    );
    let ship = table_json(&report, "shipments");
    assert_eq!(strings(&ship["primary_key"]), ["id"]);
    let fk = &ship["foreign_keys"][0];
    assert_eq!(fk["referred_table"], "order items");
    assert_eq!(fk["referred_schema"], "dbo");
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn mysql_backticks_and_oracle_ddl_are_read() {
    let dir = sql_site(
        "mysql://u:p@db:3306/shop",
        "mysql:8",
        &[("db/V1.sql", "mysql/V1.sql")],
    );
    let report = analyze_services(dir.path()).unwrap();
    let invoices = table_json(&report, "invoices");
    assert_eq!(invoices["schema"], "shop");
    assert_eq!(strings(&invoices["primary_key"]), ["id"]);
    assert_eq!(
        columns(&invoices)[1],
        ("total".into(), "decimal(10,2)".into(), true)
    );
    let dir = sql_site(
        "oracle://u:p@db:1521/shop",
        "gvenzl/oracle-free:23",
        &[("db/V1.sql", "oracle/V1.sql")],
    );
    let report = analyze_services(dir.path()).unwrap();
    let accounts = table_json(&report, "accounts");
    assert_eq!(accounts["schema"], "app");
    assert_eq!(strings(&accounts["primary_key"]), ["id"]);
    assert!(!columns(&accounts)[0].2);
}

#[test]
fn a_statement_sqlparser_cannot_read_is_a_diagnostic_and_keeps_its_name() {
    let dir = pg_site(&[("db/unparsable.sql", "unread/unparsable.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        tables(&report, "compose.yaml::a"),
        ["broken_one", "ok_one", "ok_two"]
    );
    // The good statements around it are still parsed.
    assert_eq!(columns(&table_json(&report, "ok_two")).len(), 1);
    let d: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.file == "a/db/unparsable.sql")
        .collect();
    assert_eq!(d.len(), 1, "{:?}", report.diagnostics);
    assert!(d[0].message.contains("line 2"), "{}", d[0].message);
}

#[test]
fn truncated_sql_is_a_diagnostic_and_not_a_panic() {
    let dir = pg_site(&[("db/truncated.sql", "unread/truncated.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        tables(&report, "compose.yaml::a"),
        ["before_cut", "cut_off"]
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.file == "a/db/truncated.sql"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn a_schema_counts_for_a_shared_table_only_when_both_sides_name_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "compose.yaml", &two_on_shop("./a", "./b"));
    put(
        root,
        "a/m.sql",
        "CREATE TABLE sales.items (id int);\nCREATE TABLE x.audit (id int);\nCREATE TABLE only_a (id int);\n",
    );
    put(
        root,
        "b/m.sql",
        "CREATE TABLE items (id int);\nCREATE TABLE y.audit (id int);\n",
    );
    let report = analyze_services(root).unwrap();
    let share = shop_share(&report);
    // `items`: one side names no schema; `audit`: the schemas differ.
    assert_eq!(share.scope, SharedDatastoreScope::Table);
    assert_eq!(share.tables, ["items"]);
}

#[test]
fn sql_reading_time_grows_roughly_linearly_with_the_input() {
    let run = |n: usize| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        let sql: String = (0..n)
            .map(|i| {
                format!("CREATE TABLE s.t{i} (id int PRIMARY KEY, o int REFERENCES s.t0 (id));\n")
            })
            .collect();
        put(dir.path(), "a/m.sql", &sql);
        test_clock::fastest(3, || {
            analyze_services(dir.path()).unwrap();
        })
    };
    let (small, large) = (run(1_000), run(8_000));
    // 8x the input must stay far below the 64x of a quadratic reader.
    assert!(large / small < 24.0, "ratio {}", large / small);
}

#[test]
fn tables_without_sql_details_serialize_without_the_new_fields() {
    let dir = shop();
    let report = analyze_services(dir.path()).unwrap();
    let t = report
        .datastores
        .tables
        .iter()
        .find(|t| t.service == "compose.yaml::billing" && t.name == "orders")
        .unwrap();
    let json = serde_json::to_string(t).unwrap();
    for key in ["schema", "columns", "primary_key", "foreign_keys"] {
        assert!(!json.contains(key), "{json}");
    }
}

#[test]
fn deeply_nested_parentheses_are_a_diagnostic_and_keep_the_table() {
    // The parser's recursion limit stops it; no stack overflow.
    let dir = pg_site(&[("db/deep.sql", "unread/deep.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(tables(&report, "compose.yaml::a"), ["deep"]);
    assert!(
        report.diagnostics.iter().any(|d| d.file == "a/db/deep.sql"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn statements_beyond_the_per_file_limit_are_a_gap() {
    let dir = pg_site(&[("db/limit.sql", "unread/statement_limit.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(tables(&report, "compose.yaml::a"), ["early"]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.file == "a/db/limit.sql" && d.message.contains("stopped after 50000")),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn an_embedded_sqlite_service_reads_its_sql_in_the_sqlite_dialect() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "compose.yaml",
        "services:\n  a:\n    build: ./a\n    environment:\n      DATABASE_URL: sqlite:///data/app.db\n",
    );
    put(
        root,
        "a/db/V1.sql",
        &fs::read_to_string(fixture("sqlite/V1.sql")).unwrap(),
    );
    let report = analyze_services(root).unwrap();
    let authors = table_json(&report, "authors");
    assert_eq!(strings(&authors["primary_key"]), ["id"]);
    assert_eq!(
        columns(&authors),
        [
            ("id".into(), "integer".into(), false),
            ("name".into(), "text".into(), false),
        ]
    );
    let books = table_json(&report, "books");
    assert_eq!(strings(&books["primary_key"]), ["id"]);
    let fk = &books["foreign_keys"][0];
    assert_eq!(strings(&fk["columns"]), ["author_id"]);
    assert_eq!(fk["referred_table"], "authors");
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn a_non_relational_store_beside_the_relational_one_keeps_the_dialect() {
    // Each service uses SQL Server plus memcached, DynamoDB or Cosmos DB; its SQL
    // (bracketed names) must still be read in the SQL Server dialect.
    let report = analyze_services(&fixture("e10")).unwrap();
    for svc in ["mem", "dyn", "cos"] {
        let t = report
            .datastores
            .tables
            .iter()
            .find(|t| {
                t.service.ends_with(&format!("aws_ecs_service.{svc}"))
                    && t.name == format!("{svc}_items")
            })
            .unwrap_or_else(|| {
                panic!(
                    "{svc}: {:?} {:?}",
                    report.datastores.tables, report.diagnostics
                )
            });
        let v = serde_json::to_value(t).unwrap();
        assert_eq!(strings(&v["primary_key"]), ["id"], "{svc}");
        assert_eq!(columns(&v)[1].0, "full title", "{svc}");
    }
}

#[test]
fn a_wide_table_is_read_in_linear_time() {
    let run = |n: usize| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        let cols: Vec<String> = (0..n).map(|i| format!("c{i} int")).collect();
        put(
            dir.path(),
            "a/m.sql",
            &format!("CREATE TABLE wide ({});\n", cols.join(", ")),
        );
        min_of_3(|| {
            analyze_services(dir.path()).unwrap();
        })
    };
    let (small, large) = (run(5_000), run(20_000));
    assert!(large / small < 12.0, "ratio {}", large / small);
}

#[test]
fn the_word_scan_fallback_is_read_in_linear_time() {
    // The trailing unclosed quote fails tokenizing, so the whole file is word-scanned.
    let run = |k: usize| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        let mut sql: String = (0..k)
            .map(|i| format!("create table t{i} (id int);\n"))
            .collect();
        sql.push_str("select 'open");
        put(dir.path(), "a/m.sql", &sql);
        min_of_3(|| {
            analyze_services(dir.path()).unwrap();
        })
    };
    let (small, large) = (run(2_000), run(8_000));
    assert!(large / small < 12.0, "ratio {}", large / small);
}

fn min_of_3(f: impl FnMut()) -> f64 {
    test_clock::fastest(3, f)
}

// ---- ticket 09: views, indexes, procedures, functions, triggers ----

fn tbl(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn postgres_views_indexes_functions_procedures_and_triggers_are_listed() {
    let dir = pg_site(&[("db/V1.sql", "../09/pg/objects.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    let want = |name: &str, kind: &str, tables: &[&str], line: u64| {
        let o = object_of(&report, name);
        assert_eq!(
            (o.0.as_str(), o.1.as_str(), o.3, o.4),
            (kind, "app", tbl(tables), line),
            "{name}"
        );
    };
    want("big_orders", "view", &["customers", "orders"], 2);
    // A CTE name is no source table; a materialized view counts as a view.
    want("daily", "view", &["orders"], 3);
    let idx = object_of(&report, "orders_total_idx");
    assert_eq!(
        (idx.0.as_str(), idx.1.as_str(), idx.3, idx.4),
        ("index", "", tbl(&["orders"]), 4)
    );
    let (_, _, _, tables, line) = object_of(&report, "idx2");
    assert_eq!((tables, line), (tbl(&["orders"]), 5));
    want("total", "function", &[], 6);
    want("refresh", "procedure", &[], 7);
    let trg = object_of(&report, "trg");
    assert_eq!(
        (trg.0.as_str(), trg.3, trg.4),
        ("trigger", tbl(&["orders"]), 8)
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn a_t_sql_procedure_body_keeps_the_object_and_the_table_after_it_its_columns() {
    let dir = sql_site(
        "sqlserver://u:p@db:1433/shop",
        "mcr.microsoft.com/mssql/server:2022",
        &[("db/V1.sql", "../09/mssql/procs.sql")],
    );
    let report = analyze_services(dir.path()).unwrap();
    let close = object_of(&report, "usp_close");
    assert_eq!(
        (close.0.as_str(), close.1.as_str(), close.4),
        ("procedure", "dbo", 3)
    );
    let trg = object_of(&report, "trg_orders");
    assert_eq!((trg.0.as_str(), trg.3), ("trigger", tbl(&["orders"])));
    assert_eq!(object_of(&report, "v_orders").3, tbl(&["orders"]));
    assert_eq!(columns(&table_json(&report, "audit")).len(), 2);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn pl_sql_objects_end_with_a_slash_and_the_next_table_is_read() {
    let dir = sql_site(
        "oracle://u:p@db:1521/shop",
        "gvenzl/oracle-free:23",
        &[("db/V1.sql", "../09/oracle/plsql.sql")],
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(object_of(&report, "p1").0, "procedure");
    assert_eq!(object_of(&report, "f1").0, "function");
    let t1 = object_of(&report, "t1");
    assert_eq!((t1.0.as_str(), t1.3), ("trigger", tbl(&["accounts"])));
    assert_eq!(columns(&table_json(&report, "after_slash")).len(), 2);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn a_mysql_delimiter_procedure_keeps_the_object_and_the_next_table() {
    let dir = sql_site(
        "mysql://u:p@db:3306/shop",
        "mysql:8",
        &[("db/V1.sql", "../09/mysql/delimiter.sql")],
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(object_of(&report, "p1").0, "procedure");
    assert_eq!(columns(&table_json(&report, "t")).len(), 2);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn an_unreadable_head_is_a_diagnostic_and_a_readable_head_keeps_the_object() {
    for file in ["truncated_view", "unnamed_index"] {
        let dir = pg_site(&[("db/x.sql", &format!("../09/unread/{file}.sql"))]);
        let report = analyze_services(dir.path()).unwrap();
        assert!(
            objects(&report).is_empty(),
            "{file}: {:?}",
            objects(&report)
        );
        let d: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.file == "a/db/x.sql")
            .collect();
        assert!(
            d.iter().any(|d| d.message.contains("line 2")),
            "{file}: {d:?}"
        );
    }
    let dir = pg_site(&[("db/x.sql", "../09/unread/truncated_trigger.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(object_of(&report, "trg").3, Vec::<String>::new());
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let dir = pg_site(&[("db/x.sql", "../09/unread/view_unparsable.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    let v = object_of(&report, "broken_v");
    assert_eq!((v.0.as_str(), v.3), ("view", Vec::<String>::new()));
    // The unread query is a diagnostic (spec decision r1), not an empty source list.
    let d: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.file == "a/db/x.sql")
        .collect();
    assert!(
        d.iter()
            .any(|d| d.message.contains("line 2") && d.message.contains("view query not read")),
        "{d:?}"
    );
}

#[test]
fn a_view_lists_every_source_table_including_subqueries_and_excluding_ctes() {
    let dir = pg_site(&[("db/x.sql", "../09/pg/view_sources.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        object_of(&report, "deep").3,
        tbl(&[
            "t1",
            "t2",
            "t_cte",
            "t_derived",
            "t_exists",
            "t_in",
            "t_on",
            "t_scalar",
            "t_union"
        ])
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn view_source_merging_grows_linearly_with_joins_and_with_repeated_views() {
    let run = |sql: String| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        put(dir.path(), "a/m.sql", &sql);
        min_of_3(|| {
            analyze_services(dir.path()).unwrap();
        })
    };
    let joins = |n: usize| {
        let mut sql = String::from("CREATE VIEW v AS SELECT * FROM t0");
        (1..n).for_each(|i| sql.push_str(&format!(" JOIN t{i} ON true")));
        sql + ";\n"
    };
    let (small, large) = (run(joins(1_200)), run(joins(4_800)));
    assert!(large / small < 8.0, "joins ratio {}", large / small);
    let repeated = |n: usize| {
        (0..n)
            .map(|i| format!("CREATE OR REPLACE VIEW v AS SELECT * FROM t{i};\n"))
            .collect::<String>()
    };
    let (small, large) = (run(repeated(1_500)), run(repeated(6_000)));
    assert!(large / small < 8.0, "repeated ratio {}", large / small);
}

#[test]
fn lookalikes_are_no_objects() {
    let dir = pg_site(&[("db/x.sql", "../09/unread/lookalikes.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert!(objects(&report).is_empty(), "{:?}", objects(&report));
    assert_eq!(tables(&report, "compose.yaml::a"), ["views"]);
}

#[test]
fn a_service_without_objects_serializes_without_the_field() {
    let dir = shop();
    let report = analyze_services(dir.path()).unwrap();
    let json = serde_json::to_string(&report.datastores).unwrap();
    assert!(!json.contains("objects"), "{json}");
}

#[test]
fn object_reading_time_grows_roughly_linearly_with_the_input() {
    let run = |n: usize| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        let sql: String = (0..n)
            .map(|i| {
                format!(
                    "CREATE INDEX i{i} ON s.t (c);\nCREATE VIEW v{i} AS SELECT * FROM s.t JOIN s.u ON s.u.a = s.t.a;\nCREATE TRIGGER g{i} AFTER INSERT ON s.t FOR EACH ROW EXECUTE FUNCTION f();\n"
                )
            })
            .collect();
        put(dir.path(), "a/m.sql", &sql);
        min_of_3(|| {
            analyze_services(dir.path()).unwrap();
        })
    };
    let (small, large) = (run(500), run(2_000));
    assert!(large / small < 8.0, "ratio {}", large / small);
}

fn view_report(sql: &str) -> ServiceTopology {
    let dir = pg_site(&[]);
    put(dir.path(), "a/db/x.sql", sql);
    analyze_services(dir.path()).unwrap()
}

fn view_tables(select: &str) -> Vec<String> {
    let report = view_report(&format!("CREATE VIEW v AS {select};\n"));
    assert!(
        report.diagnostics.is_empty(),
        "{select}: {:?}",
        report.diagnostics
    );
    object_of(&report, "v").3
}

#[test]
fn deeply_chained_view_queries_are_a_diagnostic_and_the_scan_goes_on() {
    // A stack overflow aborts the whole test binary; that is the red state.
    let chain = |item: &str, glue: &str| vec![item; 50_000].join(glue);
    let shapes = [
        format!("SELECT {} FROM t", chain("1", "+")),
        format!("SELECT 1 FROM t WHERE {}", chain("a = 1", " AND ")),
        format!("SELECT {} FROM t", chain("'a'", "||")),
        format!(
            "SELECT 1 FROM t UNION {}",
            vec!["SELECT 1 FROM t"; 20_000].join(" UNION ")
        ),
        format!("SELECT a{} FROM t", "::int".repeat(5_000)),
    ];
    for select in shapes {
        let sql = format!("CREATE VIEW v AS {select};\nCREATE TABLE after (id int, n int);\n");
        let report = view_report(&sql);
        let v = object_of(&report, "v");
        assert_eq!(
            (v.0.as_str(), v.3),
            ("view", Vec::<String>::new()),
            "{}",
            &select[..40]
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.message.contains("view query not read")),
            "{}: {:?}",
            &select[..40],
            report.diagnostics
        );
        assert_eq!(
            columns(&table_json(&report, "after")).len(),
            2,
            "{}",
            &select[..40]
        );
    }
}

#[test]
fn a_cte_hides_a_table_only_where_it_is_visible() {
    // A CTE reading the table of its own name: the inner name is the table.
    assert_eq!(
        view_tables("WITH orders AS (SELECT * FROM orders WHERE active) SELECT * FROM orders"),
        tbl(&["orders"])
    );
    // An earlier sibling does not see a later one; the main body sees both.
    assert_eq!(
        view_tables(
            "WITH a AS (SELECT * FROM b), b AS (SELECT * FROM t) SELECT * FROM a JOIN b ON true"
        ),
        tbl(&["b", "t"])
    );
    // A CTE inside a subquery does not hide the outer table of that name.
    assert_eq!(
        view_tables(
            "SELECT * FROM orders JOIN (WITH orders AS (SELECT * FROM tinner) SELECT * FROM orders) s ON true"
        ),
        tbl(&["orders", "tinner"])
    );
    // A recursive CTE sees itself.
    assert_eq!(
        view_tables(
            "WITH RECURSIVE r AS (SELECT 1 FROM t UNION ALL SELECT 1 FROM r) SELECT * FROM r"
        ),
        tbl(&["t"])
    );
}

#[test]
fn table_functions_are_no_source_tables() {
    assert_eq!(
        view_tables("SELECT * FROM generate_series(1, 3) g JOIN t ON true"),
        tbl(&["t"])
    );
    assert_eq!(
        view_tables("SELECT * FROM t, LATERAL generate_series(1, t.n) x"),
        tbl(&["t"])
    );
}

#[test]
fn t_sql_table_hints_in_parentheses_keep_the_table_and_lookalikes_are_functions() {
    assert_eq!(view_tables("SELECT * FROM t1 (NOLOCK)"), tbl(&["t1"]));
    assert_eq!(
        view_tables("SELECT * FROM t1 (nolock, ROWLOCK) JOIN t2 (HOLDLOCK) ON true"),
        tbl(&["t1", "t2"])
    );
    for select in [
        "SELECT * FROM t JOIN nolock(1) n ON true",
        "SELECT * FROM t JOIN f(NOLOCK, 1) n ON true",
        "SELECT * FROM t JOIN generate_series(1, 3) n ON true",
        "SELECT * FROM dbo.fn_x() x JOIN t ON true",
        "SELECT * FROM now() n, t",
    ] {
        assert_eq!(view_tables(select), tbl(&["t"]), "{select}");
    }
}

fn assert_unread_view(select: &str) {
    let sql = format!("CREATE VIEW v AS {select};\nCREATE TABLE after (id int, n int);\n");
    let report = view_report(&sql);
    let v = object_of(&report, "v");
    assert_eq!(
        (v.0.as_str(), v.3),
        ("view", Vec::<String>::new()),
        "{}",
        &select[..40]
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.message.contains("view query not read")),
        "{}: {:?}",
        &select[..40],
        report.diagnostics
    );
    assert_eq!(
        columns(&table_json(&report, "after")).len(),
        2,
        "{}",
        &select[..40]
    );
}

#[test]
fn chains_just_under_the_token_cap_are_read_and_dropped_on_a_small_stack() {
    // About 19 000 tokens each; the depth guard breaks the visit, the AST drops normally.
    assert_unread_view(&format!("SELECT {} FROM t", vec!["1"; 9_400].join("+")));
    assert_unread_view(&format!(
        "SELECT 1 FROM t WHERE {}",
        vec!["a=1"; 4_600].join(" AND ")
    ));
}

#[test]
fn a_view_over_the_token_cap_is_not_parsed_and_stays_listed_with_a_diagnostic() {
    assert_unread_view(&format!("SELECT {} FROM t", vec!["1"; 50_000].join("+")));
    // Wide and flat: the price of the cap is an empty source list.
    let joins: String = (1..7_000).map(|i| format!(" JOIN t{i} ON true")).collect();
    assert_unread_view(&format!("SELECT * FROM t0{joins}"));
}

/// A big `.sql` file without tables leaves nothing behind, but a token list grown by
/// doubling leaves freed pages the allocator does not hand to the next file: 25 MB per
/// 1 MiB file, 1.3 GB for 50 files. The scan reserves the token list once instead.
#[test]
fn sql_scan_never_regrows_large_blocks() {
    for statements in [1_000, 60_000] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "compose.yaml", "services:\n  a:\n    build: ./a\n");
        put(root, "a/big.sql", &"SELECT 1;\n".repeat(statements));
        let before = BIG_REALLOCS.with(Cell::get);
        analyze_services(root).unwrap();
        let grown = BIG_REALLOCS.with(Cell::get) - before;
        assert_eq!(grown, 0, "{statements} statements: {grown} large reallocs");
    }
}

// ---- ticket 18: SQL string literals as table accesses ----

#[test]
fn csharp_sql_literals_in_a_call_become_accesses_of_the_owning_service() {
    let dir = pg_site(&[]);
    put(
        dir.path(),
        "a/Repo.cs",
        "class Repo {\n    var q = conn.Query(\n        \"SELECT * FROM shop.orders WHERE id = @id\");\n    var w = conn.Execute($\"DELETE FROM {t} WHERE id = 1\");\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    let json = serde_json::to_value(&report.datastores.accesses).unwrap();
    assert_eq!(json[0]["service"], "compose.yaml::a");
    assert_eq!(json[0]["schema"], "shop");
    assert_eq!(json[0]["table"], "orders");
    assert_eq!(json[0]["mode"], "read");
    assert_eq!(json[0]["evidence"][0]["line"], 3);
    assert_eq!(json.as_array().unwrap().len(), 1);
    assert!(report.diagnostics.iter().any(|d| {
        d.service.as_deref() == Some("a")
            && d.message
                .contains("line 4: SQL string is built at run time")
    }));
}

#[test]
fn a_literal_in_a_custom_wrapper_counts_only_when_it_names_a_known_table() {
    let repo = "class Repo {\n    void M() {\n        _db.Run(\"select id from orders where x = 1\");\n        _db.Run(\"select id from nothing_known where x = 1\");\n        var s = \"Select a file from the orders, please\";\n    }\n}\n";
    // `orders` known from a `.sql` file of the same service.
    let dir = pg_site(&[]);
    put(dir.path(), "a/V1.sql", "create table orders (id int);\n");
    put(dir.path(), "a/Repo.cs", repo);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(accesses_of(&report, "compose.yaml::a"), ["orders read @3"]);
    // No known table: nothing, and no diagnostic.
    let dir = pg_site(&[]);
    put(dir.path(), "a/Repo.cs", repo);
    let report = analyze_services(dir.path()).unwrap();
    assert!(
        report.datastores.accesses.is_empty(),
        "{:?}",
        report.datastores.accesses
    );
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| d.message.contains("SQL string"))
    );
}

#[test]
fn a_table_known_from_another_service_makes_a_wrapper_literal_an_access() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "compose.yaml",
        "services:\n  a:\n    build: ./a\n    environment:\n      DATABASE_URL: postgres://u:p@db:5432/shop\n  b:\n    build: ./b\n    environment:\n      DATABASE_URL: postgres://u:p@db:5432/shop\n  db:\n    image: postgres:16\n",
    );
    put(root, "b/V1.sql", "create table orders (id int);\n");
    put(
        root,
        "a/Repo.cs",
        "class Repo { void M() { _db.Run(\"update orders set x = 1 where id = 2\"); } }\n",
    );
    let report = analyze_services(root).unwrap();
    assert_eq!(accesses_of(&report, "compose.yaml::a"), ["orders write @1"]);
}

/// A site whose service `a` knows the tables users, orders, history, list, files and late.
fn known_tables_site() -> tempfile::TempDir {
    let dir = pg_site(&[]);
    put(
        dir.path(),
        "a/V1.sql",
        "create table users (id int);\ncreate table orders (id int, uid int);\ncreate table history (id int);\ncreate table list (id int);\ncreate table files (id int);\ncreate table late (id int);\n",
    );
    dir
}

#[test]
fn a_candidate_needs_all_of_its_tables_known() {
    let dir = known_tables_site();
    put(
        dir.path(),
        "a/Repo.cs",
        "class Repo {\n    void M() {\n        var a = \"Delete from history, then refresh\";\n        var b = \"Delete files from the server\";\n        _db.Run(\"select u.id from users u join orders o on o.uid = u.id\");\n        _db.Run(\"select * from users join not_known on 1 = 1\");\n    }\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        accesses_of(&report, "compose.yaml::a"),
        ["orders read @5", "users read @5"]
    );
}

#[test]
fn delete_from_list_is_the_accepted_narrow_overlap_with_a_known_table() {
    // Prose that is a complete statement over known tables only cannot be told from SQL.
    let dir = known_tables_site();
    put(
        dir.path(),
        "a/Repo.cs",
        "class Repo { string s = \"Delete from list\"; }\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(accesses_of(&report, "compose.yaml::a"), ["list write @1"]);
}

#[test]
fn the_candidate_limit_is_per_file_with_one_diagnostic_for_the_file() {
    let dir = known_tables_site();
    let many: String = (0..250)
        .map(|i| format!("    string s{i} = \"select id from unknown_{i} where x = 1\";\n"))
        .collect();
    put(dir.path(), "a/A.cs", &format!("class A {{\n{many}}}\n"));
    put(
        dir.path(),
        "a/B.cs",
        "class B {\n    void M() { _db.Run(\"DELETE FROM late WHERE id = 1\"); }\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(accesses_of(&report, "compose.yaml::a"), ["late write @2"]);
    let caps: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.message.contains("SQL-like strings than the limit"))
        .collect();
    assert_eq!(caps.len(), 1, "{caps:?}");
    assert_eq!(caps[0].file, "a/A.cs");
}

#[test]
fn java_kotlin_and_mybatis_statements_are_accesses_and_other_xml_is_not_read() {
    let dir = pg_site(&[]);
    let (root, fixtures) = (
        dir.path(),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/19"),
    );
    for (to, from) in [
        ("a/OrderRepository.java", "java/OrderRepository.java"),
        ("a/Orders.kt", "kotlin/OrderRepository.kt"),
        ("a/OrderMapper.xml", "mybatis/OrderMapper.xml"),
    ] {
        put(root, to, &fs::read_to_string(fixtures.join(from)).unwrap());
    }
    put(
        root,
        "a/pom.xml",
        "<project><select>SELECT * FROM never_read</select></project>\n",
    );
    let report = analyze_services(root).unwrap();
    let got = accesses_of(&report, "compose.yaml::a");
    // The first evidence line per access, files in path order (mapper before sources).
    assert_eq!(
        got,
        [
            "carts read @7",
            "carts write @13",
            "items write @7",
            "orders read @6",
            "orders write @9"
        ]
    );
}

#[test]
fn xml_files_do_not_use_the_budget_of_the_source_files() {
    let dir = pg_site(&[]);
    for i in 0..5_000 {
        put(dir.path(), &format!("a/b{i}.xml"), "<project/>\n");
    }
    put(dir.path(), "a/zz.sql", "create table late (id int);\n");
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(tables(&report, "compose.yaml::a"), ["late"]);
    assert_eq!(count_diagnostics(&report, "stopped after 5000 files"), 0);
    assert_eq!(count_diagnostics(&report, "XML files"), 0);
}

#[test]
fn the_source_file_limit_counts_as_before_without_xml() {
    let dir = pg_site(&[]);
    for i in 0..5_001 {
        put(
            dir.path(),
            &format!("a/t{i}.sql"),
            &format!("create table t{i} (id int);\n"),
        );
    }
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(tables(&report, "compose.yaml::a").len(), 5_000);
    assert_eq!(count_diagnostics(&report, "stopped after 5000 files"), 1);
    assert_eq!(count_diagnostics(&report, "XML files"), 0);
}

#[test]
fn xml_files_beyond_their_own_budget_are_one_diagnostic_and_not_read() {
    // The walk order is not fixed: every file is a mapper, so exactly the budget is read.
    let dir = pg_site(&[]);
    for i in 0..5_001 {
        put(
            dir.path(),
            &format!("a/x{i}.xml"),
            &format!(
                "<mapper namespace=\"a\"><select id=\"s\">SELECT * FROM t{i}</select></mapper>\n"
            ),
        );
    }
    put(dir.path(), "a/early.sql", "create table early (id int);\n");
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(tables(&report, "compose.yaml::a"), ["early"]);
    assert_eq!(count_diagnostics(&report, "XML files"), 1);
    assert_eq!(count_diagnostics(&report, "stopped after 5000 files"), 0);
    assert_eq!(report.datastores.accesses.len(), 5_000);
}

#[test]
fn an_xml_file_over_one_mib_is_read_only_when_it_is_a_mapper() {
    let pad = "<!-- padding -->\n".repeat(70_000);
    let plain = pg_site(&[]);
    put(plain.path(), "a/small.xml", "<project/>\n");
    let base = analyze_services(plain.path()).unwrap();
    put(
        plain.path(),
        "a/big.xml",
        &format!("<project>\n{pad}</project>\n"),
    );
    let report = analyze_services(plain.path()).unwrap();
    assert!(
        !report.diagnostics.iter().any(|d| d.file == "a/big.xml"),
        "{:?}",
        report.diagnostics
    );
    assert_eq!(report.complete, base.complete);
    let mapper = pg_site(&[]);
    put(
        mapper.path(),
        "a/big.xml",
        &format!("<mapper>\n{pad}</mapper>\n"),
    );
    let report = analyze_services(mapper.path()).unwrap();
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.file == "a/big.xml" && d.message.contains("not read: larger than 1 MiB")),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn java_and_kotlin_wrapper_literals_count_only_with_all_tables_known() {
    let dir = known_tables_site();
    put(
        dir.path(),
        "a/Repo.java",
        "class Repo {\n    void m() {\n        db.run(\"select u.id from users u join orders o on o.uid = u.id\");\n        db.run(\"select * from users join not_known on 1 = 1\");\n    }\n}\n",
    );
    put(
        dir.path(),
        "a/Repo.kt",
        "class Repo2 {\n    fun m() {\n        db.run(\"delete from history where id = 1\")\n        db.run(\"select * from files join not_known2 on 1 = 1\")\n    }\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        accesses_of(&report, "compose.yaml::a"),
        ["history write @3", "orders read @3", "users read @3"]
    );
}

// ---- ticket 25: one file budget per extension class ----

#[test]
fn yaml_and_json_files_do_not_use_the_budget_of_the_source_files() {
    let dir = pg_site(&[]);
    for i in 0..2_500 {
        put(dir.path(), &format!("a/c{i}.yaml"), "key: 1\n");
        put(dir.path(), &format!("a/d{i}.json"), "{}\n");
    }
    put(dir.path(), "a/zz.sql", "create table late (id int);\n");
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(tables(&report, "compose.yaml::a"), ["late"]);
    assert_eq!(
        count_diagnostics(
            &report,
            "Table scan of the service stopped after 5000 files"
        ),
        0
    );
    assert_eq!(count_diagnostics(&report, "XML files"), 0);
}

fn mapper(table: &str) -> String {
    format!("<mapper namespace=\"a\"><select id=\"s\">SELECT * FROM {table}</select></mapper>\n")
}

/// Messages of the diagnostics of service `a` that contain `text`.
fn diagnostic_texts(report: &ServiceTopology, text: &str) -> Vec<String> {
    report
        .diagnostics
        .iter()
        .filter(|d| d.service.as_deref() == Some("a") && d.message.contains(text))
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn script_files_do_not_use_the_budget_of_the_entities_and_sql_tables() {
    for (java, web) in [
        ("a", "a"),
        ("a/src/main/java", "a/frontend/src"),
        ("a/src/main/java", "a/src/main/webapp"),
    ] {
        let dir = pg_site(&[]);
        for i in 0..100 {
            put(
                dir.path(),
                &format!("{java}/E{i}.java"),
                &format!("@Entity\n@Table(name = \"e{i}\")\npublic class E{i} {{}}\n"),
            );
        }
        put(dir.path(), "a/zz.sql", "create table late (id int);\n");
        for i in 0..6_000 {
            put(dir.path(), &format!("{web}/x{i}.tsx"), "x\n");
        }
        let report = analyze_services(dir.path()).unwrap();
        assert_eq!(
            tables(&report, "compose.yaml::a").len(),
            101,
            "{java} {web}"
        );
        assert_eq!(
            count_diagnostics(
                &report,
                "Table scan of the service stopped after 5000 files"
            ),
            0
        );
        assert_eq!(
            count_diagnostics(&report, "JavaScript and TypeScript files"),
            1
        );
    }
}

#[test]
fn yaml_files_do_not_use_the_budget_of_the_mappers() {
    let dir = pg_site(&[]);
    for i in 0..20 {
        put(
            dir.path(),
            &format!("a/conf/m{i}.xml"),
            &mapper(&format!("mt{i}")),
        );
    }
    for i in 0..5_500 {
        put(dir.path(), &format!("a/zz/c{i}.yaml"), "k: 1\n");
    }
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(report.datastores.accesses.len(), 20);
    assert_eq!(count_diagnostics(&report, "YAML and JSON files"), 1);
    assert_eq!(count_diagnostics(&report, "XML files"), 0);
}

#[test]
fn a_full_class_takes_nothing_from_any_other_class() {
    for (ext, text) in [
        ("tsx", "x\n"),
        ("go", "x\n"),
        ("php", "x\n"),
        ("rb", "x\n"),
        ("rs", "x\n"),
        ("yaml", "k: 1\n"),
        ("xml", "<project/>\n"),
    ] {
        let dir = pg_site(&[]);
        for i in 0..5_001 {
            put(dir.path(), &format!("a/flood/f{i}.{ext}"), text);
        }
        put(
            dir.path(),
            "a/E.java",
            "@Entity\n@Table(name = \"ent\")\npublic class E {}\n",
        );
        put(dir.path(), "a/zz.sql", "create table late (id int);\n");
        put(dir.path(), "a/zz/m.xml", &mapper("mt"));
        let report = analyze_services(dir.path()).unwrap();
        let found = tables(&report, "compose.yaml::a");
        assert_eq!(found, ["ent", "late"], "{ext}");
        let expected = usize::from(ext != "xml");
        assert_eq!(report.datastores.accesses.len(), expected, "{ext}");
        assert_eq!(
            count_diagnostics(
                &report,
                "Table scan of the service stopped after 5000 files"
            ),
            0,
            "{ext}"
        );
    }
}

#[test]
fn the_source_and_xml_budget_diagnostics_keep_their_text() {
    let dir = pg_site(&[]);
    for i in 0..5_001 {
        put(
            dir.path(),
            &format!("a/t{i}.sql"),
            "create table t (id int);\n",
        );
        put(dir.path(), &format!("a/x{i}.xml"), "<project/>\n");
    }
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        diagnostic_texts(&report, "stopped after"),
        ["Table scan of the service stopped after 5000 files; tables in later files are unknown."]
    );
    assert_eq!(
        diagnostic_texts(&report, "XML files"),
        ["Service a has more than 5000 XML files; later ones are not checked for MyBatis mappers."]
    );
}

#[test]
fn an_oversized_file_is_silent_as_configuration_and_a_diagnostic_as_source() {
    let big = "# padding\n".repeat(120_000);
    for (ext, expected) in [
        ("yaml", 0),
        ("yml", 0),
        ("json", 0),
        ("go", 1),
        ("prisma", 1),
        ("rb", 1),
        ("php", 1),
        ("rs", 1),
    ] {
        let dir = pg_site(&[]);
        put(dir.path(), &format!("a/big.{ext}"), &big);
        let report = analyze_services(dir.path()).unwrap();
        assert_eq!(
            count_diagnostics(&report, "larger than 1 MiB"),
            expected,
            "{ext}"
        );
    }
}

// ---- ticket 26: a mention carries its declared schema ----

/// The schema of table `orders` of service `a` after `files` (path below `a/`, text).
fn orm_schema(files: &[(&str, &str)]) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
    put(dir.path(), "b/readme.txt", "x");
    for (path, text) in files {
        put(dir.path(), &format!("a/{path}"), text);
    }
    let report = analyze_services(dir.path()).unwrap();
    let t: Vec<_> = report
        .datastores
        .tables
        .iter()
        .filter(|t| t.service == "compose.yaml::a" && t.name == "orders")
        .collect();
    assert_eq!(t.len(), 1, "{:?}", report.datastores.tables);
    t[0].schema.clone()
}

#[test]
fn orm_readers_deliver_the_declared_schema() {
    let sales = Some("sales".to_owned());
    let cases: [(&str, &str); 7] = [
        (
            "O.cs",
            "[Table(\"orders\", Schema = \"sales\")]\npublic class Order {}\n",
        ),
        (
            "C.cs",
            "class C { void M(ModelBuilder b) { b.Entity<Order>().ToTable(\"orders\", \"sales\"); } }\n",
        ),
        (
            "D.cs",
            "class C { void M(ModelBuilder b) { b.Entity<Order>().ToTable(\"orders\", schema: \"sales\"); } }\n",
        ),
        (
            "O.java",
            "@Entity\n@Table(name = \"orders\", schema = \"sales\")\npublic class Order {}\n",
        ),
        (
            "O.kt",
            "@Entity\n@Table(name = \"orders\", catalog = \"c\", schema = \"sales\")\nclass Order\n",
        ),
        (
            "o.ts",
            "@Entity({ name: \"orders\", schema: \"sales\" })\nexport class Order {}\n",
        ),
        (
            "o.py",
            "class Order(Base):\n    __tablename__ = \"orders\"\n    __table_args__ = {\"schema\": \"sales\"}\n",
        ),
    ];
    for (path, text) in cases {
        assert_eq!(orm_schema(&[(path, text)]), sales, "{path}");
    }
}

#[test]
fn a_schema_that_is_not_a_literal_stays_unknown_and_the_table_is_read() {
    for (path, text) in [
        (
            "L.java",
            "@Entity\n@Table(name = \"orders\", myschema = \"x\", catalog = \"schema\")\npublic class Order {}\n",
        ),
        (
            "t.py",
            "class O(Base):\n    __tablename__ = \"orders\"\n    __table_args__ = ({\"schema\": \"x\"},)\n",
        ),
        (
            "O.java",
            "@Entity\n@Table(name = \"orders\", schema = SCHEMA)\npublic class Order {}\n",
        ),
        (
            "O.cs",
            "[Table(\"orders\", Schema = Schemas.Sales)]\npublic class Order {}\n",
        ),
        (
            "o.py",
            "class O(Base):\n    __tablename__ = \"orders\"\n    __table_args__ = {\"schema\": SCHEMA}\n",
        ),
    ] {
        assert_eq!(orm_schema(&[(path, text)]), None, "{path}");
    }
}

#[test]
fn an_orm_mention_without_schema_and_sql_with_one_stay_one_table_with_that_schema() {
    let java = "@Entity\n@Table(name = \"orders\")\npublic class Order {}\n";
    let sql = "CREATE TABLE sales.orders (id int);\n";
    assert_eq!(
        orm_schema(&[("O.java", java), ("m.sql", sql)]),
        Some("sales".into())
    );
    // The ORM names a schema, the SQL none: that schema.
    let java = "@Entity\n@Table(name = \"orders\", schema = \"sales\")\npublic class Order {}\n";
    assert_eq!(
        orm_schema(&[
            ("O.java", java),
            ("m.sql", "CREATE TABLE orders (id int);\n")
        ]),
        Some("sales".into())
    );
    // They disagree: one entry, the SQL definition wins (as for `a.orders` and `b.orders`).
    assert_eq!(
        orm_schema(&[
            ("O.java", java),
            ("m.sql", "CREATE TABLE crm.orders (id int);\n")
        ]),
        Some("crm".into())
    );
}

#[test]
fn an_orm_schema_counts_for_a_shared_table_like_an_sql_schema() {
    let java = "@Entity\n@Table(name = \"orders\", schema = \"sales\")\npublic class Order {}\n";
    let share = |b_path: &str, b_text: &str| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        put(dir.path(), "a/O.java", java);
        put(dir.path(), &format!("b/{b_path}"), b_text);
        let report = analyze_services(dir.path()).unwrap();
        shop_share(&report).scope
    };
    assert_ne!(
        share("m.sql", "CREATE TABLE crm.orders (id int);\n"),
        SharedDatastoreScope::Table
    );
    assert_eq!(
        share("m.sql", "CREATE TABLE sales.orders (id int);\n"),
        SharedDatastoreScope::Table
    );
    assert_eq!(
        share(
            "O.java",
            "@Entity\n@Table(name = \"orders\")\nclass Order {}\n"
        ),
        SharedDatastoreScope::Table
    );
}

#[test]
fn a_schema_in_a_comment_or_a_nested_value_is_not_the_tables_schema() {
    let cases: [(&str, &str); 11] = [
        (
            "c.py",
            "class O(Base):\n    __tablename__ = \"orders\"\n    # __table_args__ = {\"schema\": \"x\"}\n",
        ),
        (
            "n.py",
            "class O(Base):\n    __tablename__ = \"orders\"\n    __table_args__ = {\"comment\": \"c\", \"info\": {\"schema\": \"x\"}}\n",
        ),
        (
            "B.java",
            "@Entity\n@Table(name = \"orders\" /* schema = \"x\" */)\npublic class Order {}\n",
        ),
        (
            "L.java",
            "@Entity\n@Table(name = \"orders\",\n  // schema = \"x\"\n  catalog = \"c\")\npublic class Order {}\n",
        ),
        (
            "K.kt",
            "@Entity\n@Table(name = \"orders\" /* schema = \"x\" */)\nclass Order\n",
        ),
        (
            "L.cs",
            "// [Table(\"orders\", Schema = \"x\")]\npublic class Order {}\n",
        ),
        (
            "B.cs",
            "/* [Table(\"orders\", Schema = \"x\")] */\npublic class Order {}\n",
        ),
        (
            "T.cs",
            "class C { void M(ModelBuilder b) { b.Entity<Order>().ToTable(\"orders\" /* \"x\" */); } }\n",
        ),
        (
            "c.ts",
            "@Entity({ name: \"orders\",\n  // schema: \"x\"\n})\nexport class Order {}\n",
        ),
        (
            "n.ts",
            "@Entity({ name: \"orders\", engine: { schema: \"x\" } })\nexport class Order {}\n",
        ),
        (
            "N.java",
            "@Entity\n@Table(name = \"orders\", indexes = {@Index(columnList = \"a\", schema = \"x\")})\npublic class Order {}\n",
        ),
    ];
    for (path, text) in cases {
        assert_eq!(orm_schema(&[(path, text)]), None, "{path}");
    }
}

#[test]
fn the_smallest_schema_wins_whatever_the_file_names_or_order() {
    let java = |s: &str| {
        format!("@Entity\n@Table(name = \"orders\", schema = \"{s}\")\npublic class Order {{}}\n")
    };
    let sql = |s: &str| format!("CREATE TABLE {s}.orders (id int);\n");
    for (a, z) in [("aaa", "zzz"), ("zzz", "aaa")] {
        let (ja, jz) = (java(a), java(z));
        for files in [
            [("A.java", ja.as_str()), ("Z.java", jz.as_str())],
            [("Z.java", jz.as_str()), ("A.java", ja.as_str())],
        ] {
            assert_eq!(orm_schema(&files), Some("aaa".into()), "{files:?}");
        }
        let (sa, sz) = (sql(a), sql(z));
        for files in [
            [("a.sql", sa.as_str()), ("z.sql", sz.as_str())],
            [("z.sql", sz.as_str()), ("a.sql", sa.as_str())],
        ] {
            assert_eq!(orm_schema(&files), Some("aaa".into()), "{files:?}");
        }
    }
}

// Shared tables from accesses (ticket 21).

fn cs(calls: &[&str]) -> String {
    let body: String = calls
        .iter()
        .map(|c| format!("    var x = conn.{c};\n"))
        .collect();
    format!("class Repo {{\n{body}}}\n")
}

const A: &str = "compose.yaml::a";

fn writers(share: &SharedDatastore) -> Vec<(String, Vec<String>)> {
    share
        .writers
        .iter()
        .map(|w| (w.table.clone(), w.services.clone()))
        .collect()
}

fn shop_with(a: &[&str], b: &[&str]) -> ServiceTopology {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
    put(dir.path(), "a/Repo.cs", &cs(a));
    put(dir.path(), "b/Repo.cs", &cs(b));
    analyze_services(dir.path()).unwrap()
}

#[test]
fn a_writer_and_a_reader_of_one_table_share_it_without_any_mapping() {
    let report = shop_with(
        &["Execute(\"UPDATE orders SET s = 1 WHERE id = 2\")"],
        &["Query(\"SELECT * FROM orders\")"],
    );
    let share = shop_share(&report);
    assert_eq!(share.scope, SharedDatastoreScope::Table);
    assert_eq!(share.tables, ["orders"]);
    assert_eq!(writers(share), [("orders".into(), vec![A.to_owned()])]);
    assert!(!share.disjoint_tables);
}

#[test]
fn two_readers_share_the_table_and_nobody_writes_it() {
    let q = ["Query(\"SELECT * FROM orders\")"];
    let report = shop_with(&q, &q);
    let share = shop_share(&report);
    assert_eq!(share.scope, SharedDatastoreScope::Table);
    assert_eq!(share.tables, ["orders"]);
    assert!(share.writers.is_empty());
}

#[test]
fn a_ddl_mention_names_a_table_but_is_no_write() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
    put(
        dir.path(),
        "a/Repo.cs",
        &cs(&["Query(\"SELECT * FROM orders\")"]),
    );
    put(dir.path(), "b/m.sql", "CREATE TABLE orders (id int);\n");
    let report = analyze_services(dir.path()).unwrap();
    let share = shop_share(&report);
    assert_eq!(share.scope, SharedDatastoreScope::Table);
    assert_eq!(share.tables, ["orders"]);
    assert!(share.writers.is_empty());
    put(
        dir.path(),
        "a/Repo.cs",
        &cs(&["Execute(\"DELETE FROM orders\")"]),
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        writers(shop_share(&report)),
        [("orders".into(), vec![A.to_owned()])]
    );
}

#[test]
fn a_schema_counts_for_shared_accesses_only_when_both_sides_name_one() {
    let w = ["Execute(\"UPDATE sales.orders SET s = 1\")"];
    let report = shop_with(&w, &["Query(\"SELECT * FROM orders\")"]);
    assert_eq!(shop_share(&report).tables, ["orders"]);
    let report = shop_with(&w, &["Query(\"SELECT * FROM crm.orders\")"]);
    let share = shop_share(&report);
    assert_eq!(share.scope, SharedDatastoreScope::Database);
    assert!(share.tables.is_empty() && share.writers.is_empty());
    let report = shop_with(&w, &["Query(\"SELECT * FROM sales.orders\")"]);
    assert_eq!(shop_share(&report).tables, ["orders"]);
}

#[test]
fn a_service_with_two_relational_datastores_contributes_no_access() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "compose.yaml",
        "services:
  a:
    build: ./a
    environment:
      DATABASE_URL: postgres://u:p@db:5432/shop
      OTHER_URL: mysql://u:p@db2:3306/crm
  b:
    build: ./b
    environment: [DB_HOST=db, DB_NAME=shop]
  db:
    image: postgres:16
  db2:
    image: mysql:8
",
    );
    put(
        root,
        "a/Repo.cs",
        &cs(&["Execute(\"UPDATE orders SET s = 1\")"]),
    );
    put(root, "b/Repo.cs", &cs(&["Query(\"SELECT * FROM orders\")"]));
    let report = analyze_services(root).unwrap();
    assert_eq!(accesses_of(&report, A).len(), 1);
    let share = shop_share(&report);
    assert_eq!(share.scope, SharedDatastoreScope::Database);
    assert!(share.tables.is_empty() && share.writers.is_empty());
    assert_eq!(
        count_diagnostics(&report, "uses several relational datastores"),
        1
    );
}

#[test]
fn disjoint_tables_need_that_no_sql_of_a_service_is_unread() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
    put(dir.path(), "a/m.sql", "CREATE TABLE only_a (id int);\n");
    put(dir.path(), "b/m.sql", "CREATE TABLE only_b (id int);\n");
    let report = analyze_services(dir.path()).unwrap();
    assert!(shop_share(&report).disjoint_tables);
    let unread = [
        "Execute($\"DELETE FROM {t} WHERE id = 1\")",
        "Execute(\"DELETE t WHERE id = 1\")",
    ];
    for call in unread {
        put(dir.path(), "b/Repo.cs", &cs(&[call]));
        let report = analyze_services(dir.path()).unwrap();
        assert!(!shop_share(&report).disjoint_tables, "{call}");
    }
}

#[test]
fn three_services_sharing_two_tables_list_their_writers_sorted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "compose.yaml",
        "services:
  c:
    build: ./c
    environment: [DB_HOST=db, DB_NAME=shop]
  b:
    build: ./b
    environment: [DB_HOST=db, DB_NAME=shop]
  a:
    build: ./a
    environment: [DB_HOST=db, DB_NAME=shop]
  db:
    image: postgres:16
",
    );
    let w = |t: &str| format!("Execute(\"UPDATE {t} SET x = 1\")");
    let r = |t: &str| format!("Query(\"SELECT * FROM {t}\")");
    put(root, "c/Repo.cs", &cs(&[&w("orders"), &w("items")]));
    put(root, "b/Repo.cs", &cs(&[&r("orders"), &w("items")]));
    put(root, "a/Repo.cs", &cs(&[&r("orders"), &r("items")]));
    let report = analyze_services(root).unwrap();
    let share = shop_share(&report);
    assert_eq!(share.tables, ["items", "orders"]);
    let ids = |s: &[&str]| {
        s.iter()
            .map(|x| format!("compose.yaml::{x}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        writers(share),
        [
            ("items".into(), ids(&["b", "c"])),
            ("orders".into(), ids(&["c"]))
        ]
    );
    assert_eq!(share.services, ids(&["a", "b", "c"]));
}

#[test]
fn shared_table_evaluation_grows_roughly_linearly_with_the_accesses() {
    let run = |n: usize| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        let call = |i: usize, verb: &str| format!("{verb}(\"SELECT * FROM t{i}\")");
        let a: Vec<String> = (0..n).map(|i| call(i, "Query")).collect();
        let b: Vec<String> = (0..n).map(|i| call(i, "Execute")).collect();
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        let b: Vec<&str> = b.iter().map(String::as_str).collect();
        // One file per 150 literals keeps each below the per-file candidate limit.
        for (svc, calls) in [("a", a), ("b", b)] {
            for (k, chunk) in calls.chunks(150).enumerate() {
                put(dir.path(), &format!("{svc}/R{k}.cs"), &cs(chunk));
            }
        }
        test_clock::fastest(3, || {
            let r = analyze_services(dir.path()).unwrap();
            assert_eq!(shop_share(&r).tables.len(), n);
        })
    };
    let (small, large) = (run(300), run(1_200));
    assert!(large / small < 8.0, "ratio {}", large / small);
}

/// The same tables in many `.sql` files: the heap peak of the read is that of one file plus
/// the evidence per file, not one table definition per file and statement until the end.
#[test]
fn sql_ddl_files_leave_no_definitions_behind() {
    let table = |t: usize| {
        let cols: String = (0..40)
            .map(|c| format!("  col_{c} varchar(40) NOT NULL,\n"))
            .collect();
        format!("CREATE TABLE t{t} (\n{cols}  id int PRIMARY KEY\n);\n")
    };
    let file: String = (0..10).map(table).collect();
    let peak = |files: usize| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "compose.yaml", "services:\n  a:\n    build: ./a\n");
        for i in 0..files {
            put(root, &format!("a/f{i}.sql"), &file);
        }
        let base = LIVE.with(Cell::get);
        PEAK.with(|p| p.set(base));
        analyze_services(root).unwrap();
        PEAK.with(Cell::get) - base
    };
    let (one, many) = (peak(1), peak(60));
    assert!(
        (many as f64) < 1.5 * one as f64,
        "1 file peaks at {one} B, 60 files at {many} B"
    );
}

// ---- sql-followups 03: line numbers from a table built once per file ----

#[test]
fn python_tablename_reading_grows_linearly_and_keeps_wrapped_lines() {
    let source = |n: usize, head: &str| -> String {
        (0..n)
            .map(|i| format!("{head}__tablename__ =\n        \"t{i}\"\n"))
            .collect()
    };
    let site = |n: usize| {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
        // No class lines: the python reader scans to the next `class`, and a class-free file is its worst case.
        put(dir.path(), "a/m.py", &source(n, ""));
        dir
    };
    let (s_dir, l_dir) = (site(1_500), site(6_000));
    let (small, large) = test_clock::fastest_pair(
        3,
        || {
            analyze_services(s_dir.path()).unwrap();
        },
        || {
            analyze_services(l_dir.path()).unwrap();
        },
    );
    assert!(
        small >= 0.02,
        "small run {small} s is below the clock floor"
    );
    assert!(large / small < 8.0, "ratio {}", large / small);

    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "compose.yaml", &two_on_shop("./a", "./b"));
    put(dir.path(), "a/m.py", &source(3, "class C(Base):\n    "));
    let report = analyze_services(dir.path()).unwrap();
    let lines: Vec<u64> = report
        .datastores
        .tables
        .iter()
        .flat_map(|t| {
            t.evidence
                .iter()
                .filter(|e| e.file.ends_with("m.py"))
                .map(|e| e.line.unwrap_or(0) as u64)
        })
        .collect();
    assert_eq!(lines, [2, 5, 8], "{lines:?}");
}

// ---- sql-followups 10: DDL forms that were dropped without a word ----

fn ddl_diagnostics(file: &str) -> (ServiceTopology, Vec<String>) {
    let dir = pg_site(&[(
        "db/x.sql",
        &format!("../../sql-followups/10/unread/{file}.sql"),
    )]);
    let report = analyze_services(dir.path()).unwrap();
    let d = report
        .diagnostics
        .iter()
        .filter(|d| d.file == "a/db/x.sql")
        .map(|d| d.message.clone())
        .collect();
    (report, d)
}

#[test]
fn a_foreign_key_to_a_non_plain_target_is_a_diagnostic_with_its_line() {
    let (report, d) = ddl_diagnostics("fk_target");
    assert_eq!(d.len(), 1, "{d:?}");
    assert!(
        d[0].starts_with("line 2:") && d[0].contains("foreign key target not read"),
        "{d:?}"
    );
    assert_eq!(tables(&report, "compose.yaml::a"), ["child"]);
}

#[test]
fn a_temp_table_is_no_table_and_no_diagnostic() {
    let dir = pg_site(&[("db/x.sql", "../../sql-followups/10/temp_table.sql")]);
    let report = analyze_services(dir.path()).unwrap();
    assert!(tables(&report, "compose.yaml::a").is_empty());
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    assert!(report.complete);
}

#[test]
fn a_head_with_an_unknown_word_is_a_diagnostic_naming_the_word() {
    for (file, word) in [
        ("algorithm_view", "SECURITY"),
        ("force_view", "FORCE"),
        ("fulltext_index", "FULLTEXT"),
        ("spatial_index", "SPATIAL"),
        ("bitmap_index", "BITMAP"),
        ("constraint_trigger", "CONSTRAINT"),
    ] {
        let (report, d) = ddl_diagnostics(file);
        assert_eq!(d.len(), 1, "{file}: {d:?}");
        assert!(
            d[0].starts_with("line 2:") && d[0].contains(&format!("`{word}`")),
            "{file}: {d:?}"
        );
        assert!(objects(&report).is_empty(), "{file}: not read");
    }
}

#[test]
fn ddl_lookalikes_get_no_diagnostic() {
    let (report, d) = ddl_diagnostics("lookalikes");
    assert!(d.is_empty(), "{d:?}");
    assert!(report.complete);
    let mut kinds: Vec<_> = objects(&report).into_iter().map(|o| o.2).collect();
    kinds.sort();
    assert_eq!(kinds, ["ix_u", "mv_ok", "v_ok"], "{kinds:?}");
}

/// Diagnostics about `Repo.cs` in a source directory two services share (ticket 13).
fn shared_dir_notes(dir: &str) -> usize {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sql-followups/13")
        .join(dir);
    analyze_services(&root)
        .unwrap()
        .diagnostics
        .iter()
        .filter(|d| d.file == "Repo.cs" && d.message.contains("same source directory"))
        .count()
}

#[test]
fn a_sql_literal_in_a_file_two_services_share_is_a_diagnostic_for_each() {
    assert_eq!(shared_dir_notes("unread/shared"), 2);
}

#[test]
fn a_shared_file_without_a_sql_literal_stays_silent() {
    assert_eq!(shared_dir_notes("lookalike/shared"), 0);
}

#[test]
fn log_messages_that_start_like_sql_in_a_shared_file_stay_silent() {
    assert_eq!(shared_dir_notes("lookalike/shared_log"), 0);
}
