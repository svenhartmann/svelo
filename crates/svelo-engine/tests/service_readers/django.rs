// Tests of the django reader (ticket 12).
use super::support::*;
use std::fs;
use svelo_engine::{analyze_services, core::ServiceTopology};

fn read_fixture(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sql-datastores/12")
        .join(name);
    fs::read_to_string(p).unwrap()
}

/// One service `a` on Postgres with the given fixtures at the given paths below `a/`.
fn site(files: &[(&str, &str)]) -> ServiceTopology {
    let dir = sql_site("postgres://u:p@db:5432/shop", "postgres:16", &[]);
    for (to, from) in files {
        put(dir.path(), &format!("a/{to}"), &read_fixture(from));
    }
    analyze_services(dir.path()).unwrap()
}

fn line_of(fixture: &str, needle: &str) -> u64 {
    let text = read_fixture(fixture);
    text.lines().position(|l| l.contains(needle)).unwrap() as u64 + 1
}

fn evidence(report: &ServiceTopology, name: &str) -> u64 {
    let t = report
        .datastores
        .tables
        .iter()
        .find(|t| t.service == "compose.yaml::a" && t.name == name)
        .unwrap_or_else(|| panic!("no table {name}"));
    serde_json::to_value(t).unwrap()["evidence"][0]["line"]
        .as_u64()
        .unwrap()
}

#[test]
fn models_in_black_form_give_their_tables() {
    let report = site(&[("shop/models.py", "shop/models.py")]);
    assert_eq!(
        tables(&report, "compose.yaml::a"),
        [
            "legacy_view",
            "order_tag_links",
            "sales_orders",
            "shop_customer",
            "shop_invoice"
        ]
    );
    assert_eq!(
        evidence(&report, "sales_orders"),
        line_of("shop/models.py", "db_table = (")
    );
    assert_eq!(
        evidence(&report, "shop_invoice"),
        line_of("shop/models.py", "class Invoice")
    );
    assert_eq!(
        evidence(&report, "order_tag_links"),
        line_of("shop/models.py", "db_table=\"order_tag_links\"")
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn models_package_and_literal_db_table_outside_it() {
    let report = site(&[
        ("shop/models/order.py", "shop/package_model.py"),
        ("shop/domain.py", "shop/literal_outside.py"),
    ]);
    assert_eq!(
        tables(&report, "compose.yaml::a"),
        ["out_of_tree", "shop_order"]
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn lookalikes_and_migrations_give_no_table_and_no_diagnostic() {
    let report = site(&[
        ("shop/forms.py", "lookalikes.py"),
        ("shop/migrations/0001_initial.py", "migration.py"),
    ]);
    assert_eq!(tables(&report, "compose.yaml::a"), ["sa"]);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn unread_forms_each_yield_a_diagnostic() {
    for (to, from, text) in [
        ("shop/models.py", "unread/external_base.py", "another file"),
        ("shop/domain.py", "unread/no_app.py", "not derivable"),
        ("shop/models.py", "unread/non_literal.py", "not a literal"),
        (
            "shop/models.py",
            "unread/not_plain.py",
            "not a plain table name",
        ),
    ] {
        let report = site(&[(to, from)]);
        assert!(tables(&report, "compose.yaml::a").is_empty(), "{from}");
        assert_eq!(
            count_diagnostics(&report, text),
            1,
            "{from}: {:?}",
            report.diagnostics
        );
    }
}
