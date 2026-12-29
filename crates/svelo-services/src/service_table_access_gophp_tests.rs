//! SQL string literals in Go and PHP (ticket 20): literal forms, the SQL APIs and their
//! lookalikes, the import gates, evidence lines, the files of `fixtures/sql-datastores/20`,
//! limits.
use super::access::Accesses;
use super::access_gophp::read;
use super::service_table_access_tests::summary;
use super::sql_ddl::Dialect;
use std::{fs, path::Path};

type Seen = (Vec<String>, Vec<String>);

fn run(file: &str, text: &str) -> Seen {
    let (mut found, mut notes) = (Accesses::default(), Vec::new());
    read(file, text, Dialect::Generic, &mut found, &mut notes);
    summary(&found, notes)
}

const GO_HEAD: &str = "package r\n\nimport \"database/sql\"\n\n";
const PHP_HEAD: &str = "<?php\nuse PDO;\n";

/// `body` in a Go function of a file that imports `database/sql`; its first line is line 6.
fn go(body: &str) -> Seen {
    run("r.go", &format!("{GO_HEAD}func f() {{\n{body}\n}}\n"))
}

/// `body` after `use PDO;`: its first line is line 3.
fn php(body: &str) -> Seen {
    run("r.php", &format!("{PHP_HEAD}{body}\n"))
}

