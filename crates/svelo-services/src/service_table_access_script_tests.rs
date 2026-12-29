//! SQL string literals in Python and TypeScript/JavaScript (ticket 20): literal forms, the
//! SQL APIs and their lookalikes, the import gates, evidence lines, the files of
//! `fixtures/sql-datastores/20`, limits.
use super::access::Accesses;
use super::access_script::read;
use super::service_table_access_tests::summary;
use super::sql_ddl::Dialect;
use std::{fs, path::Path};

type Seen = (Vec<String>, Vec<String>);

fn run_in(file: &str, text: &str, dialect: Dialect) -> Seen {
    let (mut found, mut notes) = (Accesses::default(), Vec::new());
    read(file, text, dialect, &mut found, &mut notes);
    summary(&found, notes)
}

fn run(file: &str, text: &str) -> Seen {
    run_in(file, text, Dialect::Generic)
}

const PY_IMPORT: &str = "import sqlite3\n";
const PG: &str = "import { Pool } from \"pg\";\n";

/// `body` after `import sqlite3`: its first line is line 2.
fn py(body: &str) -> Seen {
    run("m.py", &format!("{PY_IMPORT}{body}\n"))
}

/// `body` after `import { Pool } from "pg"`: its first line is line 2.
fn ts(body: &str) -> Seen {
    run("m.ts", &format!("{PG}{body}\n"))
}

fn fixture_text(path: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/20");
    fs::read_to_string(p.join(path)).unwrap()
}

fn fixture(path: &str) -> Seen {
    run(path, &fixture_text(path))
}

fn quiet(got: Seen, what: &str) {
    assert!(got.0.is_empty() && got.1.is_empty(), "{what}: {got:?}");
}

fn built(notes: &[String]) -> usize {
    notes
        .iter()
        .filter(|n| n.contains("SQL string is built at run time"))
        .count()
}

