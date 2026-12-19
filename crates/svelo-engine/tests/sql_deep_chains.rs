//! Deep chains in `.sql` files must not overflow the stack (E5, E11). An overflow aborts the
//! process, so the parent test re-runs this binary as a child and checks its exit status.
use svelo_engine::analyze_services;
#[path = "support/service_support.rs"]
mod support;
use std::process::Command;
use support::*;

const DEPTH: usize = 100_000;

fn chain_file(kind: &str) -> String {
    match kind {
        "ctas" => format!("CREATE TABLE t AS SELECT 1{};\n", "+1".repeat(DEPTH)),
        "proc" => format!(
            "CREATE PROCEDURE p AS BEGIN SELECT 1{} END;\n",
            " AND 1".repeat(DEPTH)
        ),
        "pk" => format!(
            "CREATE TABLE t (a int, PRIMARY KEY (a{}));\n",
            "+1".repeat(9_000)
        ),
        k if k.starts_with("probe|") => probe_file(k),
        k if k.starts_with("inline|") => inline_file(k),
        "deep_pg" | "deep_oracle" => format!("CREATE TABLE t (a int{});\n", "[]".repeat(9_990)),
        _ => {
            let cols: String = (0..5_000).map(|i| format!("c{i} int, ")).collect();
            format!("CREATE TABLE wide ({cols} last int);\n")
        }
    }
}

/// `probe|<dialect>|<context>|<shape>`: a postfix chain just under the 20 000-token cap.
fn probe_file(kind: &str) -> String {
    let [_, _, ctx, shape] = kind.split('|').collect::<Vec<_>>()[..] else {
        panic!("{kind}");
    };
    let chain = match shape {
        "collate" => "a".to_owned() + &" COLLATE x".repeat(4_500),
        "at_time_zone" => "a".to_owned() + &" AT TIME ZONE 'x'".repeat(2_300),
        "subscript" => "a".to_owned() + &"[1]".repeat(6_000),
        "cast" => "a".to_owned() + &"::int".repeat(9_000),
        "is_null" => "a".to_owned() + &" IS NULL".repeat(4_500),
        "dots" => "a".to_owned() + &".b".repeat(9_000),
        "arrows" => "a".to_owned() + &"->'x'".repeat(6_000),
        "calls" => format!("{}a{}", "f(".repeat(6_000), ")".repeat(6_000)),
        w if w.starts_with("w_") => wrapped(w),
        _ => panic!("{shape}"),
    };
    match ctx {
        "altkey" => format!("CREATE TABLE t (a int);\nALTER TABLE t ADD PRIMARY KEY ({chain});\n"),
        "key" => format!("CREATE TABLE t (a int, PRIMARY KEY ({chain}));\n"),
        "index" => format!("CREATE TABLE t (a int);\nCREATE INDEX i ON t (({chain}));\n"),
        "default" => format!("CREATE TABLE t (a int DEFAULT {chain});\n"),
        _ => format!("CREATE TABLE t (a int CHECK ({chain}));\n"),
    }
}

/// A deep `a+1+1+...` (just under the cap) inside an expression form `expr_name` does not count.
fn wrapped(shape: &str) -> String {
    let deep = "a".to_owned() + &"+1".repeat(9_970);
    match shape {
        "w_collate" => format!("({deep}) COLLATE \"C\""),
        "w_case" => format!("CASE WHEN {deep} THEN 1 END"),
        "w_call" => format!("f({deep})"),
        "w_in" => format!("({deep}) IN (1, 2)"),
        "w_array" => format!("ARRAY[{deep}]"),
        "w_index" => format!("({deep})[1]"),
        "w_alternating" => "a".to_owned() + &"::int COLLATE \"C\"".repeat(3_000),
        _ => panic!("{shape}"),
    }
}

/// Files at the inline limit of the reader. Files up to the reader's `INLINE_BYTES` are read
/// on the caller's stack; the test fills every shape to 1 000 bytes, so it covers any limit
/// at or below that (a larger file only goes to the big thread).
const INLINE_FILL: usize = 1_000;

