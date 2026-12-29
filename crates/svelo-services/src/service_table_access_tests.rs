//! SQL string literals as table accesses (ADR 0012, ticket 18): statement forms and modes,
//! limits and growth, over the text of one C# file. SQL positions: see the `_api_tests`.
use super::access::Accesses;
use super::access_csharp::read;
use super::sql_ddl::{Dialect, Note};
use svelo_core::{AccessMode, ServiceDatastores, ServiceEvidence, TableAccess};
use svelo_test_support::test_clock;

/// `schema.table mode @lines` of every access and the SQL diagnostics of one file.
pub(super) fn run(text: &str, dialect: Dialect) -> (Vec<String>, Vec<String>) {
    let (mut found, mut notes) = (Accesses::default(), Vec::new());
    read("R.cs", text, dialect, &mut found, &mut notes);
    summary(&found, notes)
}

/// The same lines for the result of any reader.
pub(super) fn summary(found: &Accesses, notes: Vec<(String, Note)>) -> (Vec<String>, Vec<String>) {
    let mut out: Vec<String> = found
        .iter()
        .map(|((schema, table, mode), evidence)| {
            let mode = match mode {
                AccessMode::Read => "read",
                AccessMode::Write => "write",
            };
            let lines: Vec<String> = evidence
                .iter()
                .map(|e| e.line.unwrap().to_string())
                .collect();
            let table = match schema {
                Some(s) => format!("{s}.{table}"),
                None => table.clone(),
            };
            format!("{table} {mode} @{}", lines.join(","))
        })
        .collect();
    out.sort();
    (out, notes.into_iter().map(|(_, n)| n.message).collect())
}

/// Accesses of one C# file holding `body` as the body of a class.
pub(super) fn cs(body: &str) -> (Vec<String>, Vec<String>) {
    cs_in(body, Dialect::Generic)
}

pub(super) fn cs_in(body: &str, dialect: Dialect) -> (Vec<String>, Vec<String>) {
    run(&format!("class R {{\n{body}\n}}\n"), dialect)
}

