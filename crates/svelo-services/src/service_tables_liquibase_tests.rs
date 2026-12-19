// Unit tests of the liquibase reader (ticket 10): hostile input and growth.
use super::liquibase::read;
use super::sql_ddl::{Mention, Note};

fn run(file: &str, text: &str) -> (Vec<Mention>, Vec<(String, Note)>) {
    let (mut found, mut notes) = (Vec::new(), Vec::new());
    read(file, text, &mut found, &mut notes);
    (found, notes)
}

fn yaml_entries(n: usize) -> String {
    let mut text = String::from("databaseChangeLog:\n");
    for i in 0..n {
        text.push_str(&format!("- createTable:\n    tableName: t{i}\n"));
    }
    text
}

/// CPU microseconds of the fastest of three runs.
fn best_of_three(file: &str, text: &str) -> u128 {
    let seconds = svelo_test_support::test_clock::fastest(3, || {
        run(file, text);
    });
    (seconds * 1e6) as u128
}

#[test]
fn a_full_megabyte_of_createtable_entries_reads_linearly() {
    let (small, large) = (yaml_entries(5_000), yaml_entries(20_000));
    assert_eq!(run("a.yaml", &large).0.len(), 20_000);
    let ratio =
        best_of_three("a.yaml", &large) as f64 / best_of_three("a.yaml", &small).max(1) as f64;
    eprintln!("RATIO yaml-1MiB {ratio:.2}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

fn alias_bomb(depth: usize) -> String {
    let mut text = String::from("databaseChangeLog:\n  - &a0 [x, x, x, x, x, x, x, x, x]\n");
    for i in 1..depth {
        let refs = vec![format!("*a{}", i - 1); 9].join(", ");
        text.push_str(&format!("  - &a{i} [{refs}]\n"));
    }
    text
}

#[test]
fn an_alias_bomb_neither_stalls_nor_blows_up() {
    // One more level multiplies the expansion by 9; refused early, it costs about the same.
    let text = alias_bomb(10);
    let ratio = best_of_three("bomb.yaml", &alias_bomb(10)).max(1_000) as f64
        / best_of_three("bomb.yaml", &alias_bomb(9)).max(1_000) as f64;
    assert!(ratio < 3.0, "ratio {ratio:.2}");
    let (found, notes) = run("bomb.yaml", &text);
    assert!(found.is_empty());
    assert_eq!(
        notes.len(),
        1,
        "alias expansion is refused by serde_yaml_ng: repetition limit"
    );
}

#[test]
fn deeply_nested_json_and_yaml_are_one_diagnostic() {
    let json = format!(
        "{{\"databaseChangeLog\": {}{}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let (found, notes) = run("deep.json", &json);
    assert!(found.is_empty());
    assert_eq!(notes.len(), 1, "{}", notes.len());
    let yaml = format!(
        "databaseChangeLog: {}{}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    assert_eq!(run("deep.yaml", &yaml).1.len(), 1);
}

#[test]
fn a_one_megabyte_single_line_and_non_changelogs_do_not_panic() {
    let line = format!("{{\"databaseChangeLog\": [\"{}\"]}}", "x".repeat(1 << 20));
    assert!(run("a.json", &line).1.is_empty());
    for (file, text) in [
        ("a.yaml", ""),
        ("a.json", "{"),
        ("a.xml", "<"),
        ("a.xml", "<?xml"),
    ] {
        assert!(run(file, text).1.is_empty(), "{file}");
    }
}

#[test]
fn a_tables_name_in_a_string_or_comment_does_not_shift_the_lines() {
    let text = "databaseChangeLog:\n  - changeSet:\n      changes:\n        # tableName: nope\n        - createTable:\n            tableName: a\n";
    let (found, _) = run("a.yaml", text);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].line, 6);
}

/// Name, text of N repetitions, N.
type Shape = (&'static str, fn(usize) -> String, usize);

const HEADER: &str = "databaseChangeLog: ";

/// Best of three of the 4N run over the best of three of the N run (the small one at least 1 ms).
fn growth(make: impl Fn(usize) -> String, n: usize) -> f64 {
    let (small, large) = (make(n), make(4 * n));
    best_of_three("g.yaml", &large) as f64 / best_of_three("g.yaml", &small).max(1_000) as f64
}

/// Brackets in quoted scalars and comments must neither raise nor lower the nesting count:
/// each of these is real flow nesting that libyaml parses in quadratic time.
#[test]
fn flow_nesting_hidden_behind_quoted_brackets_and_comments_is_refused_in_linear_time() {
    let shapes: [Shape; 3] = [
        (
            "quoted ] and comma",
            |n| format!("{HEADER}{}", "[\"]\",".repeat(n)),
            3000,
        ),
        (
            "quoted ] and space",
            |n| format!("{HEADER}{}", "[\"]\", ".repeat(n)),
            3000,
        ),
        (
            "comment ]",
            |n| format!("{HEADER}{}", "[ # ]\n".repeat(n)),
            6000,
        ),
    ];
    let mut bad = Vec::new();
    for (name, make, n) in shapes {
        let ratio = growth(make, n);
        eprintln!("RATIO {name} {ratio:.2}");
        let notes = run("g.yaml", &make(4 * n)).1;
        bad.extend((ratio >= 8.0 || notes.len() != 1).then(|| format!("{name}: ratio {ratio}")));
    }
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn other_deep_flow_shapes_are_refused_quickly() {
    let shapes: [Shape; 3] = [
        ("{a: ", |n| format!("{HEADER}{}", "{a: ".repeat(n)), 600_000),
        ("[{", |n| format!("{HEADER}{}", "[{".repeat(n)), 1_600_000),
        (
            "[&a ']',",
            |n| format!("{HEADER}{}", "[&a ']',".repeat(n)),
            300_000,
        ),
    ];
    for (name, make, n) in shapes {
        let ratio = growth(make, n);
        eprintln!("RATIO {name} {ratio:.2}");
        assert!(ratio < 8.0, "{name}: ratio {ratio}");
        assert_eq!(run("g.yaml", &make(100_000)).1.len(), 1, "{name}");
    }
}

#[test]
fn brackets_in_quotes_and_comments_and_moderate_nesting_are_read_normally() {
    let text = "databaseChangeLog:\n  - changeSet:\n      id: 1\n      author: 'it''s [a]'\n      comment: \"see [docs] and ]]\" # TODO ] }\n      changes:\n        - createTable: {tableName: a, remarks: \"x [y\", columns: [{column: {name: id, constraints: [{nullable: false}]}}]}\n        # TODO ] ]\n        - createTable:\n            tableName: b # [\n";
    let (found, notes) = run("g.yaml", text);
    let names: Vec<_> = found.iter().filter_map(|m| m.name.clone()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(
        notes.is_empty(),
        "{:?}",
        notes.iter().map(|n| &n.1.message).collect::<Vec<_>>()
    );
}

fn names(file: &str, text: &str) -> (Vec<String>, usize) {
    let (found, notes) = run(file, text);
    (
        found.into_iter().filter_map(|m| m.name).collect(),
        notes.len(),
    )
}

#[test]
fn nothing_inside_a_rollback_is_read() {
    let yaml = "databaseChangeLog:\n  - changeSet:\n      changes:\n        - createTable:\n            tableName: a\n      rollback:\n        - dropTable:\n            tableName: a\n        - createTable:\n            tableName: b\n";
    assert_eq!(names("a.yaml", yaml), (vec!["a".to_owned()], 0));
    let only = "databaseChangeLog:\n  - changeSet:\n      changes:\n        - sql: x\n      rollback:\n        - createTable:\n            tableName: b\n";
    assert_eq!(names("a.yaml", only), (vec![], 0));
    let text = "databaseChangeLog:\n  - changeSet:\n      changes:\n        - createTable:\n            tableName: a\n      rollback: drop table a\n  - changeSet:\n      changes:\n        - createTable:\n            tableName: c\n";
    assert_eq!(
        names("a.yaml", text),
        (vec!["a".to_owned(), "c".to_owned()], 0)
    );
    let json = r#"{"databaseChangeLog": [{"changeSet": {"changes": [{"createTable": {"tableName": "a"}}], "rollback": [{"dropTable": {"tableName": "a"}}, {"createTable": {"tableName": "b"}}]}}]}"#;
    assert_eq!(names("a.json", json), (vec!["a".to_owned()], 0));
}

#[test]
fn nothing_inside_an_xml_rollback_is_read_whatever_its_prefix() {
    let xml = r#"<databaseChangeLog><changeSet id="1"><createTable tableName="a"/><rollback><dropTable tableName="a"/><createTable tableName="b"/></rollback></changeSet></databaseChangeLog>"#;
    assert_eq!(names("a.xml", xml), (vec!["a".to_owned()], 0));
    let prefixed = r#"<l:databaseChangeLog xmlns:l="x"><l:changeSet id="1"><l:rollback><l:createTable tableName="b"/></l:rollback></l:changeSet></l:databaseChangeLog>"#;
    assert_eq!(names("a.xml", prefixed), (vec![], 0));
    let empty = r#"<databaseChangeLog><changeSet id="1"><createTable tableName="a"/><rollback/></changeSet><changeSet id="2"><createTable tableName="c"/></changeSet></databaseChangeLog>"#;
    assert_eq!(
        names("a.xml", empty),
        (vec!["a".to_owned(), "c".to_owned()], 0)
    );
}

#[test]
fn an_xml_element_with_very_many_attributes_is_refused_in_linear_time() {
    let make = |n: usize| {
        let attrs: String = (0..n).map(|i| format!("a{i:05}=\"1\" ")).collect();
        format!("<databaseChangeLog><x {attrs}/></databaseChangeLog>")
    };
    let ratio = best_of_three("g.xml", &make(60_000)) as f64
        / best_of_three("g.xml", &make(15_000)).max(1_000) as f64;
    eprintln!("RATIO xml-attrs {ratio:.2}");
    assert!(ratio < 8.0, "ratio {ratio}");
    assert_eq!(run("g.xml", &make(60_000)).1.len(), 1);
}

#[test]
fn many_quotes_and_equals_signs_in_text_and_cdata_are_no_attributes() {
    let sql = "x = 'a' ".repeat(5_000);
    let text = format!(
        "<databaseChangeLog><changeSet id=\"1\"><sql><![CDATA[ a<b {sql} ]]></sql><!-- <c {sql} --><createTable tableName=\"t\"/></changeSet></databaseChangeLog>"
    );
    assert_eq!(names("g.xml", &text), (vec!["t".to_owned()], 0));
}

#[test]
fn nesting_that_a_quote_lexer_cannot_see_is_refused_by_the_bracket_count() {
    // Quotes that libyaml does not read as quotes: the brackets after them are real nesting.
    let shapes: [Shape; 2] = [
        (
            "quote in plain",
            |n| format!("{HEADER}{}1{}", "[x 'y, \"']\", ".repeat(n), "]".repeat(n)),
            4000,
        ),
        (
            "quote after plain",
            |n| {
                format!(
                    "databaseChangeLog: [x \"y, {}1{}",
                    "[ \"]] \", ".repeat(n),
                    "]".repeat(n)
                )
            },
            4000,
        ),
    ];
    let mut bad = Vec::new();
    for (name, make, n) in shapes {
        let ratio = growth(make, n);
        eprintln!("RATIO {name} {ratio:.2}");
        bad.extend((ratio >= 8.0).then(|| format!("{name}: ratio {ratio}")));
        assert_eq!(run("g.yaml", &make(4 * n)).1.len(), 1, "{name}");
    }
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn a_yaml_with_10000_brackets_is_read_and_with_10001_is_refused() {
    let base = yaml_entries(1);
    let (found, notes) = run("a.yaml", &format!("{base}# {}\n", "[".repeat(10_000)));
    assert_eq!((found.len(), notes.len()), (1, 0));
    let (found, notes) = run("a.yaml", &format!("{base}# {}\n", "{".repeat(10_001)));
    assert_eq!((found.len(), notes.len()), (0, 1));
}

#[test]
fn brackets_in_plain_text_and_sql_are_read_normally() {
    let sql = "select [a] ".repeat(500);
    let text = format!(
        "databaseChangeLog:\n  - changeSet:\n      comment: it's the [main] table\n      changes:\n        - sql: {sql}\n        - createTable:\n            tableName: a\n"
    );
    assert_eq!(names("a.yaml", &text), (vec!["a".to_owned()], 0));
}

/// `<a>` nested `depth` times around `ops` operations.
fn deep_xml(depth: usize, ops: usize) -> String {
    format!(
        "<databaseChangeLog>{}{}{}</databaseChangeLog>",
        "<a>".repeat(depth),
        "<createTable tableName=\"t\"/>".repeat(ops),
        "</a>".repeat(depth)
    )
}

#[test]
fn operations_below_deep_xml_nesting_are_read_in_linear_time() {
    let (small, large) = (deep_xml(1_000, 2_500), deep_xml(4_000, 10_000));
    assert_eq!(run("g.xml", &large).0.len(), 10_000);
    let ratio =
        best_of_three("g.xml", &large) as f64 / best_of_three("g.xml", &small).max(1_000) as f64;
    eprintln!("RATIO xml-deep {ratio:.2}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

// ---- sql-followups 11: long prolog, later YAML documents, sql/sqlFile ----
use super::liquibase::read_source;

const LONG_YAML: &str = include_str!("../../../fixtures/sql-followups/11/unread/long_prolog.yaml");
const LONG_XML: &str = include_str!("../../../fixtures/sql-followups/11/unread/long_prolog.xml");
const SECOND: &str = include_str!("../../../fixtures/sql-followups/11/unread/second_document.yaml");
const SQL_YAML: &str = include_str!("../../../fixtures/sql-followups/11/unread/sql_change.yaml");
const SQL_XML: &str = include_str!("../../../fixtures/sql-followups/11/unread/sql_change.xml");
const COMMENT_XML: &str =
    include_str!("../../../fixtures/sql-followups/11/lookalike/comment_not_mapper.xml");
const STREAM: &str =
    include_str!("../../../fixtures/sql-followups/11/lookalike/stream_without_changelog.yaml");
const K8S: &str = include_str!("../../../fixtures/sql-followups/11/lookalike/k8s.yaml");
const SQL_NAMES: &str = include_str!("../../../fixtures/sql-followups/11/lookalike/sql_names.yaml");

fn table_names(found: &[Mention]) -> Vec<String> {
    found.iter().filter_map(|m| m.name.clone()).collect()
}

fn messages(notes: &[(String, Note)]) -> Vec<String> {
    notes.iter().map(|(_, n)| n.message.clone()).collect()
}

fn on_disk(rel: &str, text: &str, ext: &str, limit: u64) -> std::io::Result<Vec<u8>> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(rel), text).unwrap();
    read_source(dir.path(), rel, ext, limit)
}

#[test]
fn a_changelog_whose_prolog_exceeds_the_head_is_read_under_the_size_limit() {
    for (file, text, table) in [
        ("a.yaml", LONG_YAML, "prolog_yaml"),
        ("a.xml", LONG_XML, "prolog_xml"),
    ] {
        assert!(text.len() > 9000);
        let (found, notes) = run(file, text);
        assert_eq!(table_names(&found), [table], "{file}");
        assert!(notes.is_empty(), "{:?}", messages(&notes));
        let bytes = on_disk(file, text, &file[2..], 1 << 20).unwrap();
        assert_eq!(
            bytes.len(),
            text.len(),
            "{file}: read_source passes the whole file"
        );
    }
}

#[test]
fn a_file_whose_prolog_does_not_end_in_the_head_is_an_error_over_the_size_limit() {
    for (file, text) in [("a.yaml", LONG_YAML), ("a.xml", LONG_XML)] {
        let bigger = format!("{text}{}", "# padding\n".repeat(2000));
        let limit = text.len() as u64 + 100;
        let got = on_disk(file, &bigger, &file[2..], limit);
        // over the limit only XML is an error (the mapper is the evidence); YAML stays silent
        assert_eq!(got.is_err(), file == "a.xml", "{file}");
    }
}

#[test]
fn lookalikes_with_a_long_comment_or_several_documents_stay_quiet() {
    for (file, text) in [
        ("a.xml", COMMENT_XML),
        ("a.yaml", STREAM),
        ("a.yaml", K8S),
        ("a.yaml", SQL_NAMES),
    ] {
        let (found, notes) = run(file, text);
        assert!(notes.is_empty(), "{file}: {:?}", messages(&notes));
        assert_eq!(table_names(&found).is_empty(), text != SQL_NAMES, "{file}");
    }
    let over = format!("{COMMENT_XML}{}", "<x/>\n".repeat(3000));
    let limit = COMMENT_XML.len() as u64 + 100;
    // the root `project` ends the prolog inside the head only when the comment fits: here it does not
    assert!(on_disk("a.xml", &over, "xml", limit).is_err());
    let short = format!("<project>\n{}</project>\n", "<x/>\n".repeat(3000));
    assert!(on_disk("a.xml", &short, "xml", 1000).unwrap().is_empty());
    let k8s = format!("{K8S}{}", "# padding\n".repeat(3000));
    assert!(on_disk("a.yaml", &k8s, "yaml", 1000).unwrap().is_empty());
}

#[test]
fn a_changelog_in_a_later_yaml_document_is_a_diagnostic_and_not_read() {
    let (found, notes) = run("a.yaml", SECOND);
    assert!(found.is_empty(), "{:?}", table_names(&found));
    let got = messages(&notes);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(
        got[0].starts_with("line 4:") && got[0].contains("later YAML document"),
        "{got:?}"
    );
    assert!(notes[0].1.gap);
    let bytes = on_disk("a.yaml", SECOND, "yaml", 1 << 20).unwrap();
    assert_eq!(bytes.len(), SECOND.len(), "read_source passes the file on");
}

#[test]
fn a_sql_change_with_ddl_is_one_diagnostic_with_its_line_and_sqlfile_is_silent() {
    for (file, text, line) in [("a.yaml", SQL_YAML, 8), ("a.xml", SQL_XML, 5)] {
        let (found, notes) = run(file, text);
        assert_eq!(table_names(&found), ["kept"], "{file}");
        let got = messages(&notes);
        assert_eq!(got.len(), 1, "{file}: {got:?}");
        assert!(
            got[0].starts_with(&format!("line {line}:")) && got[0].contains("`sql`"),
            "{got:?}"
        );
        assert!(notes[0].1.gap);
    }
}

fn sql_notes(file: &str, change: &str) -> usize {
    let text = if file == "a.xml" {
        format!("<databaseChangeLog><changeSet id=\"1\">{change}</changeSet></databaseChangeLog>")
    } else {
        format!("databaseChangeLog:\n  - changeSet:\n      changes:\n{change}")
    };
    run(file, &text).1.len()
}

#[test]
fn only_ddl_words_make_a_sql_change_a_diagnostic() {
    let yaml = |s: &str| format!("        - sql:\n            sql: {s}\n");
    for ddl in [
        "CREATE TABLE a (id int)",
        "create or replace view v as select 1",
        "Drop Index if exists i",
        "ALTER  TABLE a ADD c int",
        "rename table a to b",
        "CREATE UNIQUE INDEX i ON a (c)",
    ] {
        assert_eq!(
            sql_notes("a.yaml", &yaml(&format!("\"{ddl}\""))),
            1,
            "{ddl}"
        );
        assert_eq!(sql_notes("a.xml", &format!("<sql>{ddl}</sql>")), 1, "{ddl}");
    }
    for dml in [
        "INSERT INTO a VALUES (1)",
        "UPDATE a SET b = 1",
        "DELETE FROM a",
        "MERGE INTO a USING b ON 1=1",
        "CALL p()",
        "SET x = 1",
        "GRANT SELECT ON a TO u",
        "COMMENT ON TABLE a IS 'x'",
        "create",
    ] {
        assert_eq!(
            sql_notes("a.yaml", &yaml(&format!("\"{dml}\""))),
            0,
            "{dml}"
        );
        assert_eq!(sql_notes("a.xml", &format!("<sql>{dml}</sql>")), 0, "{dml}");
    }
    // the statement must begin with the verb: words inside a string literal are silent,
    // unless a `;` in the literal starts a "statement" (accepted false positive)
    assert_eq!(
        sql_notes(
            "a.xml",
            "<sql>INSERT INTO log VALUES ('create table x')</sql>"
        ),
        0
    );
    assert_eq!(
        sql_notes(
            "a.xml",
            "<sql>INSERT INTO log VALUES ('a; create table x')</sql>"
        ),
        1
    );
    assert_eq!(
        sql_notes(
            "a.xml",
            "<sql><![CDATA[ INSERT INTO a SELECT 1 < 2 ]]></sql>"
        ),
        0
    );
    assert_eq!(
        sql_notes("a.xml", "<sql><![CDATA[ CREATE TABLE a (b int) ]]></sql>"),
        1
    );
    let block = "        - sql:\n            sql: |\n              INSERT INTO a VALUES (1);\n              DROP TABLE b;\n";
    assert_eq!(sql_notes("a.yaml", block), 1);
    let rollback = "      rollback:\n        - sql:\n            sql: DROP TABLE b\n";
    assert_eq!(sql_notes("a.yaml", rollback), 0);
    assert_eq!(
        sql_notes("a.xml", "<rollback><sql>DROP TABLE b</sql></rollback>"),
        0
    );
    assert_eq!(sql_notes("a.xml", "<sqlFile path=\"x.sql\"/>"), 0);
}

fn big_stream(n: usize) -> String {
    format!(
        "# prolog\n{}",
        "---\nkind: ConfigMap\ndata:\n  a: b\n".repeat(n)
    )
}

#[test]
fn the_later_document_scan_grows_linearly() {
    let (small, large) = (big_stream(2_000), big_stream(8_000));
    let (s, l) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            for _ in 0..20 {
                run("a.yaml", &small);
            }
        },
        || {
            for _ in 0..20 {
                run("a.yaml", &large);
            }
        },
    );
    eprintln!("RATIO later-documents {:.2} (small {s:.4}s)", l / s);
    assert!(s >= 0.02, "small run {s}");
    assert!(l / s < 8.0, "ratio {}", l / s);
}

#[test]
fn sql_text_that_only_mentions_ddl_words_is_silent() {
    for text in [
        "CREATE POLICY p ON view_t USING (true)",
        "GRANT CREATE SESSION, CREATE TABLE TO u",
        "GRANT ALTER ON TABLE t TO u",
        "CREATE PUBLICATION p FOR TABLE t",
        "ALTER PUBLICATION p ADD TABLE t",
    ] {
        assert_eq!(
            sql_notes("a.xml", &format!("<sql>{text}</sql>")),
            0,
            "{text}"
        );
    }
}

#[test]
fn ddl_is_found_at_a_statement_start_after_comments_and_other_statements() {
    for text in [
        "CREATE TABLE a (id int)",
        "create or replace view v as select 1",
        "DROP INDEX IF EXISTS i",
        "ALTER TABLE a ADD c int",
        "INSERT INTO a VALUES (1); CREATE TABLE b (id int)",
        "-- header\n/* more */ create table c (id int)",
        "CREATE UNIQUE INDEX i ON a (c)",
        "create global temporary table t (id int)",
    ] {
        assert_eq!(
            sql_notes("a.xml", &format!("<sql>{text}</sql>")),
            1,
            "{text}"
        );
    }
}

#[test]
fn a_semicolon_inside_a_sql_comment_does_not_start_a_statement() {
    for text in [
        "INSERT INTO t VALUES (1); -- done; drop table x",
        "INSERT INTO t VALUES (1); /* ; drop table x */",
    ] {
        assert_eq!(
            sql_notes("a.xml", &format!("<sql>{text}</sql>")),
            0,
            "{text}"
        );
    }
    assert_eq!(sql_notes("a.xml", "<sql>-- c\nDROP TABLE x</sql>"), 1);
}

#[test]
fn a_nested_comment_element_or_xml_comment_in_a_sql_change_is_no_ddl() {
    assert_eq!(
        sql_notes(
            "a.xml",
            "<sql><comment>create table later</comment>INSERT INTO a VALUES (1)</sql>"
        ),
        0
    );
    assert_eq!(
        sql_notes(
            "a.xml",
            "<sql><!-- drop table old --> INSERT INTO a VALUES (1)</sql>"
        ),
        0
    );
}

#[test]
fn a_later_document_that_is_a_block_scalar_is_no_changelog() {
    let text = "service: demo\n--- |\ndatabaseChangeLog:\n  - x\n";
    assert!(run("a.yaml", text).1.is_empty());
    let folded = "service: demo\n--- >\ndatabaseChangeLog:\n";
    assert!(run("a.yaml", folded).1.is_empty());
}

#[test]
fn an_open_yaml_or_json_head_over_the_limit_stays_silent_and_xml_is_an_error() {
    let padding = "# padding\n".repeat(2000);
    assert!(
        on_disk("a.yaml", &padding, "yaml", 1000)
            .unwrap()
            .is_empty()
    );
    assert!(
        on_disk("a.json", &" ".repeat(20_000), "json", 1000)
            .unwrap()
            .is_empty()
    );
    let xml = format!("<!--\n{}-->\n<a/>", "x\n".repeat(9000));
    assert!(on_disk("a.xml", &xml, "xml", 1000).is_err());
}
