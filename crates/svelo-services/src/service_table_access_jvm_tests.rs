//! SQL string literals in Java and Kotlin (ticket 19): literal forms, the SQL APIs and
//! their lookalikes, evidence lines, the files of `fixtures/sql-datastores/19`, limits.
use super::access::Accesses;
use super::access_jvm::read;
use super::access_mapper;
use super::service_table_access_tests::summary;
use super::sql_ddl::Dialect;
use std::{fs, path::Path};
use svelo_test_support::test_clock;

type Seen = (Vec<String>, Vec<String>);

/// Accesses and diagnostics of one file; the extension picks the reader.
pub(super) fn run(file: &str, text: &str) -> Seen {
    let (mut found, mut notes) = (Accesses::default(), Vec::new());
    if file.ends_with(".xml") {
        access_mapper::read(file, text, Dialect::Generic, &mut found, &mut notes);
    } else {
        read(file, text, Dialect::Generic, &mut found, &mut notes);
    }
    summary(&found, notes)
}

const SPRING: &str = "import org.springframework.jdbc.core.JdbcTemplate;";

/// `body` as the body of a Java class that imports `JdbcTemplate`; its first line is line 2.
fn java(body: &str) -> Seen {
    java_with(SPRING, body)
}

fn java_with(import: &str, body: &str) -> Seen {
    run("R.java", &format!("{import} class R {{\n{body}\n}}\n"))
}

fn kotlin(body: &str) -> Seen {
    kotlin_with(SPRING, body)
}

fn kotlin_with(import: &str, body: &str) -> Seen {
    run("R.kt", &format!("{import} class R {{\n{body}\n}}\n"))
}

fn fixture(path: &str) -> Seen {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/19");
    run(path, &fs::read_to_string(p.join(path)).unwrap())
}

fn quiet(got: Seen, what: &str) {
    assert!(got.0.is_empty() && got.1.is_empty(), "{what}: {got:?}");
}