/// `sql` as the argument of a Dapper call (line 2 of the class).
pub(super) fn api(sql: &str) -> String {
    format!(
        "    var r = conn.Query(\"{}\");",
        sql.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

#[test]
fn statements_name_their_tables_with_the_right_mode() {
    for (sql, want) in [
        (
            "SELECT * FROM orders o JOIN items i ON i.o = o.id",
            vec!["items read @2", "orders read @2"],
        ),
        (
            "INSERT INTO orders (id) VALUES (@id)",
            vec!["orders write @2"],
        ),
        (
            "INSERT INTO archive (id) SELECT id FROM orders WHERE id = @id",
            vec!["archive write @2", "orders read @2"],
        ),
        (
            "UPDATE orders SET a = 1 WHERE id IN (SELECT id FROM stale)",
            vec!["orders write @2", "stale read @2"],
        ),
        ("DELETE FROM orders WHERE id = @id", vec!["orders write @2"]),
        (
            "DELETE FROM orders USING stale WHERE orders.id = stale.id",
            vec!["orders write @2", "stale read @2"],
        ),
        (
            "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET a = s.a",
            vec!["s read @2", "t write @2"],
        ),
        (
            "WITH c AS (SELECT * FROM a) SELECT * FROM c JOIN b ON b.x = c.x",
            vec!["a read @2", "b read @2"],
        ),
        (
            "SELECT * FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.x)",
            vec!["a read @2", "b read @2"],
        ),
        (
            "SELECT (SELECT max(x) FROM b) AS m FROM a",
            vec!["a read @2", "b read @2"],
        ),
        (
            "SELECT * FROM Shop.\"Orders\" WHERE id = @id",
            vec!["shop.orders read @2"],
        ),
        ("select id from users", vec!["users read @2"]),
    ] {
        let (got, notes) = cs(&api(sql));
        assert_eq!(got, want, "{sql}");
        assert!(notes.is_empty(), "{sql}: {notes:?}");
    }
}

#[test]
fn a_cte_in_front_of_dml_gives_the_dml_target_its_write_mode() {
    for (sql, want) in [
        (
            "WITH x AS (SELECT * FROM a) INSERT INTO t SELECT * FROM x",
            vec!["a read @2", "t write @2"],
        ),
        (
            "WITH x AS (SELECT id FROM a) UPDATE t SET n = 1 WHERE id IN (SELECT id FROM x)",
            vec!["a read @2", "t write @2"],
        ),
        (
            "WITH x AS (SELECT id FROM a) DELETE FROM t WHERE id IN (SELECT id FROM x)",
            vec!["a read @2", "t write @2"],
        ),
        (
            "WITH x AS (SELECT id FROM a) UPDATE x SET n = 1",
            vec!["a read @2"],
        ),
    ] {
        let (got, notes) = cs(&api(sql));
        assert_eq!(got, want, "{sql}");
        assert!(notes.is_empty(), "{sql}: {notes:?}");
    }
}

#[test]
fn t_sql_alias_forms_resolve_to_the_real_table_and_never_list_the_alias() {
    for (sql, want) in [
        (
            "UPDATE o SET o.a = 1 FROM orders o JOIN b ON b.id = o.id",
            vec!["b read @2", "orders write @2"],
        ),
        (
            "DELETE o FROM orders o JOIN b ON b.id = o.id",
            vec!["b read @2", "orders write @2"],
        ),
        (
            "DELETE a FROM a JOIN b ON a.id = b.id",
            vec!["a write @2", "b read @2"],
        ),
        ("INSERT t VALUES (1)", vec!["t write @2"]),
        (
            "MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE;",
            vec!["s read @2", "t write @2"],
        ),
        (
            "SELECT * INTO newt FROM t",
            vec!["newt write @2", "t read @2"],
        ),
        ("SELECT * INTO #tmp FROM t", vec!["t read @2"]),
        ("INSERT INTO #tmp SELECT * FROM t", vec!["t read @2"]),
        (
            "SELECT * FROM t JOIN @tv v ON v.id = t.id",
            vec!["t read @2"],
        ),
    ] {
        let (got, notes) = cs_in(&api(sql), Dialect::MsSql);
        assert_eq!(got, want, "{sql}");
        assert!(notes.is_empty(), "{sql}: {notes:?}");
    }
}

#[test]
fn a_form_sqlparser_does_not_read_is_a_diagnostic() {
    // T-SQL `DELETE t WHERE …` (no FROM) is not read by sqlparser 0.64.
    let (got, notes) = cs_in(&api("DELETE t WHERE x = 1"), Dialect::MsSql);
    assert!(got.is_empty(), "{got:?}");
    assert!(notes[0].contains("SQL string not read"), "{notes:?}");
}

#[test]
fn a_table_function_or_no_table_is_no_access() {
    let (got, notes) = cs(&api("SELECT * FROM generate_series(1, 3)"));
    assert!(got.is_empty() && notes.is_empty(), "{got:?} {notes:?}");
    let (got, notes) = cs(&api("SELECT 1 + 1, (2)"));
    assert!(got.is_empty() && notes.is_empty(), "{got:?} {notes:?}");
}

#[test]
fn the_same_table_twice_is_one_access_with_two_evidence_lines() {
    let (got, _) = cs(&format!(
        "{}\n{}",
        api("SELECT * FROM t WHERE a = 1"),
        api("SELECT * FROM t WHERE b = 2")
    ));
    assert_eq!(got, ["t read @2,3"]);
}

#[test]
fn a_literal_over_the_cap_or_too_deep_is_a_diagnostic_and_no_partial_list() {
    let wide = format!(
        "SELECT * FROM t WHERE {}",
        vec!["a = 1"; 5000].join(" AND ")
    );
    let deep = format!("SELECT * FROM t WHERE x = {}1", "1 + ".repeat(5000));
    let (got, notes) = cs(&format!("{}\n{}", api(&wide), api(&deep)));
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes.iter().all(|n| n.contains("SQL string not read")));
}

#[test]
fn huge_left_deep_literals_return_on_a_small_stack() {
    let shapes = [
        format!(
            "SELECT * FROM t WHERE {}",
            vec!["a = 1"; 50_000].join(" AND ")
        ),
        format!("SELECT * FROM t WHERE x = {}1", "1 + ".repeat(50_000)),
        format!(
            "SELECT * FROM t UNION {}",
            vec!["SELECT * FROM t"; 50_000].join(" UNION ")
        ),
        format!("SELECT {}1 FROM t", "(".repeat(50_000)),
    ];
    let text: String = shapes
        .iter()
        .map(|s| format!("class R {{ void M() {{\n{}\n}} }}\n", api(s)))
        .collect();
    let (got, notes) = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || run(&text, Dialect::Generic))
        .unwrap()
        .join()
        .unwrap();
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 4, "{notes:?}");
}

