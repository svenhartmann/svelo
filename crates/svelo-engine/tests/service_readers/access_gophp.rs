// Tests of the access_gophp reader (ticket 20): Go and PHP SQL literals through the public
// API, on a PostgreSQL and a MySQL site (dialect per E10).
use super::support::*;
use svelo_engine::analyze_services;

const SERVICE: &str = "compose.yaml::a";

fn mysql_site() -> tempfile::TempDir {
    sql_site("mysql://u:p@db:3306/shop", "mysql:8", &[])
}

#[test]
fn go_calls_become_accesses_of_the_owning_service_on_postgres() {
    let dir = pg_site(&[]);
    put(
        dir.path(),
        "a/repo.go",
        "package repo\n\nimport \"database/sql\"\n\nfunc F(ctx Ctx, db *sql.DB, t string) {\n\tdb.QueryContext(\n\t\tctx,\n\t\t`SELECT * FROM shop.orders WHERE id = $1`, 1)\n\tdb.Exec(\"DELETE FROM \" + t)\n\tdb.Exec(\"SELECT * FROM `items`\")\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    let json = serde_json::to_value(&report.datastores.accesses).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1, "{json}");
    assert_eq!(json[0]["service"], SERVICE);
    assert_eq!(json[0]["schema"], "shop");
    assert_eq!(json[0]["table"], "orders");
    assert_eq!(json[0]["mode"], "read");
    assert_eq!(json[0]["evidence"][0]["line"], 8);
    assert_eq!(
        count_diagnostics(&report, "line 9: SQL string is built at run time"),
        1
    );
    assert_eq!(
        count_diagnostics(&report, "line 10: SQL string not read"),
        1
    );
}

#[test]
fn go_calls_read_mysql_quoting_on_a_mysql_site_and_known_tables_count_elsewhere() {
    let dir = mysql_site();
    put(dir.path(), "a/V1.sql", "create table orders (id int);\n");
    put(
        dir.path(),
        "a/repo.go",
        "package repo\n\nimport \"database/sql\"\n\nfunc F(db *sql.DB) {\n\tdb.Exec(\"UPDATE `items` SET a = ? WHERE id = ?\", 1, 2)\n\trun(\"select id from orders where x = 1\")\n\trun(\"select id from nothing_known where x = 1\")\n\tmsg := \"Select the best from the rest\"\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        accesses_of(&report, SERVICE),
        ["items write @6", "orders read @7"]
    );
    assert_eq!(count_diagnostics(&report, "SQL string"), 0);
}

#[test]
fn php_calls_become_accesses_of_the_owning_service_on_postgres() {
    let dir = pg_site(&[]);
    put(
        dir.path(),
        "a/Repo.php",
        "<?php\nuse PDO;\n\nclass Repo {\n    function f(PDO $pdo, $t) {\n        $pdo->query(\n            \"SELECT * FROM shop.orders WHERE id = :id\"\n        );\n        $pdo->query(\"DELETE FROM $t\");\n        $pdo->query('SELECT * FROM `items`');\n    }\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    let json = serde_json::to_value(&report.datastores.accesses).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1, "{json}");
    assert_eq!(json[0]["service"], SERVICE);
    assert_eq!(json[0]["schema"], "shop");
    assert_eq!(json[0]["table"], "orders");
    assert_eq!(json[0]["evidence"][0]["line"], 7);
    assert_eq!(
        count_diagnostics(&report, "line 9: SQL string is built at run time"),
        1
    );
    assert_eq!(
        count_diagnostics(&report, "line 10: SQL string not read"),
        1
    );
}

#[test]
fn php_calls_read_mysql_quoting_on_a_mysql_site_and_known_tables_count_elsewhere() {
    let dir = mysql_site();
    put(dir.path(), "a/V1.sql", "create table orders (id int);\n");
    put(
        dir.path(),
        "a/Repo.php",
        "<?php\nfunction f($mysqli) {\n    mysqli_query($mysqli, 'UPDATE `items` SET a = 1');\n    run('select id from orders where x = 1');\n    $m = 'Select the best from the rest';\n}\n",
    );
    let report = analyze_services(dir.path()).unwrap();
    assert_eq!(
        accesses_of(&report, SERVICE),
        ["items write @3", "orders read @4"]
    );
    assert_eq!(count_diagnostics(&report, "SQL string"), 0);
}

#[test]
fn a_literal_in_a_wrapper_counts_only_when_all_its_tables_are_known_go_php() {
    for (file, text) in [
        (
            "a/r.go",
            "package r\n\nfunc F() {\n\twrap(\"select a from orders join items on 1 = 1\")\n\twrap(\"select a from orders join unknown_t on 1 = 1\")\n}\n",
        ),
        (
            "a/r.php",
            "<?php\nfunction f() {\n    wrap('select a from orders join items on 1 = 1');\n    wrap('select a from orders join unknown_t on 1 = 1');\n}\n",
        ),
    ] {
        let dir = pg_site(&[]);
        put(
            dir.path(),
            "a/V1.sql",
            "create table orders (id int);\ncreate table items (id int);\n",
        );
        put(dir.path(), file, text);
        let report = analyze_services(dir.path()).unwrap();
        let line = if file.ends_with(".go") { 4 } else { 3 };
        assert_eq!(
            accesses_of(&report, SERVICE),
            [
                format!("items read @{line}"),
                format!("orders read @{line}")
            ],
            "{file}"
        );
        assert_eq!(count_diagnostics(&report, "SQL string"), 0, "{file}");
    }
}

#[test]
fn the_candidate_cap_needs_a_candidate_that_parsed_with_a_table_go_php() {
    let words = [
        "\"update\"",
        "\"delete\"",
        "\"select-all\"",
        "\"insert coin\"",
    ];
    for (file, text) in [
        (
            "a/r.go",
            (0..250)
                .map(|i| format!("var s{i} = {}\n", words[i % 4]))
                .collect::<String>(),
        ),
        (
            "a/r.php",
            (0..250)
                .map(|i| format!("$s{i} = {};\n", words[i % 4]))
                .collect::<String>(),
        ),
    ] {
        let dir = pg_site(&[]);
        put(dir.path(), "a/V1.sql", "create table orders (id int);\n");
        put(
            dir.path(),
            file,
            &format!(
                "{}{text}",
                if file.ends_with("go") {
                    "package r\n"
                } else {
                    "<?php\n"
                }
            ),
        );
        let report = analyze_services(dir.path()).unwrap();
        assert_eq!(count_diagnostics(&report, "SQL string"), 0, "{file}");
        assert_eq!(count_diagnostics(&report, "limit of 200"), 0, "{file}");
    }
    for (file, text) in [
        (
            "a/r.go",
            format!(
                "package r\n{}",
                (0..250)
                    .map(|i| format!("var s{i} = \"select * from orders where id = {i}\"\n"))
                    .collect::<String>()
            ),
        ),
        (
            "a/r.php",
            format!(
                "<?php\n{}",
                (0..250)
                    .map(|i| format!("$s{i} = 'select * from orders where id = {i}';\n"))
                    .collect::<String>()
            ),
        ),
    ] {
        let dir = pg_site(&[]);
        put(dir.path(), "a/V1.sql", "create table orders (id int);\n");
        put(dir.path(), file, &text);
        let report = analyze_services(dir.path()).unwrap();
        let json = serde_json::to_value(&report.datastores.accesses).unwrap();
        assert_eq!(json[0]["evidence"].as_array().unwrap().len(), 200, "{file}");
        assert_eq!(count_diagnostics(&report, "limit of 200"), 1, "{file}");
    }
}

#[test]
fn junk_candidates_never_use_up_the_limit_of_real_ones_nor_drop_them_silently_go_php() {
    let words = ["update", "delete", "select-all", "insert coin"];
    for file in ["a/r.go", "a/r.php"] {
        let line = |name: String, text: String| {
            if file.ends_with(".go") {
                format!("var {name} = \"{text}\"\n")
            } else {
                format!("${name} = '{text}';\n")
            }
        };
        let run = |junk: usize, real: usize| {
            let head = if file.ends_with(".go") {
                "package r\n"
            } else {
                "<?php\n"
            };
            let body: String = (0..junk)
                .map(|i| line(format!("j{i}"), words[i % 4].into()))
                .chain((0..real).map(|i| {
                    line(
                        format!("r{i}"),
                        format!("select id from orders where x = {i}"),
                    )
                }))
                .collect();
            let dir = pg_site(&[]);
            put(dir.path(), "a/V1.sql", "create table orders (id int);\n");
            put(dir.path(), file, &format!("{head}{body}"));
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