fn fixture_text(path: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/20");
    fs::read_to_string(p.join(path)).unwrap()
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
fn go_literal_forms_are_read() {
    let (got, notes) = go(concat!(
        "db.Query(\"SELECT * FROM a WHERE x = 'q'\")\n",
        "db.Query(`SELECT *\n  FROM b WHERE x = \"q\"`)\n",
        "db.Query(\"SELECT * FROM c WHERE x = \\\"q\\\"\")\n",
        "db.Query(\"SELECT * FROM d WHERE a = $1 AND b = ? AND c = :c AND e = @e\", 1)\n",
        "db.Query(`C:\\temp`)\n",
        "db.Query(\"SELECT * FROM e\\n WHERE 1 = 1\")\n",
    ));
    assert_eq!(
        got,
        [
            "a read @6",
            "b read @7",
            "c read @9",
            "d read @10",
            "e read @12"
        ]
    );
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn go_run_time_built_strings_in_a_call_are_diagnosed_and_name_no_table() {
    let (got, notes) = go(concat!(
        "db.Query(fmt.Sprintf(\"SELECT * FROM %s WHERE id = 1\", t))\n",
        "db.Query(\"SELECT * FROM \" + t)\n",
        "db.Exec(\"UPDATE t SET a = 1 WHERE \" +\n  cond)\n",
        "db.QueryContext(ctx, fmt.Sprintf(\"SELECT * FROM %s\", t))\n",
    ));
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(built(&notes), 4, "{notes:?}");
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(notes[0].starts_with("line 6:"), "{notes:?}");
    quiet(
        go(
            "q := \"SELECT * FROM \" + t\nr := fmt.Sprintf(\"SELECT * FROM %s\", t)\nlog.Printf(\"delete from %s\", x)",
        ),
        "outside a call",
    );
}

#[test]
fn go_apis_read_the_literal_at_their_call_in_any_argument_position() {
    let sql = "\"SELECT * FROM t\"";
    for (import, call) in [
        ("database/sql", format!("db.Query({sql})")),
        ("database/sql", format!("db.QueryContext(ctx, {sql}, 1)")),
        ("database/sql", format!("db.QueryRow({sql})")),
        ("database/sql", format!("db.QueryRowContext(ctx, {sql})")),
        ("database/sql", format!("db.Exec({sql})")),
        ("database/sql", format!("db.ExecContext(ctx, {sql})")),
        ("database/sql", format!("tx.Prepare({sql})")),
        ("database/sql", format!("tx.PrepareContext(ctx, {sql})")),
        ("github.com/jmoiron/sqlx", format!("db.Get(&u, {sql}, 1)")),
        ("github.com/jmoiron/sqlx", format!("db.Select(&us, {sql})")),
        (
            "github.com/jmoiron/sqlx",
            format!("db.GetContext(ctx, &u, {sql}, 1)"),
        ),
        (
            "github.com/jmoiron/sqlx",
            format!("db.SelectContext(ctx, &us, {sql})"),
        ),
        ("github.com/jmoiron/sqlx", format!("db.NamedExec({sql}, u)")),
        (
            "github.com/jmoiron/sqlx",
            format!("db.NamedQuery({sql}, u)"),
        ),
        ("github.com/jmoiron/sqlx", format!("db.MustExec({sql})")),
        ("github.com/jmoiron/sqlx", format!("db.Queryx({sql})")),
        ("github.com/jackc/pgx/v5", format!("conn.Query(ctx, {sql})")),
        (
            "github.com/jackc/pgx/v5",
            format!("conn.Exec(ctx, {sql}, 1)"),
        ),
        (
            "github.com/jackc/pgx/v5",
            format!("conn.QueryRow(ctx, {sql})"),
        ),
        ("gorm.io/gorm", format!("db.Raw({sql}, 1)")),
        ("gorm.io/gorm", format!("db.Exec({sql})")),
    ] {
        let text = format!(
            "package r\n\nimport (\n\t\"fmt\"\n\t\"{import}\"\n)\n\nfunc f() {{\n{call}\n}}\n"
        );
        let (got, notes) = run("r.go", &text);
        assert_eq!(got, ["t read @9"], "{import}: {call}: {notes:?}");
        assert!(notes.is_empty(), "{call}: {notes:?}");
    }
}

#[test]
fn go_import_forms_are_all_evidence() {
    let call = "func f() { db.Query(\"SELECT * FROM t\") }\n";
    for head in [
        "import \"database/sql\"",
        "import (\n\t\"fmt\"\n\t\"database/sql\"\n)",
        "import (\n\tsq \"database/sql\"\n)",
        "import (\n\t. \"database/sql\"\n)",
        "import (\n\t_ \"database/sql\"\n)",
        "import (\n\t\"github.com/jmoiron/sqlx\"\n)",
    ] {
        let (got, notes) = run("r.go", &format!("package r\n\n{head}\n\n{call}"));
        assert_eq!(
            got,
            ["t read @{}".replace("{}", &(head.lines().count() + 4).to_string())],
            "{head}: {notes:?}"
        );
    }
    quiet(
        run(
            "r.go",
            &format!("package r\n\nimport \"fmt\"\n// import \"database/sql\"\n{call}"),
        ),
        "other import",
    );
    quiet(run("r.go", &format!("package r\n\n{call}")), "no import");
}

#[test]
fn go_generic_names_need_an_import_of_their_family() {
    let call = "func f() {\n db.Query(\"SELECT * FROM t\")\n db.Get(&u, \"SELECT * FROM t\")\n db.Raw(\"SELECT * FROM t\")\n}\n";
    let with = |import: &str| run("r.go", &format!("package r\n\nimport \"{import}\"\n{call}"));
    assert_eq!(with("database/sql").0, ["t read @5"]);
    assert_eq!(with("github.com/jmoiron/sqlx").0, ["t read @5,6"]);
    assert_eq!(with("gorm.io/gorm").0, ["t read @7"]);
    quiet(with("net/http"), "other");
}

#[test]
fn go_lookalikes_give_nothing_and_no_diagnostic() {
    quiet(
        go(concat!(
            "http.Get(\"https://example.org/select * from t\")\n",
            "exec.Command(\"select\")\n",
            "log.Printf(\"delete from %s\", x)\n",
            "strings.Contains(s, \"select \")\n",
            "flag.String(\"select\", \"\", \"select the column\")\n",
            "db.Query(\"my_procedure\")\n",
            "db.Exec(\"CALL refresh()\")\n",
            "db.NamedExec(\"my_procedure\", u)\n",
            "// db.Query(\"SELECT * FROM a\")\n",
            "/* db.Query(\"SELECT * FROM b\") */\n",
            "s := \"db.Query(\\\"SELECT * FROM c\\\")\"\n",
            "r := 'x'\n",
        )),
        "lookalikes",
    );
}

#[test]
fn go_constants_and_variables_count_one_step_when_used_in_a_call() {
    let (got, notes) = run(
        "r.go",
        &format!(
            "{GO_HEAD}{}",
            concat!(
                "const (\n\tA = \"SELECT * FROM a\"\n\tB string = `UPDATE b SET x = 1`\n)\n",
                "var unused = \"SELECT * FROM unused\"\n",
                "func f() {\n\tc := \"DELETE FROM c WHERE id = 1\"\n\tdb.Query(A)\n\tdb.ExecContext(ctx, B)\n\tdb.Exec(c)\n\tdb.Exec(pkg.A)\n}\n",
            )
        ),
    );
    assert_eq!(got, ["a read @6", "b write @7", "c write @11"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn go_every_unread_fixture_is_one_diagnostic_and_no_access() {
    for name in ["fprintf.go", "plus.go", "unparsable.go"] {
        let (got, notes) = run(name, &fixture_text(&format!("unread/{name}")));
        assert!(got.is_empty(), "{name}: {got:?}");
        assert_eq!(notes.len(), 1, "{name}: {notes:?}");
        assert!(notes[0].starts_with("line 6:"), "{name}: {notes:?}");
    }
}

#[test]
fn php_literal_forms_are_read() {
    let (got, notes) = php(concat!(
        "$pdo->query('SELECT * FROM a WHERE x = \"q\"');\n",
        "$pdo->query(\"SELECT * FROM b WHERE x = 'q'\");\n",
        "$pdo->query(\"SELECT *\n FROM c WHERE a = :a AND b = ? AND c = \\$1\");\n",
        "$pdo->query(<<<SQL\n    SELECT * FROM d WHERE x = 'q'\n    SQL);\n",
        "$pdo->query(<<<'SQL'\n    SELECT * FROM e WHERE x = '$notAVariable'\n    SQL);\n",
        "$pdo->query(<<<\"SQL\"\n    SELECT * FROM f\n    SQL);\n",
        "$pdo->query('SELECT * FROM g WHERE n = \\'x\\'');\n",
        "$pdo->query(\"SELECT * FROM h WHERE c = '5$'\");\n",
    ));
    assert_eq!(
        got,
        [
            "a read @3",
            "b read @4",
            "c read @5",
            "d read @7",
            "e read @10",
            "f read @13",
            "g read @16",
            "h read @17"
        ]
    );
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn php_interpolation_concatenation_and_sprintf_in_a_call_are_diagnosed() {
    let (got, notes) = php(concat!(
        "$pdo->query(\"SELECT * FROM $t WHERE x = 1\");\n",
        "$pdo->query(\"SELECT * FROM {$t} WHERE x = 1\");\n",
        "$pdo->query(\"SELECT * FROM ${t} WHERE x = 1\");\n",
        "$pdo->query('SELECT * FROM ' . $t);\n",
        "$pdo->query(sprintf('SELECT * FROM %s', $t));\n",
        "$pdo->query(<<<SQL\n    SELECT * FROM {$t}\n    SQL);\n",
    ));
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(built(&notes), 6, "{notes:?}");
    assert_eq!(notes.len(), 6, "{notes:?}");
    quiet(
        php(
            "$q = \"SELECT * FROM $t\";\n$r = 'SELECT * FROM ' . $t;\necho sprintf('SELECT * FROM %s', $t);",
        ),
        "outside a call",
    );
}

#[test]
fn php_apis_read_the_literal_at_their_call() {
    let sql = "\"SELECT * FROM t\"";
    for (head, call) in [
        ("use PDO;", format!("$pdo->query({sql})")),
        ("use PDO;", format!("$pdo->prepare({sql})")),
        ("use PDO;", format!("$pdo->exec({sql})")),
        ("use PDO;", format!("$this->db->query({sql})")),
        ("$m = new mysqli();", format!("$m->query({sql})")),
        ("$m = new mysqli();", format!("$m->prepare({sql})")),
        ("$m = new mysqli();", format!("$m->real_query({sql})")),
        ("", format!("$m->multi_query({sql})")),
        ("", format!("mysqli_query($link, {sql})")),
        ("", format!("mysqli_real_query($link, {sql})")),
        ("", format!("mysqli_prepare($link, {sql})")),
        ("", format!("pg_query($conn, {sql})")),
        ("", format!("pg_query({sql})")),
        ("", format!("pg_query_params($conn, {sql}, [1])")),
        ("", format!("pg_prepare($conn, 'name', {sql})")),
        ("", format!("$conn->executeQuery({sql}, [1])")),
        ("", format!("$conn->executeStatement({sql})")),
        ("", format!("$conn->fetchAllAssociative({sql})")),
        ("", format!("$conn->fetchAssociative({sql})")),
        ("", format!("$conn->fetchOne({sql})")),
        ("", format!("$em->createNativeQuery({sql}, $rsm)")),
        (
            "use Illuminate\\Support\\Facades\\DB;",
            format!("DB::select({sql}, [1])"),
        ),
        (
            "use Illuminate\\Support\\Facades\\DB;",
            format!("DB::insert({sql})"),
        ),
        (
            "use Illuminate\\Support\\Facades\\DB;",
            format!("DB::update({sql})"),
        ),
        (
            "use Illuminate\\Support\\Facades\\DB;",
            format!("DB::delete({sql})"),
        ),
        (
            "use Illuminate\\Support\\Facades\\DB;",
            format!("DB::statement({sql})"),
        ),
        (
            "use Illuminate\\Support\\Facades\\DB;",
            format!("DB::unprepared({sql})"),
        ),
        (
            "use Illuminate\\Support\\Facades\\DB;",
            format!("DB::raw({sql})"),
        ),
        ("", format!("\\DB::select({sql})")),
        ("global $wpdb;", format!("$wpdb->query({sql})")),
        ("global $wpdb;", format!("$wpdb->prepare({sql}, 1)")),
        ("", format!("$wpdb->get_results({sql})")),
        ("", format!("$wpdb->get_row({sql})")),
        ("", format!("$wpdb->get_var({sql})")),
    ] {
        let (got, notes) = run("r.php", &format!("<?php\n{head}\n{call};\n"));
        assert_eq!(got, ["t read @3"], "{head}: {call}: {notes:?}");
        assert!(notes.is_empty(), "{call}: {notes:?}");
    }
}

#[test]
fn php_dql_is_not_sql() {
    quiet(
        run(
            "r.php",
            "<?php\n$em->createQuery(\"SELECT o FROM App\\\\Order o\");\n$em->createQuery('SELECT * FROM t');\n",
        ),
        "dql",
    );
}

#[test]
fn php_generic_names_need_their_marker_in_the_file() {
    let call = "$x->query(\"SELECT * FROM t\");\n$x->prepare(\"SELECT * FROM t\");\nDB::select(\"SELECT * FROM t\");\n";
    quiet(run("r.php", &format!("<?php\n{call}")), "no marker");
    quiet(
        run(
            "r.php",
            &format!("<?php\n// use PDO;\n$s = 'PDO wpdb mysqli';\n{call}"),
        ),
        "mentions",
    );
    assert_eq!(
        run("r.php", &format!("<?php\nuse PDO;\n{call}")).0,
        ["t read @3,4"]
    );
    assert_eq!(
        run(
            "r.php",
            &format!("<?php\nuse Illuminate\\Support\\Facades\\DB;\n{call}")
        )
        .0,
        ["t read @5"]
    );
}

#[test]
fn php_lookalikes_give_nothing_and_no_diagnostic() {
    quiet(
        php(concat!(
            "Log::info(\"Delete from the cache\");\n",
            "$page = $request->query(\"page\");\n",
            "$u = http_build_query(['a' => 'select']);\n",
            "$cache->delete(\"key\");\n",
            "$pdo->query('my_procedure');\n",
            "$pdo->exec('CALL refresh()');\n",
            "// $pdo->query('SELECT * FROM a');\n",
            "# $pdo->query('SELECT * FROM b');\n",
            "/* $pdo->query('SELECT * FROM c'); */\n",
            "$s = '$pdo->query(\"SELECT * FROM d\")';\n",
            "$pdo->query($sql);\n",
        )),
        "lookalikes",
    );
}

#[test]
fn php_constants_and_variables_count_one_step_when_used_in_a_call() {
    let (got, notes) = php(concat!(
        "class R {\n    const A = 'SELECT * FROM a';\n    private $b = \"UPDATE b SET x = 1\";\n",
        "    const UNUSED = 'SELECT * FROM unused';\n",
        "    function f($pdo) {\n        $c = <<<SQL\n            DELETE FROM c\n            SQL;\n",
        "        $pdo->query(self::A);\n        $pdo->exec($this->b);\n        $pdo->exec($c);\n        mysqli_query($link, $c);\n    }\n}\n",
    ));
    assert_eq!(got, ["a read @4", "b write @5", "c write @8"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn php_every_unread_fixture_is_one_diagnostic_and_no_access() {
    for name in [
        "interpolated.php",
        "concat.php",
        "sprintf.php",
        "heredoc.php",
        "unparsable.php",
    ] {
        let (got, notes) = run(name, &fixture_text(&format!("unread/{name}")));
        assert!(got.is_empty(), "{name}: {got:?}");
        assert_eq!(notes.len(), 1, "{name}: {notes:?}");
        assert!(notes[0].starts_with("line 5:"), "{name}: {notes:?}");
    }
}

fn realistic(file: &str, expect: &[&str]) {
    let text = fixture_text(file);
    let (got, notes) = run(file, &text);
    assert_eq!(got, expect, "{file}");
    // The known limit: with the import, a generic name reads its literal when it starts
    // like a statement, whatever the receiver is (`jobs.Exec("Update the dashboard")`).
    assert_eq!(notes.len(), 4, "{file}: {notes:?}");
    assert!(
        notes.iter().all(|n| n.contains("SQL string not read")),
        "{file}: {notes:?}"
    );
    let body = text.split_once("// body\n").unwrap().1;
    quiet(run(file, body), "without imports");
}

#[test]
fn the_realistic_go_file_reads_eight_calls_with_the_import_and_pins_the_known_limit() {
    realistic(
        "go/realistic.go",
        &[
            "accounts read @19",
            "audit read @21",
            "customers read @12",
            "invoices read @23",
            "items write @14",
            "orders read @9",
            "sessions write @18",
            "stock read @15",
            "users read @19",
        ],
    );
}

#[test]
fn the_realistic_php_file_reads_eight_calls_with_the_marker_and_pins_the_known_limit() {
    realistic(
        "php/realistic.php",
        &[
            "accounts read @18",
            "audit read @20",
            "customers read @11",
            "invoices read @22",
            "items write @13",
            "orders read @7",
            "sessions write @17",
            "stock read @14",
            "users read @18",
        ],
    );
}

#[test]
fn many_unreadable_strings_give_a_bounded_number_of_diagnostics() {
    let (_, notes) = go(&(0..2000)
        .map(|i| format!("db.Query(\"SELECT * FROM \" + t{i})\n"))
        .collect::<String>());
    assert!(
        notes.len() <= 25 && notes.last().unwrap().contains("Further SQL strings"),
        "{notes:?}"
    );
    let (_, notes) = php(&(0..2000)
        .map(|i| format!("$pdo->query('SELECT * FROM ' . $t{i});\n"))
        .collect::<String>());
    assert!(
        notes.len() <= 25 && notes.last().unwrap().contains("Further SQL strings"),
        "{notes:?}"
    );
}

#[test]
fn candidates_per_file_are_capped_with_one_diagnostic() {
    let (_, notes) = go(&(0..500)
        .map(|i| format!("s{i} := \"SELECT * FROM t{i}\"\n"))
        .collect::<String>());
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("limit of 200"), "{notes:?}");
    let (_, notes) = php(&(0..500)
        .map(|i| format!("$s{i} = 'SELECT * FROM t{i}';\n"))
        .collect::<String>());
    assert_eq!(notes.len(), 1, "{notes:?}");
}

#[test]
fn huge_literals_return_on_a_small_stack() {
    let wide = format!(
        "SELECT * FROM t WHERE {}",
        vec!["a = 1"; 50_000].join(" AND ")
    );
    let deep = format!("SELECT * FROM t WHERE x = {}1", "1 + ".repeat(50_000));
    let go_text =
        format!("{GO_HEAD}func f() {{\n db.Query(`\n{wide}\n`)\n db.Query(`{deep}`)\n}}\n");
    let php_text = format!("{PHP_HEAD}$pdo->query(<<<SQL\n{wide}\nSQL);\n$pdo->query('{deep}');\n");
    for (file, text) in [("r.go", go_text), ("r.php", php_text)] {
        let (got, notes) = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || run(file, &text))
            .unwrap()
            .join()
            .unwrap();
        assert!(got.is_empty(), "{file}: {got:?}");
        assert_eq!(notes.len(), 2, "{file}: {notes:?}");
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
    let go_file = |n: usize| -> String {
        let body: String = (0..n)
            .map(|i| format!("// note {i}\nfunc f{i}() {{\n\tdb.Query(\"SELECT a, b FROM t{} WHERE id = $1\", 1)\n\ts{i} := \"hello\"\n\tq{i} := `\n\t\tSELECT * FROM u{} WHERE a = 1`\n\tdb.Exec(q{i})\n}}\n", i % 50, i % 50))
            .collect();
        format!("{GO_HEAD}{body}")
    };
    let php_file = |n: usize| -> String {
        let body: String = (0..n)
            .map(|i| format!("// note {i}\n$pdo->query(\"SELECT a, b FROM t{} WHERE id = ?\");\n$s{i} = 'hello';\n$q{i} = <<<SQL\n  SELECT * FROM u{} WHERE a = 1\n  SQL;\n$pdo->exec($q{i});\n", i % 50, i % 50))
            .collect();
        format!("{PHP_HEAD}{body}")
    };
    for (name, make) in [
        ("r.go", &go_file as &dyn Fn(usize) -> String),
        ("r.php", &php_file),
    ] {
        let ratio = growth_ratio(name, &make(6000), &make(24_000));
        eprintln!("{name} growth ratio {ratio}");
        assert!(ratio < 8.0, "{name}: ratio {ratio}");
    }
}

#[test]
fn deep_brackets_unterminated_strings_and_one_huge_line_stay_linear() {
    let go_file = |n: usize| -> String {
        format!(
            "{GO_HEAD}func f() {{ x(({}1{}))\n db.Query(\"SELECT * FROM t\")\n s := `{}\n",
            "(".repeat(n),
            ")".repeat(n),
            "(\"'".repeat(n)
        )
    };
    let php_file = |n: usize| -> String {
        format!(
            "{PHP_HEAD}$x = f({}1{});\n$pdo->query('SELECT * FROM t');\n$s = <<<{}\n",
            "(".repeat(n),
            ")".repeat(n),
            "-> :: $".repeat(n)
        )
    };
    for (name, make) in [
        ("r.go", &go_file as &dyn Fn(usize) -> String),
        ("r.php", &php_file),
    ] {
        let ratio = growth_ratio(name, &make(100_000), &make(400_000));
        eprintln!("{name} growth ratio {ratio}");
        assert!(ratio < 8.0, "{name}: ratio {ratio}");
    }
}

#[test]
fn one_long_line_of_literals_grows_linearly_with_the_gate_open_and_closed() {
    let go = |head: &str, n: usize| {
        format!(
            "package r\n{head}var x = []string{{{}}}\n",
            "\"\", ".repeat(n)
        )
    };
    let php = |head: &str, n: usize| format!("<?php\n{head}$x = [{}];\n", "'', ".repeat(n));
    for (file, what, make) in [
        (
            "r.go",
            "open",
            Box::new(|n| go("import \"database/sql\"\n", n)) as Box<dyn Fn(usize) -> String>,
        ),
        ("r.go", "closed", Box::new(|n| go("", n))),
        ("r.php", "open", Box::new(|n| php("use PDO;\n", n))),
        ("r.php", "closed", Box::new(|n| php("", n))),
    ] {
        let ratio = growth_ratio(file, &make(10_000), &make(40_000));
        eprintln!("{file} one line {what} ratio {ratio}");
        assert!(ratio < 8.0, "{file} {what}: ratio {ratio}");
    }
}

#[test]
fn go_raw_string_ending_in_a_backslash_does_not_swallow_later_code() {
    let q = "db.Query(\"SELECT id FROM orders\")";
    for (what, lead) in [
        ("raw backslash end", "x := `C:\\`"),
        ("raw double backslash", "x := `C:\\\\dir`"),
        ("multi-line raw with quote", "x := `a \"\n b\\`"),
        ("rune quote", "r := '\\''; s := \"a\\\"b\""),
        ("backtick rune", "r := '`'; s := \"a\""),
    ] {
        let (got, notes) = go(&format!("{lead}\n{q}"));
        let line = 7 + lead.matches('\n').count();
        assert_eq!(got, [format!("orders read @{line}")], "{what}: {notes:?}");
        assert!(notes.is_empty(), "{what}: {notes:?}");
    }
    let (got, _) = go(&format!("x := `C:\\`; {q}"));
    assert_eq!(got, ["orders read @6"], "same line");
}
