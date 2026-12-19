// Tests of the gorm reader (ticket 13).
use super::support::*;
use std::{fs, path::Path};
use svelo_engine::analyze_services;

const SERVICE: &str = "compose.yaml::a";

/// One service `a` on PostgreSQL with the given fixture files of ticket 13 under `a/`.
fn site(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "compose.yaml",
        "services:\n  a:\n    build: ./a\n    environment:\n      DATABASE_URL: postgres://u:p@db:5432/shop\n  db:\n    image: postgres:16\n",
    );
    for f in files {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/13");
        put(
            dir.path(),
            &format!("a/{f}"),
            &fs::read_to_string(from.join(f)).unwrap(),
        );
    }
    dir
}

#[test]
fn models_table_name_and_table_calls_become_tables_with_their_evidence() {
    let dir = site(&["models.go"]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        tables(&report, SERVICE),
        [
            "audit_log",
            "bases",
            "categories",
            "customers",
            "deleted_users",
            "inner",
            "invoices",
            "order_items",
            "orders",
            "reports",
            "repos"
        ]
    );
    let schema = |name: &str| {
        let t = report
            .datastores
            .tables
            .iter()
            .find(|t| t.name == name)
            .unwrap();
        (t.schema.clone(), t.evidence[0].line)
    };
    assert_eq!(schema("invoices"), (Some("billing".into()), Some(50)));
    assert_eq!(schema("reports"), (Some("sales".into()), Some(69)));
    assert_eq!(schema("orders"), (None, Some(10)));
    assert_eq!(schema("deleted_users"), (None, Some(67)));
    assert_eq!(schema("audit_log"), (None, Some(42)));
    assert_eq!(count_diagnostics(&report, "GORM"), 0);
}

#[test]
fn every_form_that_is_not_read_is_a_diagnostic_with_file_and_line() {
    for (file, text) in [
        ("tablename_expr.go", "Table name is not a literal"),
        ("tablename_branches.go", "Table name is not a literal"),
        ("other_signature.go", "`Shipment` (line 8)"),
        ("naming_strategy.go", "`Parcel` (line 8)"),
        ("acronym.go", "`HTTPRequest` (line 5)"),
        ("irregular.go", "`Person` (line 5)"),
    ] {
        let dir = site(&[&format!("unread/{file}")]);
        let report = analyze_services(dir.path()).unwrap();
        let got: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.file == format!("a/unread/{file}") && d.message.contains(text))
            .collect();
        assert!(!got.is_empty(), "{file}: {:?}", report.diagnostics);
        assert!(tables(&report, SERVICE).is_empty(), "{file}");
    }
    let dir = site(&["unread/acronym.go"]);
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(count_diagnostics(&report, "GORM model"), 3);
    let dir = site(&["unread/irregular.go"]);
    assert_eq!(
        count_diagnostics(&analyze_services(dir.path()).unwrap(), "GORM model"),
        4
    );
}

#[test]
fn lookalikes_give_no_table_and_no_diagnostic() {
    let dir = site(&[
        "lookalike/dto.go",
        "lookalike/no_import.go",
        "lookalike/no_import_test.go",
    ]);
    let report = analyze_services(dir.path()).unwrap();
    assert!(
        tables(&report, SERVICE).is_empty(),
        "{:?}",
        tables(&report, SERVICE)
    );
    assert_eq!(
        count_diagnostics(&report, ""),
        0,
        "{:?}",
        report.diagnostics
    );
}
