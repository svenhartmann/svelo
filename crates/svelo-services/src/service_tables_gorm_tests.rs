// Unit tests of the gorm reader (ticket 13).
use super::gorm::read;

const HEAD: &str = "package m\n\nimport \"gorm.io/gorm\"\n";

/// (mentions as `schema.name@line`, `?` for an unknown name; diagnostics).
fn run_in(file: &str, src: &str) -> (Vec<String>, Vec<String>) {
    let (mut found, mut notes) = (Vec::new(), Vec::new());
    read(file, src, &mut found, &mut notes);
    let found = found
        .iter()
        .map(|m| {
            let schema = m
                .schema
                .as_deref()
                .map(|s| format!("{s}."))
                .unwrap_or_default();
            format!("{schema}{}@{}", m.name.as_deref().unwrap_or("?"), m.line)
        })
        .collect();
    (found, notes.into_iter().map(|(_, n)| n.message).collect())
}

fn run(src: &str) -> (Vec<String>, Vec<String>) {
    run_in("m.go", src)
}

fn model(name: &str) -> String {
    format!("{HEAD}type {name} struct {{\n\tgorm.Model\n}}\n")
}

#[test]
fn gorm_model_gives_the_plural_snake_case_name_on_the_struct_line() {
    assert_eq!(run(&model("OrderItem")).0, ["order_items@4"]);
}

#[test]
fn regular_plurals_s_es_ies_and_their_neighbours() {
    for (go, table) in [
        ("Order", "orders"),
        ("Box", "boxes"),
        ("Class", "classes"),
        ("Branch", "branches"),
        ("Dish", "dishes"),
        ("Category", "categories"),
        ("Day", "days"),
        ("Photo", "photos"),
        ("Page", "pages"),
        ("Staff", "staffs"),
        ("Drive", "drives"),
        ("ProductInformation", "product_informations"),
    ] {
        let (found, notes) = run(&model(go));
        assert_eq!(
            (found, notes),
            ([format!("{table}@4")].into(), vec![]),
            "{go}"
        );
    }
}

#[test]
fn words_beyond_the_regular_rules_are_diagnostics_and_not_guessed() {
    for go in [
        "Person",
        "Woman",
        "Child",
        "Fish",
        "Information",
        "Status",
        "Bus",
        "Quiz",
        "Wolf",
        "Knife",
        "Data",
        "Medium",
        "Index",
        "Matrix",
        "Mouse",
        "Ox",
        "Tomato",
        "Sex",
        "Money",
        "Boy_",
    ] {
        let (found, notes) = run(&model(go));
        assert!(found.is_empty(), "{go}: {found:?}");
        assert_eq!(notes.len(), 1, "{go}");
        assert!(
            notes[0].contains(&format!("`{go}`")) && notes[0].contains("line 4"),
            "{}",
            notes[0]
        );
    }
}

#[test]
fn acronyms_digits_and_lower_case_names_are_diagnostics() {
    for go in [
        "HTTPRequest",
        "OAuth2Token",
        "UserID",
        "AB",
        "orderRow",
        "Order2",
    ] {
        let (found, notes) = run(&model(go));
        assert!(
            found.is_empty() && notes.len() == 1,
            "{go}: {found:?} {notes:?}"
        );
    }
}

#[test]
fn a_gorm_tag_makes_a_model_json_and_db_tags_do_not() {
    let src = format!(
        "{HEAD}type A struct {{\n\tID uint `json:\"id\" gorm:\"primaryKey\"`\n}}\n\ntype B struct {{\n\tID uint `json:\"id\" yaml:\"id\" db:\"id\"`\n}}\n\ntype C struct {{\n\tID uint `xgorm:\"x\"`\n}}\n"
    );
    assert_eq!(run(&src), (vec!["as@4".into()], vec![]));
}

#[test]
fn a_tag_inside_an_anonymous_struct_does_not_make_the_outer_struct_a_model() {
    let src = format!(
        "{HEAD}type Holder struct {{\n\tMeta struct {{\n\t\tNote string `gorm:\"size:10\"`\n\t}}\n}}\n"
    );
    assert_eq!(run(&src), (vec![], vec![]));
}

#[test]
fn gorm_model_through_an_alias_a_pointer_and_a_struct_of_the_file() {
    let src = "package m\n\nimport (\n\tg \"gorm.io/gorm\"\n)\n\ntype Base struct {\n\tg.Model\n}\n\ntype Mid struct {\n\t*Base\n}\n\ntype Tail struct {\n\tMid\n\tName string\n}\n\ntype Other struct {\n\tName string\n}\n";
    assert_eq!(run(src).0, ["bases@7", "mids@11", "tails@15"]);
}

#[test]
fn table_name_literal_wins_with_value_and_pointer_receivers_and_a_schema() {
    let src = format!(
        "{HEAD}type A struct {{\n\tID uint\n}}\n\nfunc (A) TableName() string {{\n\treturn \"audit_log\"\n}}\n\ntype B struct {{\n\tID uint\n}}\n\nfunc (b *B) TableName() string {{\n\treturn `billing.Invoices`\n}}\n"
    );
    assert_eq!(
        run(&src),
        (
            vec!["audit_log@8".into(), "billing.invoices@16".into()],
            vec![]
        )
    );
}