/// `inline|<shape>`: `open` nested `n` times around `core`, then `close`, filled to the limit.
fn inline_file(kind: &str) -> String {
    let (head, open, core, close, tail) = match kind.trim_start_matches("inline|") {
        "calls_key" => (
            "CREATE TABLE t (a int, PRIMARY KEY (",
            "f(",
            "a",
            ")",
            "));\n",
        ),
        "select_check" => (
            "CREATE TABLE t (a int CHECK (a > ",
            "(SELECT ",
            "1",
            ")",
            "));\n",
        ),
        "case_check" => (
            "CREATE TABLE t (a int CHECK (",
            "CASE WHEN a THEN ",
            "1",
            " END",
            "));\n",
        ),
        "case_alter_key" => (
            "CREATE TABLE t (a int);\nALTER TABLE t ADD PRIMARY KEY (",
            "CASE WHEN a THEN ",
            "1",
            " END",
            ");\n",
        ),
        other => panic!("{other}"),
    };
    let fixed = head.len() + core.len() + tail.len();
    let n = (INLINE_FILL - fixed) / (open.len() + close.len());
    format!("{head}{}{core}{}{tail}", open.repeat(n), close.repeat(n))
}

/// Child side: reads one generated file on a thread with a 2 MB stack.
#[test]
fn child_reads_one_file() {
    let Ok(kind) = std::env::var("SQL_DEEP_CHAINS_KIND") else {
        return;
    };
    std::thread::Builder::new()
        .stack_size(match std::env::var("SQL_DEEP_CHAINS_STACK_KB") {
            Ok(kb) => kb.parse::<usize>().unwrap() << 10,
            Err(_) if kind.starts_with("inline|") => 256 << 10,
            Err(_) => 2 << 20,
        })
        .spawn(move || {
            let dir = tempfile::tempdir().unwrap();
            put(dir.path(), "a/db/x.sql", &chain_file(&kind));
            let (url, image) = match kind.as_str() {
                k if k.starts_with("probe|pg") || k.starts_with("inline|") => ("postgres://u:p@db:5432/shop", "postgres:16"),
                "deep_pg" => ("postgres://u:p@db:5432/shop", "postgres:16"),
                "deep_oracle" => ("oracle://u:p@db:1521/shop", "gvenzl/oracle-free"),
                _ => ("sqlserver://u:p@db:1433/shop", "mcr.microsoft.com/mssql/server:2022"),
            };
            put(
                dir.path(),
                "compose.yaml",
                &format!("services:\n  a:\n    build: ./a\n    environment:\n      DATABASE_URL: {url}\n  db:\n    image: {image}\n"),
            );
            let report = analyze_services(dir.path()).unwrap();
            if kind.starts_with("probe|") || kind.starts_with("inline|") {
                println!("CHILD-OK");
                return;
            }
            let want: &[&str] = match kind.as_str() {
                "ctas" => &["t"],
                "proc" => &[],
                "pk" => &["t"],
                "deep_pg" | "deep_oracle" => &["t"],
                _ => &["wide"],
            };
            assert_eq!(tables(&report, "compose.yaml::a"), want);
            let note = report
                .diagnostics
                .iter()
                .find(|d| d.file == "a/db/x.sql")
                .map(|d| d.message.clone());
            if kind == "deep_oracle" {
                let m = note.expect("diagnostic for the unread statement");
                assert!(m.contains("not read by sqlparser"), "{m}");
            } else if kind.starts_with("deep_") {
                let t = report.datastores.tables.iter().find(|t| t.name == "t").unwrap();
                assert_eq!(t.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["a"]);
                let m = note.expect("diagnostic for the nested type");
                assert!(m.contains("nested"), "{m}");
            } else if kind == "wide" {
                let m = note.expect("diagnostic for the capped statement");
                assert!(m.contains("more than") && m.contains("columns"), "{m}");
            } else if kind == "ctas" {
                assert!(note.is_some(), "no diagnostic");
            }
            println!("CHILD-OK");
        })
        .unwrap()
        .join()
        .unwrap();
}

fn run_child(kind: &str) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["child_reads_one_file", "--exact", "--nocapture"])
        .env("SQL_DEEP_CHAINS_KIND", kind)
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{kind}: {:?}\n{text}", out.status);
    assert!(text.contains("CHILD-OK"), "{kind}: {text}");
}

#[test]
fn deep_left_chain_in_create_table_as_select_is_a_diagnostic() {
    run_child("ctas");
}