#[test]
fn the_java_fixture_reads_wrapped_text_block_and_constant_forms_at_the_literal_start() {
    let (got, notes) = fixture("java/OrderRepository.java");
    assert_eq!(
        got,
        [
            "carts write @21",
            "items write @7",
            "orders read @9",
            "orders write @17"
        ]
    );
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn the_kotlin_fixture_reads_raw_strings_with_trim_calls_and_typed_constants() {
    let (got, notes) = fixture("kotlin/OrderRepository.kt");
    assert_eq!(got, ["carts read @7", "items write @17", "orders read @5"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn every_unread_fixture_is_one_diagnostic_and_no_access() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/19/unread");
    let mut seen = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        let (got, notes) = run(p.to_str().unwrap(), &fs::read_to_string(&p).unwrap());
        assert!(got.is_empty(), "{p:?}: {got:?}");
        assert_eq!(notes.len(), 1, "{p:?}: {notes:?}");
        seen += 1;
    }
    assert_eq!(seen, 10);
}

#[test]
fn escapes_and_line_continuations_in_text_blocks_are_resolved() {
    let src = "    void f() {\n        c.prepareStatement(\"SELECT * FROM a WHERE x = \\\"1\\\"\");\n        c.prepareStatement(\"\"\"\n            SELECT * FROM b \\\n            WHERE y = 1\n            \"\"\");\n    }";
    let (got, notes) = java(src);
    assert_eq!(got, ["a read @3", "b read @4"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn run_time_built_java_strings_in_an_sql_position_are_diagnosed_and_name_no_table() {
    let src = "    void f() {\n        c.prepareStatement(\"SELECT * FROM a WHERE x = \" + x);\n        c.prepareStatement(\"SELECT * FROM \" + \"b\");\n        jdbc.query(String.format(\"SELECT * FROM %s\", t), m);\n        jdbc.query(\"SELECT * FROM %s\".formatted(t), m);\n        jdbc.query(MessageFormat.format(\"SELECT * FROM {0}\", t), m);\n    }";
    let (got, notes) = java(src);
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 5, "{notes:?}");
    assert!(notes.iter().all(|n| n.contains("built at run time")));
    assert!(notes[0].starts_with("line 3:"), "{notes:?}");
}

#[test]
fn a_constant_of_the_file_counts_one_step_when_its_name_is_used_in_a_call() {
    let src = "    static final String A = \"SELECT * FROM a\";\n    static final String B = \"SELECT * FROM b\";\n    static final String C = \"SELECT id, FROM WHERE (\";\n    void f() { jdbc.query(Queries.A, m); jdbc.update(B); }";
    let (got, notes) = java(src);
    assert_eq!(got, ["a read @2", "b read @3"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn lookalikes_give_nothing_and_no_diagnostic() {
    let src = "    void f() {\n        log.info(\"Select a file from the list\");\n        em.createQuery(\"select o from Order o\");\n        repository.update(entity);\n        executor.execute(() -> run());\n        executor.execute(\"job\");\n        map.update(\"key\");\n        cache.query(\"x\");\n        cache.update(\"some words here\");\n        queryString(\"SELECT * FROM a\");\n        this.queryString(\"SELECT * FROM a\");\n        jdbc.update(\"CALL archive(?)\");\n        c.prepareCall(\"{call archive(?)}\");\n        c.prepareCall(\"{? = call total(?)}\");\n        jdbc.query(String.format(\"key %s\", k), m);\n    }\n    @Query(\"select o from Order o\")\n    List<Order> a();\n    @Query(value = \"select o from Order o\", nativeQuery = false)\n    List<Order> b();";
    quiet(java(src), "lookalikes");
}

#[test]
fn jdbc_spring_jpa_and_jdbi_apis_read_the_first_argument() {
    let src = "    void f() {\n        c.prepareStatement(\"SELECT * FROM a\");\n        s.execute(\"INSERT INTO b (x) VALUES (1)\");\n        s.executeQuery(\"SELECT * FROM c\");\n        s.executeUpdate(\"DELETE FROM d\");\n        s.addBatch(\"UPDATE e SET x = 1\");\n        jdbc.queryForObject(\"SELECT x FROM f\", Long.class);\n        jdbc.queryForList(\"SELECT x FROM g\");\n        jdbc.queryForMap(\"SELECT x FROM h\");\n        jdbc.queryForRowSet(\"SELECT x FROM i\");\n        jdbc.batchUpdate(\"INSERT INTO j (x) VALUES (?)\", args);\n        named.query(\"SELECT x FROM k WHERE y = :y\", params, m);\n        client.sql(\"SELECT x FROM l WHERE y = :y\");\n        db.sql(\"SELECT x FROM m\");\n        em.createNativeQuery(\"SELECT x FROM n\");\n        handle.createUpdate(\"UPDATE o SET x = :x\");\n        jdbc.update(\"DELETE FROM p\");\n    }";
    let (got, notes) = java(src);
    let want: Vec<String> = [
        ("a", "read", 3),
        ("b", "write", 4),
        ("c", "read", 5),
        ("d", "write", 6),
        ("e", "write", 7),
        ("f", "read", 8),
        ("g", "read", 9),
        ("h", "read", 10),
        ("i", "read", 11),
        ("j", "write", 12),
        ("k", "read", 13),
        ("l", "read", 14),
        ("m", "read", 15),
        ("n", "read", 16),
        ("o", "write", 17),
        ("p", "write", 18),
    ]
    .iter()
    .map(|(t, m, l)| format!("{t} {m} @{l}"))
    .collect();
    assert_eq!(got, want);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn spring_data_reads_a_query_only_as_a_native_query_in_either_argument_order() {
    let src = "    @Query(value = \"SELECT * FROM a\", nativeQuery = true)\n    List<A> a();\n    @Query(nativeQuery = true, value = \"SELECT * FROM b\")\n    List<B> b();\n    @Query(\"SELECT * FROM c\", nativeQuery = true)\n    List<C> c();\n    @NativeQuery(\"SELECT * FROM d\")\n    List<D> d();\n    @Query(\"SELECT * FROM e\")\n    List<E> e();";
    let (got, notes) = java(src);
    assert_eq!(got, ["a read @2", "b read @4", "c read @6", "d read @8"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn mybatis_annotations_join_a_string_array_by_spaces_and_read_parameters() {
    let src = "    @Select(\"SELECT * FROM a WHERE id = #{id}\")\n    A a();\n    @Select({\"SELECT * FROM b\",\n             \"WHERE id = #{id}\"})\n    B b();\n    @Update(value = {\"UPDATE c\", \"SET x = 1\"})\n    void c();\n    @Insert(\"INSERT INTO d (x) VALUES (#{x})\")\n    void d();\n    @Delete(\"DELETE FROM e WHERE id = #{id}\")\n    void e();\n    @SqlQuery(\"SELECT * FROM f\")\n    F f();\n    @Select(\"SELECT * FROM ${t}\")\n    G g();";
    let (got, notes) = java(src);
    assert_eq!(
        got,
        [
            "a read @2",
            "b read @4",
            "c write @7",
            "d write @9",
            "e write @11",
            "f read @13"
        ]
    );
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("line 15:") && notes[0].contains("built"),
        "{notes:?}"
    );
}

#[test]
fn a_non_parsing_literal_in_an_api_call_says_not_read_but_prose_does_not() {
    let (_, notes) = java("    void f() { jdbc.query(\"SELECT id, FROM WHERE (\", m); }");
    assert!(notes[0].contains("SQL string not read"), "{notes:?}");
    quiet(
        java("    void f() { jdbc.query(\"not sql at all\", m); }"),
        "weak name",
    );
}

#[test]
fn comments_and_char_literals_hide_and_keep_nothing() {
    let src = "    // jdbc.query(\"SELECT * FROM a\");\n    /* jdbc.query(\"SELECT * FROM b\"); */\n    char q = '\"'; void f() { jdbc.query(\"SELECT * FROM c\", m); } // jdbc.query(\"SELECT * FROM d\")";
    let (got, notes) = java(src);
    assert_eq!(got, ["c read @4"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn kotlin_raw_strings_templates_plus_and_named_arguments() {
    let src = "    val a = \"SELECT * FROM a\"\n    val b: String = \"SELECT * FROM b\"\n    fun f() {\n        jdbc.query(a, m)\n        jdbc.query(b) { r, _ -> 1 }\n        jdbc.query(sql = \"SELECT * FROM c\", m)\n        jdbc.query(\"\"\"SELECT * FROM d WHERE x = '\\n'\"\"\".trimIndent(), m)\n        jdbc.query(\"SELECT * FROM $t\", m)\n        jdbc.query(\"SELECT * FROM ${t}\", m)\n        jdbc.query(\"SELECT * FROM \" + t, m)\n        jdbc.query(\"\"\"SELECT * FROM e\"\"\".trimIndent() + t, m)\n        jdbc.query(\"SELECT * FROM f WHERE c = '\\$'\", m)\n        jdbc.query(\"SELECT * FROM g WHERE c = '$'\", m)\n    }";
    let (got, notes) = kotlin(src);
    assert_eq!(
        got,
        [
            "a read @2",
            "b read @3",
            "c read @7",
            "d read @8",
            "f read @13",
            "g read @14"
        ]
    );
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(
        notes.iter().all(|n| n.contains("built at run time")),
        "{notes:?}"
    );
}

#[test]
fn intellij_wrapping_after_the_equals_sign_keeps_the_literal_line() {
    let src =
        "    private val sql =\n        \"SELECT * FROM a\"\n    fun f() = jdbc.query(sql, m)";
    let (got, _) = kotlin(src);
    assert_eq!(got, ["a read @3"]);
}

#[test]
fn many_unreadable_strings_give_a_bounded_number_of_diagnostics() {
    let body: String = (0..2000)
        .map(|i| format!("    void f{i}() {{ c.prepareStatement(\"SELECT * FROM \" + t{i}); }}\n"))
        .collect();
    let (_, notes) = java(&body);
    assert!(notes.len() <= 25, "{}", notes.len());
    assert!(
        notes.last().unwrap().contains("Further SQL strings"),
        "{notes:?}"
    );
}

#[test]
fn candidates_per_file_are_capped_with_one_diagnostic() {
    let body: String = (0..500)
        .map(|i| format!("    String s{i} = \"SELECT * FROM t{i}\";\n"))
        .collect();
    let (_, notes) = java(&body);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("limit of 200"), "{notes:?}");
}

#[test]
fn huge_literals_return_on_a_small_stack() {
    let wide = format!(
        "SELECT * FROM t WHERE {}",
        vec!["a = 1"; 50_000].join(" AND ")
    );
    let deep = format!("SELECT * FROM t WHERE x = {}1", "1 + ".repeat(50_000));
    let text = format!(
        "class R {{ void f() {{\n c.prepareStatement(\"{wide}\");\n c.prepareStatement(\"{deep}\");\n }} }}\n"
    );
    let (got, notes) = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || run("R.java", &text))
        .unwrap()
        .join()
        .unwrap();
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 2, "{notes:?}");
}

/// Growth ratio of CPU time (`large / small`) from interleaved calibrated runs.
fn growth_ratio(file: &str, small: &str, large: &str) -> f64 {
    let (s, l) = test_clock::fastest_pair(
        3,
        || {
            run(file, small);
        },
        || {
            run(file, large);
        },
    );
    l / s
}

#[test]
fn reading_grows_linearly_with_the_number_of_literals() {
    let file = |n: usize| -> String {
        (0..n)
            .map(|i| format!("    // note {i}\n    void f{i}() {{ jdbc.query(\"SELECT a, b FROM t{} WHERE id = :id\", m); String s = \"hello\"; }}\n    @Query(value = \"SELECT * FROM u{}\", nativeQuery = true)\n    static final String Q{i} = \"\"\"\n        SELECT * FROM v{} WHERE a = 1\n        \"\"\";\n", i % 50, i % 50, i % 50))
            .collect()
    };
    let (small, large) = (file(6000), file(24_000));
    let (small, large) = (format!("{SPRING}\n{small}"), format!("{SPRING}\n{large}"));
    let ratio = growth_ratio("R.java", &small, &large);
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

#[test]
fn annotations_with_unbalanced_brackets_stay_linear() {
    let file = |n: usize| -> String {
        format!(
            "class R {{ {} void f() {{ jdbc.query(\"SELECT * FROM t\", m); }} }}\n",
            "@Query(@Select({".repeat(n)
        )
    };
    let (small, large) = (file(40_000), file(160_000));
    let ratio = growth_ratio("R.java", &small, &large);
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

fn fixture_text(path: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/19");
    fs::read_to_string(p.join(path)).unwrap()
}

#[test]
fn ten_calls_through_an_imported_jdbc_template_are_ten_accesses() {
    let (got, notes) = fixture("spring/Repo.java");
    assert_eq!(got.len(), 10, "{got:?}");
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn messages_passed_to_other_types_without_an_sql_import_give_nothing() {
    quiet(fixture("spring/Messages.java"), "messages");
}

#[test]
fn a_file_that_imports_jdbc_template_still_reads_messages_to_generic_names_as_far_as_they_look_like_statements()
 {
    // The known limit (ADR 0012): the import is the only evidence, not the receiver.
    let messages = fixture_text("spring/Messages.java");
    let (got, notes) = run("R.java", &format!("{SPRING}\n{messages}"));
    assert_eq!(
        got,
        [
            "history write @6",
            "list write @8",
            "the read @7",
            "then write @6"
        ],
        "{notes:?}"
    );
    // Seven more DML-looking messages do not parse: "not read".
    assert_eq!(notes.len(), 7, "{notes:?}");
}

#[test]
fn a_generic_name_needs_an_import_of_its_api_family_in_the_file() {
    let call = |name: &str| format!("    void f() {{ x.{name}(\"SELECT * FROM t\"); }}");
    let cases = [
        ("execute", "import java.sql.Statement;"),
        ("execute", "import javax.sql.*;"),
        ("execute", "import org.springframework.jdbc.core.*;"),
        (
            "query",
            "import org.springframework.jdbc.core.namedparam.NamedParameterJdbcTemplate;",
        ),
        (
            "update",
            "import org.springframework.jdbc.core.JdbcTemplate;",
        ),
        (
            "sql",
            "import org.springframework.jdbc.core.simple.JdbcClient;",
        ),
        (
            "sql",
            "import org.springframework.r2dbc.core.DatabaseClient;",
        ),
        ("sql", "import org.springframework.r2dbc.core.*;"),
        ("query", "org.springframework.jdbc.core.JdbcTemplate field;"),
    ];
    for (name, import) in cases {
        for lang in ["java", "kt"] {
            let line = if lang == "kt" {
                import.trim_end_matches(';')
            } else {
                import
            };
            let run = |imp: &str| {
                if lang == "kt" {
                    kotlin_with(imp, &call(name))
                } else {
                    java_with(imp, &call(name))
                }
            };
            assert_eq!(run(line).0, ["t read @2"], "{lang} {name} {import}");
            quiet(
                run("import java.util.List;"),
                &format!("{lang} {name} without import"),
            );
        }
    }
    // An import of another family does not count.
    quiet(
        java_with("import java.sql.Statement;", &call("query")),
        "query with java.sql only",
    );
    quiet(
        java_with("import org.springframework.r2dbc.core.*;", &call("update")),
        "update with r2dbc only",
    );
}

#[test]
fn distinctive_names_need_no_import() {
    let src = "    void f() { c.prepareStatement(\"SELECT * FROM a\"); jdbc.queryForObject(\"SELECT x FROM b\", T.class); em.createNativeQuery(\"SELECT x FROM c\"); }";
    let (got, notes) = java_with("", src);
    assert_eq!(got, ["a read @2", "b read @2", "c read @2"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn kotlin_named_sql_argument_is_read_with_the_import() {
    let (got, notes) = kotlin("    fun f() { jdbc.update(sql = \"UPDATE t SET a = 1\") }");
    assert_eq!(got, ["t write @2"]);
    assert!(notes.is_empty(), "{notes:?}");
    quiet(
        java("    void f() { c.prepareStatement(x, sql = \"UPDATE weird SET a = 1\"); }"),
        "java named",
    );
}

#[test]
fn a_kotlin_array_annotation_is_one_diagnostic_per_literal_with_its_line() {
    let (got, notes) = run(
        "R.kt",
        include_str!("../../../fixtures/sql-followups/12/unread/kotlin_array.kt"),
    );
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 3, "{notes:?}");
    assert!(
        notes[0].starts_with("line 2:") && notes[0].contains("not read"),
        "{notes:?}"
    );
    assert!(
        notes[1].starts_with("line 3:") && notes[2].starts_with("line 5:"),
        "{notes:?}"
    );
}

#[test]
fn a_kotlin_brace_array_and_other_brackets_are_unchanged() {
    let (got, notes) = run(
        "R.kt",
        include_str!("../../../fixtures/sql-followups/12/lookalike/kotlin_brace.kt"),
    );
    assert_eq!(got, ["a write @2"]);
    assert!(notes.is_empty(), "{notes:?}");
}