#[test]
fn table_name_that_is_no_single_literal_is_an_unknown_name() {
    let concat = format!(
        "{HEAD}type A struct {{\n\tgorm.Model\n}}\n\nfunc (A) TableName() string {{\n\treturn prefix + \"a\"\n}}\n"
    );
    let branches = format!(
        "{HEAD}type A struct {{\n\tgorm.Model\n}}\n\nfunc (a A) TableName() string {{\n\tif a.Old {{\n\t\treturn \"old\"\n\t}}\n\treturn \"new\"\n}}\n"
    );
    let escaped = format!(
        "{HEAD}type A struct {{\n\tgorm.Model\n}}\n\nfunc (A) TableName() string {{\n\treturn \"a\\\\x\"\n}}\n"
    );
    for src in [concat, branches, escaped] {
        assert_eq!(run(&src), (vec!["?@8".into()], vec![]), "{src}");
    }
}

#[test]
fn table_name_with_another_signature_is_a_diagnostic_for_a_model_and_nothing_else() {
    let model = format!(
        "{HEAD}type A struct {{\n\tgorm.Model\n}}\n\nfunc (A) TableName(n Namer) string {{\n\treturn n.Name()\n}}\n"
    );
    let (found, notes) = run(&model);
    assert!(found.is_empty() && notes.len() == 1, "{found:?} {notes:?}");
    let plain = format!(
        "{HEAD}type A struct {{\n\tID int\n}}\n\nfunc (A) TableName(n Namer) string {{\n\treturn \"a\"\n}}\n\nfunc (A) TableName2() string {{\n\treturn \"b\"\n}}\n"
    );
    assert_eq!(run(&plain), (vec![], vec![]));
}

#[test]
fn a_naming_strategy_in_the_file_makes_default_names_unknown_but_not_table_name() {
    let src = format!(
        "{HEAD}type A struct {{\n\tgorm.Model\n}}\n\ntype B struct {{\n\tgorm.Model\n}}\n\nfunc (B) TableName() string {{\n\treturn \"bee\"\n}}\n\nvar _ = gorm.Config{{NamingStrategy: schema.NamingStrategy{{SingularTable: true}}}}\n"
    );
    let (found, notes) = run(&src);
    assert_eq!(found, ["bee@12"]);
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].contains("NamingStrategy") && notes[0].contains("`A`"),
        "{}",
        notes[0]
    );
}

#[test]
fn grouped_blocks_generics_and_the_house_formatter_form_give_the_declaring_line() {
    let src = format!(
        "{HEAD}type (\n\t// A is one.\n\tA struct {{\n\t\tgorm.Model\n\t}}\n\n\tRepo[T any] struct {{\n\t\tgorm.Model\n\t\titems []T\n\t}}\n\n\tF func() {{\n\t}}\n)\n\ntype Z struct {{ gorm.Model }}\n"
    );
    assert_eq!(run(&src).0, ["as@6", "repos@10", "zs@19"]);
}

#[test]
fn table_calls_with_a_literal_count_wrapped_aliased_and_with_a_schema() {
    let src = format!(
        "{HEAD}func f(db *gorm.DB) {{\n\tdb.\n\t\tTable(\"deleted_users\").\n\t\tFind(nil)\n\tdb.Table(\"sales.Reports r\").Count(nil)\n\tdb.Table(\"users as u\").Count(nil)\n\tdb.Table(`raw`).Count(nil)\n}}\n"
    );
    assert_eq!(
        run(&src).0,
        ["deleted_users@6", "sales.reports@8", "users@9", "raw@10"]
    );
}

#[test]
fn table_calls_with_sql_variables_or_arguments_are_nothing() {
    let src = format!(
        "{HEAD}func f(db *gorm.DB, t string) {{\n\tdb.Table(\"(?) as u\", sub)\n\tdb.Table(\"select * from t\")\n\tdb.Table(\"a b c d\")\n\tdb.Table(\"`x`\")\n\tdb.MyTable(\"y\")\n\tdb.Tables(\"z\")\n\tTable(\"w\")\n}}\n"
    );
    assert_eq!(run(&src), (vec![], vec![]));
}

