// Tests of the access_script reader (ticket 20): Python and TypeScript/JavaScript SQL
// literals through the public API, on a PostgreSQL and a MySQL site (dialect per E10).
use super::support::*;
use svelo_engine::analyze_services;

const SERVICE: &str = "compose.yaml::a";

fn mysql_site() -> tempfile::TempDir {
    sql_site("mysql://u:p@db:3306/shop", "mysql:8", &[])
}

#[test]
fn python_calls_become_accesses_of_the_owning_service_on_postgres() {
    let dir = pg_site(&[]);
    put(
        dir.path(),
        "a/repo.py",
        "import psycopg2\n\n\ndef f(cur, t):\n    cur.execute(\n        \"SELECT * FROM shop.orders WHERE id = %s\", (1,)\n    )\n    cur.execute(f\"DELETE FROM {t} WHERE id = 1\")\n    cur.execute(\"SELECT * FROM `items`\")\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    let json = serde_json::to_value(&report.datastores.accesses).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1, "{json}");
    assert_eq!(json[0]["service"], SERVICE);
    assert_eq!(json[0]["schema"], "shop");
    assert_eq!(json[0]["table"], "orders");
    assert_eq!(json[0]["mode"], "read");
    assert_eq!(json[0]["evidence"][0]["line"], 6);
    assert_eq!(
        count_diagnostics(&report, "line 8: SQL string is built at run time"),
        1
    );
    // The PostgreSQL dialect does not read MySQL quoting.
    assert_eq!(count_diagnostics(&report, "line 9: SQL string not read"), 1);
}

#[test]
fn python_calls_read_mysql_quoting_on_a_mysql_site_and_known_tables_count_elsewhere() {
    let dir = mysql_site();
    put(dir.path(), "a/V1.sql", "create table orders (id int);\n");
    put(
        dir.path(),
        "a/repo.py",
        "import pymysql\n\ndef f(cur):\n    cur.execute(\"SELECT * FROM `items` WHERE id = %s\")\n    run_it(\"select id from orders where x = 1\")\n    run_it(\"select id from nothing_known where x = 1\")\n    msg = \"Select the best from the rest\"\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        accesses_of(&report, SERVICE),
        ["items read @4", "orders read @5"]
    );
    assert_eq!(count_diagnostics(&report, "SQL string"), 0);
}

#[test]
fn typescript_calls_become_accesses_of_the_owning_service_on_postgres() {
    let dir = pg_site(&[]);
    put(
        dir.path(),
        "a/repo.ts",
        "import { Pool } from \"pg\";\nexport async function f(pool: Pool, t: string) {\n  await pool.query(\n    `SELECT * FROM shop.orders WHERE id = $1`,\n    [1],\n  );\n  await pool.query(`DELETE FROM ${t} WHERE id = 1`);\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    let json = serde_json::to_value(&report.datastores.accesses).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1, "{json}");
    assert_eq!(json[0]["service"], SERVICE);
    assert_eq!(json[0]["schema"], "shop");
    assert_eq!(json[0]["table"], "orders");
    assert_eq!(json[0]["evidence"][0]["line"], 4);
    assert_eq!(
        count_diagnostics(&report, "line 7: SQL string is built at run time"),
        1
    );
}

#[test]
fn typescript_calls_read_mysql_quoting_and_tagged_templates_on_a_mysql_site() {
    let dir = mysql_site();
    put(
        dir.path(),
        "a/repo.js",
        "const mysql = require('mysql2/promise');\nasync function f(c, id) {\n  await c.execute('UPDATE `items` SET a = ? WHERE id = ?', [1, id]);\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(accesses_of(&report, SERVICE), ["items write @3"]);
    assert_eq!(count_diagnostics(&report, "SQL string"), 0);
}

fn tables_site(dialect_mysql: bool) -> tempfile::TempDir {
    let dir = if dialect_mysql {
        mysql_site()
    } else {
        pg_site(&[])
    };
    put(
        dir.path(),
        "a/V1.sql",
        "create table orders (id int);\ncreate table items (id int);\n",
    );
    dir
}

/// Custom wrapper `wrap(...)` (no known API): counts only when every table is known.
#[test]
fn a_literal_in_a_wrapper_counts_only_when_all_its_tables_are_known_python_ts_js() {
    for (file, text) in [
        (
            "a/r.py",
            "def f():\n    wrap(\"select a from orders join items on 1 = 1\")\n    wrap(\"select a from orders join unknown_t on 1 = 1\")\n",
        ),
        (
            "a/r.ts",
            "export function f() {\n  wrap(\"select a from orders join items on 1 = 1\");\n  wrap(\"select a from orders join unknown_t on 1 = 1\");\n}\n",
        ),
        (
            "a/r.js",
            "function f() {\n  wrap(`select a from orders join items on 1 = 1`);\n  wrap('select a from orders join unknown_t on 1 = 1');\n}\n",
        ),
    ] {
        let dir = tables_site(false);
        put(dir.path(), file, text);
        let report = analyze_services(dir.path()).unwrap();
        assert_eq!(
            accesses_of(&report, SERVICE),
            ["items read @2", "orders read @2"],
            "{file}"
        );
        assert_eq!(count_diagnostics(&report, "SQL string"), 0, "{file}");
    }
}

#[test]
fn the_candidate_cap_needs_a_candidate_that_parsed_with_a_table() {
    let prose = |decl: &str| -> String {
        (0..250)
            .map(|i| {
                format!(
                    "{decl}{i} = {};\n",
                    [
                        "\"update\"",
                        "\"delete\"",
                        "\"select-all\"",
                        "\"insert coin\""
                    ][i % 4]
                )
            })
            .collect()
    };
    for (file, text) in [
        ("a/r.js", prose("const s")),
        ("a/r.py", prose("s").replace(';', "")),
    ] {
        let dir = tables_site(false);
        put(dir.path(), file, &text);
        let report = analyze_services(dir.path()).unwrap();
        assert_eq!(count_diagnostics(&report, "SQL string"), 0, "{file}");
        assert_eq!(count_diagnostics(&report, "limit of 200"), 0, "{file}");
    }
    for (file, text) in [
        (
            "a/r.js",
            (0..250)
                .map(|i| format!("const s{i} = \"select * from orders where id = {i}\";\n"))
                .collect::<String>(),
        ),
        (
            "a/r.py",
            (0..250)
                .map(|i| format!("s{i} = \"select * from orders where id = {i}\"\n"))
                .collect::<String>(),
        ),
    ] {
        let dir = tables_site(false);
        put(dir.path(), file, &text);
        let report = analyze_services(dir.path()).unwrap();
        let json = serde_json::to_value(&report.datastores.accesses).unwrap();
        assert_eq!(json[0]["evidence"].as_array().unwrap().len(), 200, "{file}");
        assert_eq!(count_diagnostics(&report, "limit of 200"), 1, "{file}");
    }
}

/// `junk` strings that start like DML and name no table, then `real` statements over `orders`.
fn junk_then_real(file: &str, junk: usize, real: usize) -> String {
    let words = ["update", "delete", "select-all", "insert coin"];
    let line = |name: String, text: String| {
        if file.ends_with(".py") {
            format!("{name} = \"{text}\"\n")
        } else {
            format!("const {name} = \"{text}\";\n")
        }
    };
    let junk: String = (0..junk)
        .map(|i| line(format!("j{i}"), words[i % 4].into()))
        .collect();
    let real: String = (0..real)
        .map(|i| {
            line(
                format!("r{i}"),
                format!("select id from orders where x = {i}"),
            )
        })
        .collect();
    format!("{junk}{real}")
}

#[test]
fn junk_candidates_never_use_up_the_limit_of_real_ones_nor_drop_them_silently() {
    for file in ["a/r.py", "a/r.js"] {
        let run = |junk: usize, real: usize| {
            let dir = tables_site(false);
            put(dir.path(), file, &junk_then_real(file, junk, real));
            let report = analyze_services(dir.path()).unwrap();
            let json = serde_json::to_value(&report.datastores.accesses).unwrap();
            let evidence = json
                .get(0)
                .map_or(0, |a| a["evidence"].as_array().unwrap().len());
            (
                evidence,
                count_diagnostics(&report, "limit of 200"),
                count_diagnostics(&report, "than can be checked"),
            )
        };
        assert_eq!(run(250, 0), (0, 0, 0), "{file}: junk only");
        assert_eq!(run(200, 60), (60, 0, 0), "{file}: 200 junk + 60 real");
        assert_eq!(run(0, 250), (200, 1, 0), "{file}: 250 real");
        assert_eq!(run(2500, 0), (0, 0, 1), "{file}: 2500 junk");
        assert_eq!(run(2000, 60), (0, 0, 1), "{file}: 2000 junk then real");
    }
}
