// Tests of the php reader (ticket 14): Doctrine, Eloquent, Laravel migrations.
use super::support::{count_diagnostics, put, sql_site, tables};
use std::{fs, path::Path};
use svelo_engine::{analyze_services, core::ServiceTopology};

const SERVICE: &str = "compose.yaml::a";

/// One service `a` holding the given fixtures of ticket 14: (path below `a/`, fixture path).
fn site(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = sql_site("postgres://u:p@db:5432/shop", "postgres:16", &[]);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/14");
    for (to, from) in files {
        let text = fs::read_to_string(root.join(from)).unwrap();
        put(dir.path(), &format!("a/{to}"), &text);
    }
    dir
}

fn analyze(files: &[(&str, &str)]) -> ServiceTopology {
    analyze_services(site(files).path()).unwrap()
}

/// (name, schema, first evidence line) of the tables of the service.
fn rows(report: &ServiceTopology) -> Vec<(String, Option<String>, u32)> {
    let mut out: Vec<_> = (report.datastores.tables.iter())
        .filter(|t| t.service == SERVICE)
        .map(|t| {
            (
                t.name.clone(),
                t.schema.clone(),
                t.evidence[0].line.unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

fn row(name: &str, schema: Option<&str>, line: u32) -> (String, Option<String>, u32) {
    (name.into(), schema.map(Into::into), line)
}

fn diagnostics(report: &ServiceTopology) -> Vec<String> {
    (report.diagnostics.iter())
        .filter(|d| d.service.as_deref() == Some("a"))
        .map(|d| format!("{}: {}", d.file, d.message))
        .collect()
}

#[test]
fn doctrine_attributes_name_the_table_at_the_name_argument() {
    let report = analyze(&[("src/Attributes.php", "doctrine/Attributes.php")]);
    assert_eq!(
        rows(&report),
        [
            row("invoices", Some("billing"), 19),
            row("orders", Some("shop"), 10),
            row("right_attr", None, 52),
            row("user", None, 26),
        ]
    );
    // The mapped superclass, the embeddable and the DTO name no table and are not reported.
    assert_eq!(diagnostics(&report), Vec::<String>::new());
}

#[test]
fn doctrine_annotations_name_the_table_inside_the_docblock() {
    let report = analyze(&[("src/Annotations.php", "doctrine/Annotations.php")]);
    assert_eq!(
        rows(&report),
        [
            row("customers", Some("crm"), 12),
            row("right_doc", None, 28),
            row("tags", None, 21)
        ]
    );
    assert_eq!(diagnostics(&report), Vec::<String>::new());
}

#[test]
fn doctrine_direct_imports_and_single_table_children() {
    let report = analyze(&[
        ("src/Direct.php", "doctrine/Direct.php"),
        ("src/Inheritance.php", "doctrine/Inheritance.php"),
    ]);
    assert_eq!(tables(&report, SERVICE), ["payments", "person"]);
    assert_eq!(diagnostics(&report), Vec::<String>::new());
}

#[test]
fn joined_children_are_read_or_reported_never_silent() {
    let report = analyze(&[("src/Joined.php", "doctrine/Joined.php")]);
    assert_eq!(tables(&report, SERVICE), ["car", "vehicle"]);
    assert_eq!(
        count_diagnostics(&report, "Truck"),
        1,
        "{:?}",
        diagnostics(&report)
    );
}

#[test]
fn eloquent_models_name_the_table_through_dollar_table() {
    let report = analyze(&[("app/Models/Models.php", "eloquent/Models.php")]);
    assert_eq!(
        tables(&report, SERVICE),
        ["airlines", "members", "my_flights", "parts"]
    );
    let members = rows(&report)
        .into_iter()
        .find(|r| r.0 == "members")
        .unwrap();
    assert_eq!(
        members.2, 28,
        "the line of $table, not of its wrapped value"
    );
    assert_eq!(diagnostics(&report), Vec::<String>::new());
}

#[test]
fn laravel_migrations_name_every_table_they_touch() {
    let report = analyze(&[
        (
            "database/migrations/CreateFlights.php",
            "migrations/CreateFlights.php",
        ),
        ("database/migrations/Aliased.php", "migrations/Aliased.php"),
        (
            "database/migrations/GlobalAlias.php",
            "migrations/GlobalAlias.php",
        ),
    ]);
    let flights: Vec<_> = rows(&report)
        .into_iter()
        .filter(|r| r.0 == "flights")
        .collect();
    assert_eq!(flights.len(), 1);
    assert_eq!(
        flights[0].2, 11,
        "create comes before drop: the first evidence"
    );
    assert_eq!(
        tables(&report, SERVICE),
        [
            "aliased",
            "conn_table",
            "flights",
            "fq_facade",
            "global_alias",
            "legacy",
            "new_name",
            "old_name",
            "users"
        ]
    );
    let users = rows(&report).into_iter().find(|r| r.0 == "users").unwrap();
    assert_eq!(
        users.2, 16,
        "the line of the name literal in the wrapped call"
    );
    assert_eq!(diagnostics(&report), Vec::<String>::new());
}

#[test]
fn lookalikes_name_nothing_and_say_nothing() {
    let report = analyze(&[
        ("app/Livewire/Component.php", "lookalike/Component.php"),
        ("src/NoImport.php", "lookalike/NoImport.php"),
        ("src/OtherSchema.php", "lookalike/OtherSchema.php"),
        ("resources/page.php", "lookalike/page.php"),
    ]);
    assert_eq!(tables(&report, SERVICE), Vec::<String>::new());
    assert_eq!(diagnostics(&report), Vec::<String>::new());
}

#[test]
fn every_unread_form_yields_one_diagnostic() {
    let cases = [
        (
            "src",
            "doctrine_no_table.php",
            "no table name in its mapping",
        ),
        (
            "src",
            "doctrine_table_without_name.php",
            "no table name in its mapping",
        ),
        ("src", "doctrine_unclosed_class.php", "is not closed"),
        (
            "src",
            "doctrine_unclosed_attribute.php",
            "Attribute is not closed",
        ),
        (
            "src",
            "doctrine_unclosed_docblock.php",
            "Docblock is not closed",
        ),
        ("app/Models", "eloquent_no_table.php", "has no $table"),
        (
            "app/Models",
            "eloquent_unknown_base.php",
            "from another file",
        ),
        ("app/Models", "eloquent_unclosed.php", "is not closed"),
        ("src", "migration_unclosed.php", "Schema call is not closed"),
    ];
    for (dir, file, text) in cases {
        let report = analyze(&[(&format!("{dir}/{file}"), &format!("unread/{file}"))]);
        assert_eq!(
            count_diagnostics(&report, text),
            1,
            "{file}: {:?}",
            diagnostics(&report)
        );
        assert_eq!(tables(&report, SERVICE), Vec::<String>::new(), "{file}");
    }
    // Names that are not literals use the existing "not a literal" diagnostic.
    for (dir, file) in [
        ("src", "doctrine_constant.php"),
        ("app/Models", "eloquent_constant.php"),
        ("src", "migration_constant.php"),
    ] {
        let report = analyze(&[(&format!("{dir}/{file}"), &format!("unread/{file}"))]);
        assert_eq!(count_diagnostics(&report, "not a literal"), 1, "{file}");
    }
}
