//! C# string forms as SQL literals (ticket 18): regular, verbatim, raw, interpolated,
//! concatenated; comments and char literals; evidence lines; the files of `unread/`.
use super::service_table_access_tests::run;
use super::sql_ddl::Dialect;
use std::{fs, path::Path};

fn one(file: &str) -> (Vec<String>, Vec<String>) {
    run(file, Dialect::Generic)
}

#[test]
fn regular_verbatim_and_raw_literals_are_read() {
    let src = "class R {\n    var a = conn.Query(\"SELECT * FROM a WHERE x = \\\"1\\\"\");\n    var b = conn.Query(@\"SELECT *\n        FROM dbo.b WHERE n = \"\"x\"\"\");\n    var c = conn.Query(\"\"\"\n        SELECT * FROM c WHERE n = \"x\"\n        \"\"\");\n}\n";
    let (got, notes) = one(src);
    assert_eq!(got, ["a read @2", "c read @5", "dbo.b read @3"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn raw_literals_with_more_quotes_and_without_holes_are_read() {
    let src = "class R {\n    var a = conn.Query($\"SELECT * FROM a WHERE x = 1\");\n    var b = conn.Query($@\"SELECT * FROM b WHERE y = 1\");\n    var c = conn.Query(\"\"\"\"\n        SELECT * FROM c WHERE n = '\"\"\"'\n        \"\"\"\");\n}\n";
    let (got, notes) = one(src);
    assert_eq!(got, ["a read @2", "b read @3", "c read @4"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn escaped_braces_are_no_hole() {
    let (got, notes) =
        one("class R { var a = conn.Query($\"SELECT * FROM a WHERE j = '{{}}'\"); }\n");
    assert_eq!(got, ["a read @1"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn run_time_built_strings_in_a_call_are_diagnosed_and_name_no_table() {
    let src = "class R {\n    var a = conn.Query($\"SELECT * FROM {t} WHERE x = 1\");\n    var b = conn.Query($$\"\"\"SELECT * FROM {{t}} WHERE x = 1\"\"\");\n    var c = conn.Query(\"SELECT * FROM \" + t);\n    var d = conn.Execute(\"UPDATE t SET a = 1 WHERE \" +\n        cond);\n}\n";
    let (got, notes) = one(src);
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(
        notes
            .iter()
            .all(|n| n.contains("SQL string is built at run time")),
        "{notes:?}"
    );
    assert!(notes[2].starts_with("line 4:"), "{notes:?}");
}

#[test]
fn comments_and_char_literals_hide_and_keep_nothing() {
    let src = "class R {\n    // var a = conn.Query(\"SELECT * FROM a WHERE x = 1\");\n    /* var b = conn.Query(\"SELECT * FROM b WHERE x = 1\"); */\n    char q = '\"'; var c = conn.Query(\"SELECT * FROM c WHERE x = 1\"); // conn.Query(\"SELECT * FROM d WHERE x = 1\")\n    char p = '(';\n}\n";
    let (got, notes) = one(src);
    assert_eq!(got, ["c read @4"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn every_unread_fixture_is_a_diagnostic_and_no_access() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/18/unread");
    let mut seen = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        let text = fs::read_to_string(&p).unwrap();
        let (got, notes) = one(&text);
        assert!(got.is_empty(), "{p:?}: {got:?}");
        assert_eq!(notes.len(), 1, "{p:?}: {notes:?}");
        seen += 1;
    }
    assert_eq!(seen, 4);
}

#[test]
fn unparsable_statement_text_in_a_call_says_not_read() {
    let (_, notes) = one("class R { var q = conn.Query(\"SELECT id, FROM WHERE (\"); }\n");
    assert!(notes[0].contains("SQL string not read"), "{notes:?}");
}

fn followup(path: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sql-followups/13")
        .join(path)
}

#[test]
fn a_hole_in_table_position_is_a_diagnostic_and_no_access() {
    let (got, notes) = one(&fs::read_to_string(followup("unread/table_hole.cs")).unwrap());
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with("line 2:"), "{notes:?}");
    assert!(notes[0].contains("table name is interpolated"), "{notes:?}");
}

#[test]
fn holes_in_values_columns_and_order_by_name_no_table_and_stay_silent() {
    let (got, notes) = one(&fs::read_to_string(followup("lookalike/holes.cs")).unwrap());
    assert_eq!(got, ["orders read @2,3,4", "orders write @5"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn the_cap_line_names_how_many_diagnostics_were_left_out() {
    let (_, notes) = one(&fs::read_to_string(followup("unread/cap.cs")).unwrap());
    assert_eq!(notes.len(), 20, "{notes:?}");
    assert!(
        notes[19].contains("6 diagnostics are not listed"),
        "{notes:?}"
    );
}

#[test]
fn named_literals_over_the_limit_are_one_diagnostic_with_their_count() {
    let (_, notes) = one(&fs::read_to_string(followup("unread/over_200.cs")).unwrap());
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("limit of 200"), "{notes:?}");
    assert!(notes[0].contains("the 50 later ones"), "{notes:?}");
}

#[test]
fn a_hole_in_a_part_of_the_table_name_is_a_diagnostic_and_no_access() {
    let src = fs::read_to_string(followup("unread/table_part_hole.cs")).unwrap();
    for (i, dialect) in [Dialect::Generic, Dialect::MsSql, Dialect::MySql]
        .into_iter()
        .enumerate()
    {
        let (got, notes) = run(&src, dialect);
        assert!(got.is_empty(), "dialect #{i}: {got:?}");
        assert_eq!(notes.len(), 2, "dialect #{i}: {notes:?}");
        assert!(notes[0].starts_with("line 2:"), "{notes:?}");
        assert!(notes[1].starts_with("line 3:"), "{notes:?}");
        assert!(
            notes
                .iter()
                .all(|n| n.contains("table name is interpolated")),
            "{notes:?}"
        );
    }
}

#[test]
fn value_and_column_holes_keep_their_accesses_in_every_dialect() {
    let src = fs::read_to_string(followup("lookalike/holes_dialects.cs")).unwrap();
    for (i, dialect) in [
        Dialect::Generic,
        Dialect::MsSql,
        Dialect::MySql,
        Dialect::Oracle,
        Dialect::Postgres,
        Dialect::Sqlite,
    ]
    .into_iter()
    .enumerate()
    {
        let (got, notes) = run(&src, dialect);
        assert_eq!(
            got,
            [
                "carts read @4",
                "items read @2",
                "lines read @3",
                "payments write @5"
            ],
            "dialect #{i}"
        );
        assert!(notes.is_empty(), "dialect #{i}: {notes:?}");
    }
}