#[test]
fn deep_chain_in_a_procedure_body_does_not_abort() {
    run_child("proc");
}

#[test]
fn two_thousand_columns_are_still_read() {
    let dir = pg_site(&[]);
    let cols: String = (0..2_000).map(|i| format!("c{i} int, ")).collect();
    put(
        dir.path(),
        "a/db/x.sql",
        &format!("CREATE TABLE wide ({cols} last int);\n"),
    );
    let report = analyze_services(dir.path()).unwrap();
    let t = report
        .datastores
        .tables
        .iter()
        .find(|t| t.name == "wide")
        .unwrap();
    assert_eq!(t.columns.len(), 2_001);
    assert!(
        report.diagnostics.iter().all(|d| d.file != "a/db/x.sql"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn a_statement_over_the_token_cap_keeps_its_table_and_says_columns_were_not_read() {
    run_child("wide");
}

#[test]
fn deeply_nested_array_type_keeps_table_and_column_in_postgres() {
    run_child("deep_pg");
}

// The Oracle dialect rejects `int[][]…`: the statement is a diagnostic, the table stays, nothing aborts.
#[test]
fn deeply_nested_array_type_does_not_abort_in_oracle() {
    run_child("deep_oracle");
}

#[test]
fn a_shallow_array_type_is_rendered_as_before() {
    let dir = pg_site(&[]);
    put(dir.path(), "a/db/x.sql", "CREATE TABLE t (a int[][]);\n");
    let report = analyze_services(dir.path()).unwrap();
    let t = report
        .datastores
        .tables
        .iter()
        .find(|t| t.name == "t")
        .unwrap();
    assert_eq!(t.columns[0].data_type, "INT[][]");
    assert!(report.diagnostics.iter().all(|d| d.file != "a/db/x.sql"));
}

#[test]
fn deep_chain_in_a_primary_key_expression_does_not_abort() {
    run_child("pk");
}

const CONTEXTS: [&str; 4] = ["key", "index", "default", "check"];
const SHAPES: [&str; 8] = [
    "collate",
    "at_time_zone",
    "subscript",
    "cast",
    "is_null",
    "dots",
    "arrows",
    "calls",
];

/// Postfix and call chains in every place an expression is kept; one child per shape.
#[test]
fn deep_postfix_chains_in_expressions_do_not_abort() {
    let mut aborted = Vec::new();
    for dialect in ["pg", "mssql"] {
        for ctx in CONTEXTS {
            for shape in SHAPES {
                let kind = format!("probe|{dialect}|{ctx}|{shape}");
                let out = Command::new(std::env::current_exe().unwrap())
                    .args(["child_reads_one_file", "--exact", "--nocapture"])
                    .env("SQL_DEEP_CHAINS_KIND", &kind)
                    .output()
                    .unwrap();
                eprintln!("PROBE {kind} {:?}", out.status);
                if !out.status.success() {
                    aborted.push(kind);
                }
            }
        }
    }
    assert!(aborted.is_empty(), "aborted: {aborted:#?}");
}

/// Key expressions with a deep chain inside a form the depth walker does not follow.
#[test]
fn deep_chains_wrapped_in_other_forms_in_keys_do_not_abort() {
    let mut aborted = Vec::new();
    for dialect in ["pg", "mssql"] {
        for ctx in ["key", "altkey"] {
            for shape in [
                "collate",
                "case",
                "call",
                "in",
                "array",
                "index",
                "alternating",
            ] {
                let kind = format!("probe|{dialect}|{ctx}|w_{shape}");
                let out = Command::new(std::env::current_exe().unwrap())
                    .args(["child_reads_one_file", "--exact", "--nocapture"])
                    .env("SQL_DEEP_CHAINS_KIND", &kind)
                    .output()
                    .unwrap();
                if !out.status.success() {
                    aborted.push(format!("{kind} {:?}", out.status));
                }
            }
        }
    }
    assert!(aborted.is_empty(), "aborted: {aborted:#?}");
}

/// Small files are read on the caller's stack (a Windows main thread has 1 MiB): the worst
/// shapes at the inline limit must survive 256 KiB.
#[test]
fn files_at_the_inline_limit_survive_a_small_stack() {
    for shape in ["calls_key", "select_check", "case_check", "case_alter_key"] {
        run_child(&format!("inline|{shape}"));
    }
}
