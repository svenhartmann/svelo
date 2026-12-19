// Tests of the declared reader (ticket 11).
use super::support::*;
use std::fs;
use svelo_engine::analyze_services;

fn fx(name: &str) -> String {
    let p = format!(
        "{}/../../fixtures/sql-datastores/11/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    fs::read_to_string(p).unwrap()
}

#[test]
fn prisma_and_diesel_declare_tables_with_schema_and_evidence() {
    let dir = pg_site(&[]);
    for (to, from) in [
        ("prisma/schema.prisma", "schema.prisma"),
        ("src/schema.rs", "schema.rs"),
        ("src/lookalike_foreign.rs", "lookalike_foreign.rs"),
        ("src/lookalike_diesel.rs", "lookalike_diesel.rs"),
        ("prisma/lookalikes.prisma", "lookalikes.prisma"),
    ] {
        put(dir.path(), &format!("a/{to}"), &fx(from));
    }
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        tables(&report, "compose.yaml::a"),
        [
            "invoices",
            "posts",
            "profiles",
            "shop_orders",
            "user",
            "user_accounts"
        ]
    );
    let schema_of = |name: &str| {
        let t = report.datastores.tables.iter().find(|t| t.name == name);
        t.unwrap().schema.clone()
    };
    assert_eq!(schema_of("profiles").as_deref(), Some("sales"));
    assert_eq!(schema_of("invoices").as_deref(), Some("sales"));
    assert_eq!(schema_of("posts"), None);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn unread_forms_become_diagnostics_naming_the_file() {
    for (file, text) in [
        ("unread/prisma_unclosed.prisma", "line 5"),
        ("unread/prisma_map_nonliteral.prisma", "not a literal"),
        ("unread/prisma_map_escape.prisma", "not a literal"),
        ("unread/diesel_unclosed.rs", "line 7"),
        ("unread/diesel_noname.rs", "line 3"),
        ("unread/diesel_sqlname_nonliteral.rs", "not a literal"),
    ] {
        let dir = pg_site(&[]);
        let name = file.rsplit('/').next().unwrap();
        put(dir.path(), &format!("a/{name}"), &fx(file));
        let report = analyze_services(dir.path()).unwrap();
        assert_eq!(count_diagnostics(&report, text), 1, "{file}");
        assert!(report.diagnostics.iter().any(|d| d.file.ends_with(name)));
    }
}

#[test]
fn mongodb_prisma_models_are_no_tables() {
    let dir = pg_site(&[]);
    put(dir.path(), "a/prisma/schema.prisma", &fx("mongo.prisma"));
    let report = analyze_services(dir.path()).unwrap();
    assert!(tables(&report, "compose.yaml::a").is_empty());
    assert!(report.diagnostics.is_empty());
}