#[test]
fn many_unreadable_strings_give_a_bounded_number_of_diagnostics() {
    let body: String = (0..2000)
        .map(|i| format!("    var q{i} = conn.Query(\"SELECT * FROM \" + t{i});\n"))
        .collect();
    let (_, notes) = cs(&body);
    assert!(notes.len() <= 25, "{}", notes.len());
    assert!(
        notes.last().unwrap().contains("Further SQL strings"),
        "{:?}",
        notes.last()
    );
}

#[test]
fn the_dialect_of_the_service_reads_its_quoting() {
    let text = format!(
        "class R {{\n{}\n}}\n",
        api("SELECT * FROM [dbo].[Orders] WITH (NOLOCK) WHERE id = @id")
    );
    assert_eq!(run(&text, Dialect::MsSql).0, ["dbo.orders read @2"]);
    let (got, notes) = run(&text, Dialect::Postgres);
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 1, "{notes:?}");
}

#[test]
fn without_accesses_the_json_has_no_accesses_key() {
    let json = serde_json::to_string(&ServiceDatastores::default()).unwrap();
    assert!(!json.contains("accesses"), "{json}");
    let datastores = ServiceDatastores {
        accesses: vec![TableAccess {
            service: "s".into(),
            table: "t".into(),
            schema: None,
            mode: AccessMode::Read,
            evidence: Vec::<ServiceEvidence>::new(),
        }],
        ..Default::default()
    };
    let json = serde_json::to_value(datastores).unwrap();
    assert_eq!(json["accesses"][0]["mode"], "read");
    assert!(json["accesses"][0].get("schema").is_none());
}

/// Growth ratio of CPU time (`large / small`) from interleaved calibrated runs.
fn growth_ratio(small: &str, large: &str) -> f64 {
    let (s, l) = test_clock::fastest_pair(
        3,
        || {
            run(small, Dialect::Generic);
        },
        || {
            run(large, Dialect::Generic);
        },
    );
    l / s
}

#[test]
fn reading_grows_linearly_with_the_number_of_literals() {
    let file = |n: usize| -> String {
        (0..n)
            .map(|i| format!("    // note {i}\n    var q{i} = conn.Query(\"SELECT a, b FROM t{} WHERE id = @id\");\n    string s{i} = \"hello\";\n    var c{i} = new SqlCommand(sql{i}, conn);\n    const string sql{i} = \"SELECT * FROM u{} WHERE a = 1\";\n", i % 50, i % 50))
            .collect()
    };
    let ratio = growth_ratio(&file(6000), &file(24_000));
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

#[test]
fn reading_grows_linearly_with_the_length_of_a_line_and_of_the_file() {
    let file = |n: usize| -> String {
        format!(
            "class R {{ var q = conn.Query(\"SELECT * FROM t WHERE a = 1\"); {} }}\n",
            "f(int x = (1)); // \"\n".repeat(n)
        )
    };
    let ratio = growth_ratio(&file(40_000), &file(160_000));
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

#[test]
fn deeply_nested_brackets_and_one_huge_line_stay_linear() {
    let file = |n: usize| -> String {
        format!(
            "class R {{ var q = f({}1{}); var s = conn.Query(\"SELECT * FROM t WHERE a = 1\"); }}\n",
            "(".repeat(n),
            ")".repeat(n)
        )
    };
    let ratio = growth_ratio(&file(300_000), &file(1_200_000));
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}