#[test]
fn lookalikes_give_nothing() {
    let model = "type A struct {\n\tID uint `gorm:\"primaryKey\"`\n}\n\nfunc (A) TableName() string {\n\treturn \"a\"\n}\n\nfunc f(db X) {\n\tdb.Table(\"t\")\n}\n";
    // No GORM import: not derivable from this file (limit).
    assert_eq!(run(&format!("package m\n\n{model}")), (vec![], vec![]));
    // A test file of a GORM package.
    assert_eq!(
        run_in("m_test.go", &format!("{HEAD}{model}")).0,
        Vec::<String>::new()
    );
    // Comments, strings, a TableName on a type that is no struct.
    let src = format!(
        "{HEAD}// type A struct {{ gorm.Model }}\n/* type B struct {{\n\tgorm.Model\n}} */\nvar s = `type C struct {{\n\tgorm.Model\n}}`\nvar t = \"db.Table(\\\"x\\\")\"\n\ntype Names []string\n\nfunc (Names) TableName() string {{\n\treturn \"n\"\n}}\n\nvar _ = struct {{\n\tgorm.Model\n}}{{}}\n"
    );
    assert_eq!(run(&src), (vec![], vec![]));
    // The import itself only in a comment.
    assert_eq!(
        run("package m\n// import \"gorm.io/gorm\"\ntype A struct {\n\tgorm.Model\n}\n"),
        (vec![], vec![])
    );
}

#[test]
fn blank_and_dot_imports_give_no_qualified_gorm_model() {
    for imp in ["_ \"gorm.io/gorm\"", ". \"gorm.io/gorm\""] {
        let src = format!("package m\n\nimport {imp}\n\ntype A struct {{\n\tgorm.Model\n}}\n");
        assert_eq!(run(&src), (vec![], vec![]), "{imp}");
    }
}

#[test]
fn hostile_input_neither_panics_nor_reads_garbage() {
    let cases = [
        format!("{HEAD}type A struct {{\n\tgorm.Model\n"),
        format!("{HEAD}type A struct {{"),
        format!("{HEAD}type ("),
        format!("{HEAD}type A struct {{\n\tID uint `gorm:\"x"),
        format!("{HEAD}func (A) TableName() string {{ return \"x"),
        format!("{HEAD}func ({}", "func (".repeat(100)),
        format!("{HEAD}{}", "{".repeat(100_000)),
        format!("{HEAD}type A struct {}", "{ x struct ".repeat(50_000)),
        format!("{HEAD}// {}", "x".repeat(1 << 20)),
        format!("{HEAD}var s = {}", "`".repeat(1 << 20)),
        format!("{HEAD}db.Table(\"{}\n", "a".repeat(1 << 20)),
    ];
    for src in cases {
        let _ = run(&src);
    }
}

fn many(n: usize) -> String {
    let mut s = String::from(HEAD);
    for i in 0..n {
        s += &format!(
            "type M{i} struct {{\n\tgorm.Model\n\tName string `gorm:\"size:3\"`\n}}\n\nfunc (M{i}) TableName() string {{\n\treturn \"m{i}\"\n}}\n\nfunc f{i}(db *gorm.DB) {{\n\tdb.Table(\"t{i}\")\n}}\n\n"
        );
    }
    s
}

#[test]
fn growth_with_four_times_the_structs_stays_below_eight() {
    let (small, big) = (many(5_000), many(20_000));
    assert!(!run(&small).0.is_empty());
    assert!(!run(&big).0.is_empty());
    let (t_small, t_big) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            run(&small);
        },
        || {
            run(&big);
        },
    );
    let ratio = t_big / t_small.max(1e-6);
    assert!(ratio < 8.0, "ratio {ratio}");
}

/// Ticket 16: forms the reader dropped without a trace.
#[test]
fn a_table_call_with_a_variable_is_an_unknown_name() {
    let src = include_str!("../../../fixtures/sql-followups/16/unread/table_variable.go");
    assert_eq!(run(src), (vec!["?@7".into()], vec![]));
    let concat = format!(
        "{HEAD}func f(db *gorm.DB, t string) {{\n\tdb.Table(t)\n\tdb.Table(\"a\" + t)\n\tdb.Table(\"b\")\n\tdb.Table()\n}}\n"
    );
    assert_eq!(run(&concat).0, ["?@5", "?@6", "b@7"]);
}

#[test]
fn table_name_of_a_type_from_another_file_is_a_diagnostic() {
    let src = include_str!("../../../fixtures/sql-followups/16/unread/tablename_other_file.go");
    let (found, notes) = run(src);
    assert!(found.is_empty(), "{found:?}");
    assert!(
        notes.len() == 1 && notes[0].contains("`Account`"),
        "{notes:?}"
    );
    // A type declared in the file, even a plain one, is not an orphan.
    let own = format!(
        "{HEAD}type Names []string\n\nfunc (Names) TableName() string {{\n\treturn \"n\"\n}}\n"
    );
    assert_eq!(run(&own), (vec![], vec![]));
}

#[test]
fn table_name_with_a_named_result_is_an_unknown_name() {
    let src = include_str!("../../../fixtures/sql-followups/16/unread/tablename_named_result.go");
    assert_eq!(run(src), (vec!["?@11".into()], vec![]));
}

#[test]
fn table_call_on_another_receiver_is_unchanged() {
    let src = include_str!("../../../fixtures/sql-followups/16/lookalike/other_receiver.go");
    assert_eq!(
        run(src),
        (vec!["reports@8".into(), "report_rows@13".into()], vec![])
    );
}
