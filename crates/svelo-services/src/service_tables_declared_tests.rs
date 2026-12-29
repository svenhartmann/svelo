// Unit tests of the declared reader (ticket 11).
use super::declared::read;
use super::sql_ddl::{Mention, Note};

fn fixture(name: &str) -> String {
    let p = format!(
        "{}/../../fixtures/sql-datastores/11/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(p).unwrap()
}

fn run(file: &str, text: &str) -> (Vec<Mention>, Vec<(String, Note)>) {
    let (mut found, mut notes) = (Vec::new(), Vec::new());
    read(file, text, &mut found, &mut notes);
    (found, notes)
}

/// `name@line` or `schema.name@line`, `?` for an unknown name.
fn shown(found: &[Mention]) -> Vec<String> {
    found
        .iter()
        .map(|m| {
            let schema = m
                .schema
                .as_deref()
                .map_or(String::new(), |s| format!("{s}."));
            format!("{schema}{}@{}", m.name.as_deref().unwrap_or("?"), m.line)
        })
        .collect()
}

fn of(name: &str) -> Vec<String> {
    shown(&run(name, &fixture(name)).0)
}

#[test]
fn prisma_models_with_map_schema_and_formatter_form() {
    // Order: @@map on line 30 (named argument); Profile: @@map line 39, schema "sales".
    assert_eq!(
        of("schema.prisma"),
        ["user@17", "shop_orders@30", "sales.profiles@39"]
    );
}

#[test]
fn prisma_model_line_when_no_map_and_map_line_when_wrapped() {
    let text = "model\n  Account\n{\n  id Int @id\n}\nmodel Item {\n  id Int\n  @@map(\n    \"things\"\n  )\n}\n";
    assert_eq!(shown(&run("a.prisma", text).0), ["account@2", "things@8"]);
}

#[test]
fn prisma_mongodb_collections_are_no_tables() {
    assert!(of("mongo.prisma").is_empty());
    assert_eq!(of("part.prisma"), ["comment@1"]); // datasource in another file: not known
}

#[test]
fn prisma_lookalikes_give_nothing() {
    for f in ["lookalikes.prisma", "empty.prisma"] {
        let (found, notes) = run(f, &fixture(f));
        assert!(found.is_empty() && notes.is_empty(), "{f}");
    }
    let text = "model Real {\n}\n// model Ghost {\n}\ntype X { a String }\n";
    assert_eq!(shown(&run("a.prisma", text).0), ["real@1"]);
}

#[test]
fn prisma_unread_forms_give_diagnostics() {
    let (found, notes) = run("a.prisma", &fixture("unread/prisma_unclosed.prisma"));
    assert_eq!(shown(&found), ["good@1"]);
    assert!(
        notes[0].1.gap && notes[0].1.message.starts_with("line 5:"),
        "{}",
        notes[0].1.message
    );
    for f in [
        "unread/prisma_map_nonliteral.prisma",
        "unread/prisma_map_escape.prisma",
    ] {
        assert_eq!(shown(&run(f, &fixture(f)).0), ["?@4"], "{f}");
    }
}

#[test]
fn diesel_tables_with_schema_sql_name_and_rustfmt_form() {
    // `#[sql_name]` wins over `users`; the name line is the line of the identifier.
    assert_eq!(
        of("schema.rs"),
        ["posts@4", "user_accounts@14", "sales.invoices@21"]
    );
    assert_eq!(of("legacy.rs"), ["items@6", "sales.lines@12"]);
}

#[test]
fn diesel_lookalikes_give_nothing() {
    for f in ["lookalike_foreign.rs", "lookalike_diesel.rs"] {
        let (found, notes) = run(f, &fixture(f));
        assert!(
            found.is_empty() && notes.is_empty(),
            "{f}: {:?}",
            shown(&found)
        );
    }
    // `table!` without any Diesel word.
    assert!(
        run("a.rs", "table! { users (id) { id -> Int4, } }")
            .0
            .is_empty()
    );
    // The header alone is evidence.
    let text = "// @generated automatically by Diesel CLI.\ntable! { users (id) { id -> Int4, } }";
    assert_eq!(shown(&run("a.rs", text).0), ["users@2"]);
}

#[test]
fn diesel_unread_forms_give_diagnostics() {
    let (found, notes) = run("a.rs", &fixture("unread/diesel_unclosed.rs"));
    assert_eq!(shown(&found), ["posts@2"]);
    assert!(notes[0].1.gap && notes[0].1.message.starts_with("line 7:"));
    let (found, notes) = run("a.rs", &fixture("unread/diesel_noname.rs"));
    assert!(found.is_empty() && notes[0].1.message.starts_with("line 3:"));
    let (found, _) = run("a.rs", &fixture("unread/diesel_sqlname_nonliteral.rs"));
    assert_eq!(shown(&found), ["?@3"]);
}

#[test]
fn hostile_input_does_not_panic() {
    let deep = format!("diesel::table! {{ {} }}", "{".repeat(100_000));
    assert!(!run("a.rs", &deep).1.is_empty());
    let deep = format!("model A {{ {} ", "{".repeat(100_000));
    assert!(!run("a.prisma", &deep).1.is_empty());
    run("a.rs", "diesel::table! { users (id) { id -> \"unterminated");
    run("a.prisma", "model A { @@map(\"x");
}

#[test]
fn growth_is_linear() {
    let prisma = |n: usize| {
        (0..n)
            .map(|i| format!("model M{i} {{\n  id Int @id\n  @@map(\"t{i}\")\n}}\n"))
            .collect::<String>()
    };
    let diesel = |n: usize| {
        let head = "use diesel::prelude::*;\n";
        let body = (0..n)
            .map(|i| format!("table! {{\n    t{i} (id) {{\n        id -> Int4,\n    }}\n}}\n"))
            .collect::<String>();
        format!("{head}{body}")
    };
    for (file, make) in [
        ("a.prisma", &prisma as &dyn Fn(usize) -> String),
        ("a.rs", &diesel),
    ] {
        let (small, large) = (make(50_000), make(200_000));
        assert_eq!(run(file, &small).0.len(), 50_000);
        let (t_small, t_large) = svelo_test_support::test_clock::fastest_pair(
            3,
            || drop(run(file, &small)),
            || drop(run(file, &large)),
        );
        let ratio = t_large / t_small;
        assert!(ratio < 8.0, "{file}: {ratio}");
    }
}