#[test]
fn python_literal_forms_are_read() {
    let (got, notes) = py(concat!(
        "cur.execute(\"SELECT * FROM a WHERE x = 'q'\")\n",
        "cur.execute('SELECT * FROM b WHERE x = \"q\"')\n",
        "cur.execute('''SELECT *\n    FROM c''')\n",
        "cur.execute(\"\"\"\n    SELECT * FROM d\n\"\"\")\n",
        "cur.execute(r\"SELECT * FROM e WHERE p = 'C:\\x'\")\n",
        "cur.execute(\"SELECT * \" \"FROM f\")\n",
        "cur.execute(f\"SELECT * FROM g WHERE j = '{{}}'\")\n",
        "cur.execute(\"SELECT * FROM h WHERE a = %s AND b = %(name)s AND c = ? AND d = :d AND e = $1\")\n",
    ));
    assert_eq!(
        got,
        [
            "a read @2",
            "b read @3",
            "c read @4",
            "d read @6",
            "e read @9",
            "f read @10",
            "g read @11",
            "h read @12"
        ]
    );
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn python_adjacent_literals_across_lines_are_one_statement_at_the_first_line() {
    let (got, notes) =
        py("cur.execute(\n    \"SELECT a \"\n    \"FROM t \"  # tail\n    'WHERE x = 1'\n)");
    assert_eq!(got, ["t read @3"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn python_run_time_built_strings_in_a_call_are_diagnosed_and_name_no_table() {
    let (got, notes) = py(concat!(
        "cur.execute(f\"SELECT * FROM {t} WHERE x = 1\")\n",
        "cur.execute(\"SELECT * FROM \" + t)\n",
        "cur.execute(\"SELECT * FROM %s\" % t)\n",
        "cur.execute(\"SELECT * FROM {}\".format(t))\n",
        "cur.execute(\"SELECT * FROM t WHERE \" +\n    cond)\n",
    ));
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(built(&notes), 5, "{notes:?}");
    assert_eq!(notes.len(), 5, "{notes:?}");
    assert!(notes[0].starts_with("line 2:"), "{notes:?}");
}

#[test]
fn python_built_strings_outside_an_sql_position_give_nothing() {
    quiet(
        py(concat!(
            "q = f\"SELECT * FROM {t} WHERE x = 1\"\n",
            "r = \"SELECT * FROM \" + t\n",
            "log.info(\"SELECT * FROM %s\" % t)\n",
        )),
        "built",
    );
}

#[test]
fn python_apis_read_the_literal_at_their_call() {
    let sql = "\"SELECT * FROM t\"";
    for (head, call) in [
        ("import sqlite3", format!("c.execute({sql})")),
        ("import sqlite3", format!("c.executemany({sql}, rows)")),
        ("import sqlite3", format!("c.executescript({sql})")),
        ("import psycopg2", format!("cur.execute({sql})")),
        ("import psycopg", format!("cur.execute({sql}, (1,))")),
        ("import pymysql", format!("cur.execute({sql})")),
        ("import MySQLdb", format!("cur.execute({sql})")),
        ("import mysql.connector", format!("cur.execute({sql})")),
        ("import pyodbc", format!("cur.execute({sql})")),
        ("import oracledb", format!("cur.execute({sql})")),
        ("import aiosqlite", format!("await db.execute({sql})")),
        ("import asyncpg", format!("await c.fetch({sql})")),
        ("import asyncpg", format!("await c.fetchrow({sql})")),
        ("import asyncpg", format!("await c.fetchval({sql})")),
        ("import asyncpg", format!("await c.execute({sql})")),
        ("import databases", format!("await db.execute({sql})")),
        (
            "from sqlalchemy import text",
            format!("c.execute(text({sql}))"),
        ),
        (
            "import sqlalchemy as sa",
            format!("c.execute(sa.text({sql}))"),
        ),
        (
            "from sqlalchemy import text",
            format!("c.exec_driver_sql({sql})"),
        ),
        (
            "from django.db import connection",
            format!("connection.cursor().execute({sql})"),
        ),
        (
            "from django.db import models",
            format!("Order.objects.raw({sql})"),
        ),
        ("", format!("Order.objects.annotate(x=RawSQL({sql}, []))")),
        ("", format!("pd.read_sql({sql}, con)")),
        ("", format!("pd.read_sql_query({sql}, con)")),
        ("", format!("pd.read_sql(sql={sql}, con=con)")),
        ("import sqlite3", format!("c.execute(sql={sql})")),
    ] {
        let (got, notes) = run("m.py", &format!("{head}\n{call}\n"));
        assert_eq!(got, ["t read @2"], "{head}: {call}: {notes:?}");
        assert!(notes.is_empty(), "{call}: {notes:?}");
    }
}

#[test]
fn python_generic_names_need_an_import_of_their_family() {
    let call = "c.execute(\"SELECT * FROM t\")\nc.executemany(\"SELECT * FROM t\", [])\nc.fetch(\"SELECT * FROM t\")\nOrder.objects.raw(\"SELECT * FROM t\")\nc.execute(text(\"SELECT * FROM t\"))\n";
    quiet(run("m.py", call), "no import");
    quiet(
        run(
            "m.py",
            &format!(
                "import os\nimport json as j, re\nfrom collections import OrderedDict\n{call}"
            ),
        ),
        "other imports",
    );
    // A comment or a string naming the module is no import.
    quiet(
        run(
            "m.py",
            &format!("# import sqlite3\nx = \"import sqlite3\"\n{call}"),
        ),
        "mentions",
    );
    let (got, _) = run("m.py", &format!("from sqlalchemy import text\n{call}"));
    assert_eq!(got, ["t read @2,3,6"]);
}

#[test]
fn python_lookalikes_give_nothing_and_no_diagnostic() {
    quiet(
        py(concat!(
            "logging.info(\"Select a file from the list\")\n",
            "subprocess.run(\"delete from the cache\", shell=True)\n",
            "executor.submit(\"update the index\")\n",
            "session.execute(select(User).where(User.id == 1))\n",
            "r = re.compile(\"select .* from .*\")\n",
            "x = \"\"\"\nSelect rows from the grid\n\"\"\"\n",
            "def f():\n    \"\"\"Select * from users where id = 1\"\"\"\n",
            "cur.execute(\"my_procedure\")\n",
            "cur.execute(\"CALL refresh_totals()\")\n",
            "cur.execute(\"EXEC dbo.refresh\")\n",
            "cur.executescript(\"my_proc\")\n",
            "cur.exec_driver_sql(\"EXEC dbo.refresh\")\n",
            "pd.read_sql(\"my_table\", con)\n",
        )),
        "lookalikes",
    );
}

#[test]
fn python_a_constant_of_the_file_counts_one_step_when_its_name_is_used_in_a_call() {
    let (got, notes) = py(concat!(
        "Q = \"SELECT * FROM a WHERE x = 1\"\n",
        "R: str = (\n    \"SELECT * FROM b \"\n    \"WHERE x = 1\"\n)\n",
        "UNUSED = \"SELECT * FROM unused WHERE x = 1\"\n",
        "BAD = \"SELECT * FROM \" + name\n",
        "class K:\n    S = \"UPDATE c SET a = 1\"\n",
        "def f(cur):\n    cur.execute(Q)\n    cur.execute(R, (1,))\n    cur.execute(K.S)\n    cur.execute(self.S)\n    cur.execute(BAD)\n",
    ));
    assert_eq!(got, ["a read @2", "b read @4", "c write @10"]);
    assert_eq!(built(&notes), 1, "{notes:?}");
    assert!(notes[0].starts_with("line 8:"), "{notes:?}");
}

#[test]
fn python_a_literal_that_names_only_known_tables_counts_without_an_api() {
    // The known tables come from the service (`finish`); here: candidates are kept, never read.
    let (got, notes) =
        py("run_it(\"SELECT * FROM orders WHERE x = 1\")\nS = \"Select the best from the rest\"");
    assert!(got.is_empty(), "{got:?}");
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn python_not_parsable_text_in_a_call_says_not_read_but_prose_does_not() {
    let (got, notes) = py(
        "cur.execute(\"SELECT FROM WHERE\")\ncur.execute(\"hello world\")\ncur.execute(\"Select the next job to run\")",
    );
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(
        notes[0].contains("SQL string not read") && notes[0].starts_with("line 2:"),
        "{notes:?}"
    );
}

#[test]
fn python_comments_hide_calls() {
    quiet(
        py(
            "# cur.execute(\"SELECT * FROM a\")\nx = 1  # cur.execute(\"SELECT * FROM b\")\ns = \"cur.execute('SELECT * FROM c')\"",
        ),
        "comments",
    );
}

#[test]
fn python_every_unread_fixture_is_one_diagnostic_and_no_access() {
    let mut seen = 0;
    for name in [
        "fstring.py",
        "percent.py",
        "plus.py",
        "format.py",
        "unparsable.py",
    ] {
        let (got, notes) = fixture(&format!("unread/{name}"));
        assert!(got.is_empty(), "{name}: {got:?}");
        assert_eq!(notes.len(), 1, "{name}: {notes:?}");
        assert!(notes[0].starts_with("line 5:"), "{name}: {notes:?}");
        seen += 1;
    }
    assert_eq!(seen, 5);
}

#[test]
fn typescript_literal_forms_are_read() {
    let (got, notes) = ts(concat!(
        "pool.query('SELECT * FROM a WHERE x = \"q\"');\n",
        "pool.query(\"SELECT * FROM b WHERE x = 'q'\");\n",
        "pool.query(`SELECT *\n  FROM c`);\n",
        "pool.query(\"SELECT * FROM d WHERE x = \\\"q\\\"\");\n",
        "pool.query(`SELECT * FROM e WHERE a = $1 AND b = ? AND c = :c`, [1]);\n",
        "pool.query(`SELECT * FROM f WHERE j = '\\${x}'`);\n",
    ));
    assert_eq!(
        got,
        [
            "a read @2",
            "b read @3",
            "c read @4",
            "d read @6",
            "e read @7",
            "f read @8"
        ]
    );
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn typescript_holes_and_concatenation_in_a_call_are_diagnosed() {
    let (got, notes) = ts(concat!(
        "pool.query(`SELECT * FROM ${t} WHERE x = 1`);\n",
        "pool.query(\"SELECT * FROM \" + t);\n",
        "pool.query(`SELECT * FROM t WHERE ` + cond);\n",
        "pool.query(`SELECT * FROM t WHERE id = ${id}`);\n",
    ));
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(built(&notes), 4, "{notes:?}");
    quiet(
        ts(
            "const q = `SELECT * FROM ${t}`;\nconst r = \"SELECT * FROM \" + t;\nconsole.log(`SELECT * FROM ${t}`);",
        ),
        "outside a call",
    );
}

#[test]
fn typescript_tagged_templates_take_value_holes_as_parameters() {
    let head = "import postgres from \"postgres\";\nconst sql = postgres();\n";
    let (got, notes) = run(
        "m.ts",
        &format!(
            "{head}{}",
            concat!(
                "await sql`SELECT * FROM a WHERE id = ${id} AND n IN ${sql(ids)} LIMIT ${n}`;\n",
                "await sql`INSERT INTO b (x, y) VALUES (${x}, ${y})`;\n",
                "await sql`UPDATE c SET x = 1 WHERE id = ${id}`;\n",
                "await sql`SELECT * FROM ${sql(t)} WHERE id = 1`;\n",
                "await sql`SELECT * FROM d_${suffix}`;\n",
                "await sql`SELECT * FROM e WHERE n = '${x}'`;\n",
                "await sql`ORDER BY ${col}`;\n",
                "await sql`count(*)`;\n",
            )
        ),
    );
    assert_eq!(got, ["a read @3", "b write @4", "c write @5"]);
    assert_eq!(built(&notes), 3, "{notes:?}");
    assert!(notes.iter().any(|n| n.starts_with("line 6:")), "{notes:?}");
}

#[test]
fn typescript_prisma_and_vercel_tags_and_unsafe_calls() {
    let (got, notes) = run(
        "m.ts",
        concat!(
            "import { Prisma, PrismaClient } from \"@prisma/client\";\n",
            "const prisma = new PrismaClient();\n",
            "await prisma.$queryRaw`SELECT * FROM a WHERE id = ${id}`;\n",
            "await prisma.$executeRaw`DELETE FROM b WHERE id = ${id}`;\n",
            "await prisma.$queryRawUnsafe(\"SELECT * FROM c\");\n",
            "await prisma.$executeRawUnsafe(\"UPDATE d SET x = 1\");\n",
            "const f = Prisma.sql`SELECT * FROM e WHERE id = ${id}`;\n",
            "await prisma.$queryRawUnsafe(`SELECT * FROM ${t}`);\n",
        ),
    );
    assert_eq!(
        got,
        [
            "a read @3",
            "b write @4",
            "c read @5",
            "d write @6",
            "e read @7"
        ]
    );
    assert_eq!(built(&notes), 1, "{notes:?}");
}

#[test]
fn typescript_apis_read_the_literal_at_their_call() {
    let sql = "\"SELECT * FROM t\"";
    for (head, call) in [
        ("import pg from 'pg';", format!("client.query({sql})")),
        (
            "const { Pool } = require(\"pg\");",
            format!("pool.query({sql}, [])"),
        ),
        (
            "const pg = await import('pg');",
            format!("pool.query({sql})"),
        ),
        (
            "import type { Pool } from \"pg\";",
            format!("pool.query({sql})"),
        ),
        (
            "import mysql from 'mysql2/promise';",
            format!("await c.query({sql})"),
        ),
        (
            "import mysql from 'mysql2';",
            format!("await c.execute({sql}, [1])"),
        ),
        (
            "import Database from 'better-sqlite3';",
            format!("db.prepare({sql})"),
        ),
        (
            "import Database from 'better-sqlite3';",
            format!("db.exec({sql})"),
        ),
        ("import sqlite3 from 'sqlite3';", format!("db.run({sql})")),
        (
            "import sqlite3 from 'sqlite3';",
            format!("db.all({sql}, cb)"),
        ),
        ("import knex from 'knex';", format!("await knex.raw({sql})")),
        (
            "import { DataSource } from 'typeorm';",
            format!("await ds.query({sql})"),
        ),
        (
            "import { DataSource } from 'typeorm';",
            format!("await ds.createQueryRunner().query({sql})"),
        ),
        (
            "import { Sequelize } from 'sequelize';",
            format!("await sequelize.query({sql})"),
        ),
        (
            "import postgres from 'postgres';",
            format!("await sql.unsafe({sql})"),
        ),
        (
            "import { Pool } from 'pg';",
            format!("await pool.query<Row>({sql})"),
        ),
        (
            "import { Pool } from 'pg';",
            format!("await pool?.query({sql})"),
        ),
    ] {
        let (got, notes) = run("m.ts", &format!("{head}\n{call}\n"));
        assert_eq!(got, ["t read @2"], "{head}: {call}: {notes:?}");
        assert!(notes.is_empty(), "{call}: {notes:?}");
    }
}

#[test]
fn typescript_generic_names_need_an_import_of_their_family() {
    let call = "pool.query(\"SELECT * FROM t\");\nc.execute(\"SELECT * FROM t\");\ndb.prepare(\"SELECT * FROM t\");\nknex.raw(\"SELECT * FROM t\");\nds.exec(\"SELECT * FROM t\");\n";
    quiet(run("m.ts", call), "no import");
    quiet(
        run(
            "m.ts",
            &format!("import React from 'react';\nimport {{ pgp }} from 'pg-promise-x';\n{call}"),
        ),
        "other imports",
    );
    quiet(
        run(
            "m.ts",
            &format!("// import pg from 'pg';\nconst s = \"import pg from 'pg'\";\n{call}"),
        ),
        "mentions",
    );
    // `pg` as a prefix of another module is no import of `pg`.
    quiet(
        run("m.ts", &format!("import x from 'pgx';\n{call}")),
        "prefix",
    );
    let (got, _) = run("m.ts", &format!("import pg from 'pg';\n{call}"));
    assert_eq!(got, ["t read @2"]);
}

#[test]
fn typescript_lookalikes_give_nothing_and_no_diagnostic() {
    quiet(
        ts(concat!(
            "fetch(\"/api/select * from users\");\n",
            "console.log(\"Select a file from the list\");\n",
            "document.querySelector(\"select option\");\n",
            "client.query({ query: gql`SELECT * FROM t` });\n",
            "element.execute(\"update the view\");\n",
            "pool.query(\"my_procedure\");\n",
            "pool.query(\"CALL refresh()\");\n",
            "const re = /select \\w+ from/;\n",
            "// pool.query(\"SELECT * FROM a\");\n",
            "/* pool.query(\"SELECT * FROM b\"); */\n",
            "const s = \"pool.query('SELECT * FROM c')\";\n",
            "await pool.query(query_object);\n",
        )),
        "lookalikes",
    );
}

#[test]
fn typescript_a_constant_of_the_file_counts_one_step_when_its_name_is_used_in_a_call() {
    let (got, notes) = ts(concat!(
        "const Q = `SELECT * FROM a WHERE x = 1`;\n",
        "export const R: string =\n  \"SELECT * FROM b WHERE x = 1\";\n",
        "const UNUSED = \"SELECT * FROM unused WHERE x = 1\";\n",
        "class K { static S = 'UPDATE c SET a = 1'; }\n",
        "pool.query(Q); pool.query(R, [1]); pool.query(K.S); pool.query(this.S);\n",
    ));
    assert_eq!(got, ["a read @2", "b read @4", "c write @6"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn typescript_tsx_and_jsx_front_ends_stay_quiet() {
    let page = "import React from 'react';\nexport const A = () => <p>Don't select * from here</p>;\nfetch(\"/api/select\");\nconst s = \"Select * from the menu\";\nclient.query(\"update the cache\");\n";
    quiet(run("A.tsx", page), "tsx");
    quiet(run("A.jsx", page), "jsx");
    let (got, _) = run(
        "db.mjs",
        "import pg from 'pg';\npool.query(\"SELECT * FROM t\");\n",
    );
    assert_eq!(got, ["t read @2"]);
}

#[test]
fn typescript_every_unread_fixture_is_one_diagnostic_and_no_access() {
    for (name, line) in [
        ("hole.ts", 4),
        ("concat.ts", 4),
        ("tagged.ts", 5),
        ("unparsable.ts", 4),
    ] {
        let (got, notes) = fixture(&format!("unread/{name}"));
        assert!(got.is_empty(), "{name}: {got:?}");
        assert_eq!(notes.len(), 1, "{name}: {notes:?}");
        assert!(
            notes[0].starts_with(&format!("line {line}:")),
            "{name}: {notes:?}"
        );
    }
}

#[test]
fn the_realistic_python_file_reads_eight_calls_with_the_imports_and_pins_the_known_limit() {
    let text = fixture_text("py/realistic.py");
    let (got, notes) = run("m.py", &text);
    assert_eq!(
        got,
        [
            "accounts read @20",
            "audit read @22",
            "customers read @9",
            "invoices read @13",
            "items write @11",
            "orders read @5",
            "sessions write @15",
            "stock write @12",
            "users read @20",
        ]
    );
    // The known limit: with the import, a generic name reads its literal when it starts
    // like a statement, whatever the receiver is (`jobs.execute("Select the next job …")`).
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(
        notes.iter().all(|n| n.contains("SQL string not read")),
        "{notes:?}"
    );
    // Without the imports only the distinctive name (`read_sql`) is read.
    let body = text.split_once("# body\n").unwrap().1;
    let (got, notes) = run("m.py", body);
    assert_eq!(got, ["invoices read @9"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn the_realistic_typescript_file_reads_eight_calls_with_the_imports_and_pins_the_known_limit() {
    let text = fixture_text("ts/realistic.ts");
    let (got, notes) = run("m.ts", &text);
    assert_eq!(
        got,
        [
            "accounts read @18",
            "audit read @19",
            "customers read @7",
            "invoices read @20",
            "items write @10",
            "orders read @4",
            "sessions write @17",
            "stock write @16",
            "users read @18",
        ]
    );
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(
        notes.iter().all(|n| n.contains("SQL string not read")),
        "{notes:?}"
    );
    let body = text.split_once("// body\n").unwrap().1;
    quiet(run("m.ts", body), "without imports");
}

#[test]
fn many_unreadable_strings_give_a_bounded_number_of_diagnostics() {
    let body: String = (0..2000)
        .map(|i| format!("cur.execute(\"SELECT * FROM \" + t{i})\n"))
        .collect();
    let (_, notes) = py(&body);
    assert!(notes.len() <= 25, "{}", notes.len());
    assert!(
        notes.last().unwrap().contains("Further SQL strings"),
        "{:?}",
        notes.last()
    );
}

#[test]
fn candidates_per_file_are_capped_with_one_diagnostic() {
    let body: String = (0..500)
        .map(|i| format!("s{i} = \"SELECT * FROM t{i}\"\n"))
        .collect();
    let (_, notes) = py(&body);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("limit of 200"), "{notes:?}");
    let body: String = (0..500)
        .map(|i| format!("const s{i} = \"SELECT * FROM t{i}\";\n"))
        .collect();
    let (_, notes) = ts(&body);
    assert_eq!(notes.len(), 1, "{notes:?}");
}

#[test]
fn huge_literals_return_on_a_small_stack() {
    let wide = format!(
        "SELECT * FROM t WHERE {}",
        vec!["a = 1"; 50_000].join(" AND ")
    );
    let deep = format!("SELECT * FROM t WHERE x = {}1", "1 + ".repeat(50_000));
    let py_text = format!(
        "import sqlite3\ncur.execute(\"\"\"\n{wide}\n\"\"\")\ncur.execute(\"\"\"{deep}\"\"\")\ncur.execute(\"{}\")\n",
        "SELECT * FROM t WHERE a = 1 AND b = 2 \" \"".repeat(3000)
    );
    let ts_text =
        format!("import pg from 'pg';\npool.query(`\n{wide}\n`);\npool.query(`{deep}`);\n");
    for (file, text) in [("m.py", py_text), ("m.ts", ts_text)] {
        let (got, notes) = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || run(file, &text))
            .unwrap()
            .join()
            .unwrap();
        assert!(got.is_empty(), "{file}: {got:?}");
        assert!(notes.len() >= 2, "{file}: {notes:?}");
        assert!(
            notes.iter().all(|n| n.contains("SQL string not read")),
            "{file}: {notes:?}"
        );
    }
}

/// Growth ratio of CPU time (`large / small`) from interleaved calibrated runs.
fn growth_ratio(file: &str, small: &str, large: &str) -> f64 {
    let (s, l) = svelo_test_support::test_clock::fastest_pair(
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
    let py_file = |n: usize| -> String {
        let body: String = (0..n)
            .map(|i| format!("# note {i}\ncur.execute(\"SELECT a, b FROM t{} WHERE id = %s\", (1,))\ns{i} = \"hello\"\nQ{i} = \"\"\"\n    SELECT * FROM u{} WHERE a = 1\n\"\"\"\ncur.execute(Q{i})\nx{i} = f\"{{y}}\" \"z\"\n", i % 50, i % 50))
            .collect();
        format!("import sqlite3\n{body}")
    };
    let ts_file = |n: usize| -> String {
        let body: String = (0..n)
            .map(|i| format!("// note {i}\npool.query(\"SELECT a, b FROM t{} WHERE id = $1\", [1]);\nconst s{i} = 'hello';\nconst Q{i} = `\n  SELECT * FROM u{} WHERE a = 1\n`;\npool.query(Q{i});\nconst x{i} = `a${{y}}b`;\n", i % 50, i % 50))
            .collect();
        format!("import pg from 'pg';\n{body}")
    };
    for (name, make) in [
        ("m.py", &py_file as &dyn Fn(usize) -> String),
        ("m.ts", &ts_file),
    ] {
        let ratio = growth_ratio(name, &make(6000), &make(24_000));
        eprintln!("{name} growth ratio {ratio}");
        assert!(ratio < 8.0, "{name}: ratio {ratio}");
    }
}

#[test]
fn deep_brackets_unterminated_strings_and_one_huge_line_stay_linear() {
    let file = |n: usize| -> String {
        format!(
            "import sqlite3\nx = f({}1{})\ncur.execute(\"SELECT * FROM t\")\ns = '{}\n",
            "(".repeat(n),
            ")".repeat(n),
            "(\"`".repeat(n)
        )
    };
    let ratio = growth_ratio("m.py", &file(100_000), &file(400_000));
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
    let ts_file = |n: usize| -> String {
        format!(
            "import pg from 'pg';\nx = f({}1{});\npool.query(\"SELECT * FROM t\");\nconst s = \"{}",
            "(".repeat(n),
            ")".repeat(n),
            "[{`".repeat(n)
        )
    };
    let ratio = growth_ratio("m.ts", &ts_file(100_000), &ts_file(400_000));
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

#[test]
fn one_long_line_of_literals_grows_linearly_with_the_gate_open_and_closed() {
    let line = |file: &str, head: &str, n: usize| -> String {
        let items = if file.ends_with(".py") {
            "\"\",".repeat(n)
        } else {
            "\"\", ".repeat(n)
        };
        format!("{head}x = [{items}]\n")
    };
    for (file, open, closed) in [
        ("m.py", "import sqlite3\n", ""),
        ("m.ts", "import pg from 'pg';\n", ""),
        ("m.js", "const pg = require('pg');\n", "// bundle\n"),
    ] {
        for (what, head) in [("open", open), ("closed", closed)] {
            let ratio = growth_ratio(file, &line(file, head, 10_000), &line(file, head, 40_000));
            eprintln!("{file} one line {what} ratio {ratio}");
            assert!(ratio < 8.0, "{file} {what}: ratio {ratio}");
        }
    }
}

/// `body` as a Kotlin, Java or C# file through the real readers.
fn jvm(file: &str, text: &str) -> Seen {
    let (mut found, mut notes) = (Accesses::default(), Vec::new());
    if file.ends_with(".cs") {
        super::access_csharp::read(file, text, Dialect::Generic, &mut found, &mut notes);
    } else {
        super::access_jvm::read(file, text, Dialect::Generic, &mut found, &mut notes);
    }
    summary(&found, notes)
}

#[test]
fn a_declaration_with_its_type_on_its_own_line_is_still_a_constant_where_the_language_allows_it() {
    let imp = "import org.springframework.jdbc.core.JdbcTemplate\n";
    let kt = format!(
        "{imp}class R {{\n    private val other:\n        String = \"SELECT * FROM kt_a\"\n    companion object {{ const val C:\n        String = \"SELECT * FROM kt_b\" }}\n    fun f() {{\n        val local:\n            String = \"SELECT * FROM kt_c\"\n        jdbc.queryForList(other); jdbc.queryForList(C); jdbc.queryForList(local)\n    }}\n}}\n"
    );
    assert_eq!(
        jvm("R.kt", &kt).0,
        ["kt_a read @4", "kt_b read @6", "kt_c read @9"]
    );
    let java = "import org.springframework.jdbc.core.JdbcTemplate;\nclass R {\n    private static final String\n        Q = \"SELECT * FROM j_a\";\n    void f() { jdbc.queryForList(Q); }\n}\n";
    assert_eq!(jvm("R.java", java).0, ["j_a read @4"]);
    let cs = "class R {\n    private const string\n        Q = \"SELECT * FROM c_a\";\n    void F() { conn.Query(Q); }\n}\n";
    assert_eq!(jvm("R.cs", cs).0, ["c_a read @3"]);
}

#[test]
fn python_block_colons_are_no_type_annotations_but_annotated_constants_still_count() {
    let (got, notes) = py(concat!(
        "class K:\n    S = \"UPDATE c SET a = 1\"\n",
        "def f(cur):\n    Q = \"SELECT * FROM q\"\n    cur.execute(Q)\n    cur.execute(K.S)\n",
        "T: str = \"SELECT * FROM t\"\n",
        "def g(cur):\n    cur.execute(T)\n",
    ));
    assert_eq!(got, ["c write @3", "q read @5", "t read @8"]);
    assert!(notes.is_empty(), "{notes:?}");
}

/// `n` strings that start like DML and name no table, then `real` statements over `t`.
fn junk_then_real(junk: usize, real: usize) -> String {
    let words = ["update", "delete", "select-all", "insert coin"];
    let junk: String = (0..junk)
        .map(|i| format!("    j{i} = \"{}\"\n", words[i % 4]))
        .collect();
    let real: String = (0..real)
        .map(|i| format!("    r{i} = \"select id from t where x = {i}\"\n"))
        .collect();
    format!("class R {{\n{junk}{real}}}\n")
}

#[test]
fn junk_candidates_do_not_use_up_the_limit_of_real_ones_in_c_and_java() {
    let java = |n: usize, m: usize| {
        let body = junk_then_real(n, m)
            .replace("    j", "    String j")
            .replace("    r", "    String r");
        let body = body.replace("\"\n", "\";\n");
        jvm("R.java", &body)
    };
    let cs = |n: usize, m: usize| {
        let body = junk_then_real(n, m)
            .replace("    j", "    string j")
            .replace("    r", "    string r")
            .replace("\"\n", "\";\n");
        jvm("R.cs", &body)
    };
    for run in [&java as &dyn Fn(usize, usize) -> Seen, &cs] {
        assert!(run(250, 0).1.is_empty(), "junk only");
        assert!(run(200, 60).1.is_empty(), "200 junk + 60 real");
        let notes = run(0, 250).1;
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("limit of 200"), "{notes:?}");
        let notes = run(2500, 0).1;
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("than can be checked"), "{notes:?}");
        let notes = run(2000, 5).1;
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("than can be checked"), "{notes:?}");
    }
}

#[test]
fn the_number_of_parse_attempts_per_file_is_bounded_so_junk_stays_cheap() {
    let file = |n: usize| -> String {
        (0..n)
            .map(|i| format!("s{i} = \"update the {}\"\n", "x ".repeat(2000)))
            .collect()
    };
    let ratio = growth_ratio("m.py", &file(2000), &file(8000));
    eprintln!("attempts ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}
