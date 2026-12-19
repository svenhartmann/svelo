//! Which string literals are SQL positions (ADR 0012, ticket 18 round 2): the name position
//! of a known SQL API, or a constant of the same file used there; prose elsewhere is nothing.
use super::service_table_access_tests::{api, cs};

const SQL: &str = "SELECT * FROM orders WHERE id = 1";

/// The sentences of the review (UI strings that start like SQL) and more of the kind.
const PROSE: [&str; 30] = [
    "Select all items from the cart, then continue",
    "Select * from the menu",
    "Delete from history, then refresh",
    "Select a date from the calendar (required)",
    "Select your country from the list, please",
    "Update failed: value = 3",
    "Insert into the slot (see manual)",
    "Delete from server: id=5",
    "Select files from disk (max. 10)",
    "Update settings: theme=dark",
    "Select a file from the list",
    "Update available",
    "Delete from cart?",
    "insert into the slot",
    "select all",
    "Select one of the options below, or press Esc",
    "Update the record where it applies",
    "Delete from the list, set it up again",
    "Insert into the document: pick a, b or c",
    "Select (optional)",
    "Update = Save",
    "SELECT ALL ITEMS FROM THE CART",
    "UPDATE AVAILABLE, RESTART",
    "Delete from the database * is not undoable",
    "Select from the dropdown",
    "Update from server, please wait",
    "Insert into table: not supported",
    "Merge into one file, then save",
    "With love, the team",
    "Select item, order or customer from the list",
];

#[test]
fn prose_in_non_sql_calls_and_assignments_is_nothing_and_no_diagnostic() {
    let contexts = [
        "logger.LogInformation(\"{}\");",
        "MessageBox.Show(\"{}\");",
        "throw new InvalidOperationException(\"{}\");",
        "label.Text = \"{}\";",
        "var msg = \"{}\";",
        "Console.WriteLine(\"{}\");",
        "ModelState.AddModelError(\"x\", \"{}\");",
        "var t = Resources.Get(\"{}\");",
        "button.Content = $\"{}\";",
    ];
    for prose in PROSE {
        for c in contexts {
            let (got, notes) = cs(&format!("    {}", c.replace("{}", prose)));
            assert!(
                got.is_empty() && notes.is_empty(),
                "{c} {prose}: {got:?} {notes:?}"
            );
        }
    }
}

#[test]
fn prose_in_an_sql_position_is_read_because_the_name_position_says_sql() {
    // `Execute` at a call is an SQL position: the text is read as SQL, whatever it says.
    let (got, notes) = cs(&api("Delete from history, then refresh"));
    assert_eq!(got, ["history write @2", "then write @2"]);
    assert!(notes.is_empty(), "{notes:?}");
    let (got, notes) = cs("    conn.Execute(\"Delete from cart?\");");
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("SQL string not read"), "{notes:?}");
}

#[test]
fn every_known_api_family_reads_a_literal_at_its_call() {
    let calls = [
        // Dapper (extension methods; `sql` is the parameter name)
        "conn.Query(@)",
        "conn.Query<Order>(@, new { id })",
        "await conn.QueryAsync<Order>(@)",
        "conn.QueryFirst<Order>(@)",
        "conn.QueryFirstOrDefault<Order>(@)",
        "conn.QuerySingle<Order>(@)",
        "conn.QuerySingleOrDefault<Order>(@)",
        "conn.QueryMultiple(@)",
        "conn.Execute(@)",
        "await conn.ExecuteAsync(@)",
        "conn.ExecuteScalar<int>(@)",
        "conn.ExecuteReader(@)",
        "conn.QueryAsync<Order>(sql: @)",
        "new CommandDefinition(@, p)",
        "new CommandDefinition(commandText: @)",
        // ADO.NET
        "new SqlCommand(@, conn)",
        "new NpgsqlCommand(@)",
        "new SqlCommand(cmdText: @)",
        // EF Core, raw (string) and interpolated forms
        "ctx.Orders.FromSqlRaw(@)",
        "ctx.Database.SqlQueryRaw<int>(@)",
        "ctx.Database.ExecuteSqlRaw(@)",
        "await ctx.Database.ExecuteSqlRawAsync(@)",
        "ctx.Orders.FromSql($@)",
        "ctx.Orders.FromSqlInterpolated($@)",
        "ctx.Database.SqlQuery<int>($@)",
        "ctx.Database.ExecuteSql($@)",
        "await ctx.Database.ExecuteSqlAsync($@)",
        "ctx.Database.ExecuteSqlInterpolated($@)",
    ];
    for call in calls {
        let lit = if call.contains("$@") {
            call.replace("$@", &format!("$\"{SQL}\""))
        } else {
            call.replace('@', &format!("\"{SQL}\""))
        };
        let (got, notes) = cs(&format!("    var r = {lit};"));
        assert_eq!(got, ["orders read @2"], "{call}");
        assert!(notes.is_empty(), "{call}: {notes:?}");
    }
    let (got, _) = cs("    var c = new SqlCommand(); c.CommandText = \"UPDATE orders SET a = 1\";");
    assert_eq!(got, ["orders write @2"]);
    let (got, _) = cs("    var c = new SqlCommand { CommandText = \"UPDATE orders SET a = 1\" };");
    assert_eq!(got, ["orders write @2"]);
}

#[test]
fn a_constant_local_or_field_of_the_file_counts_when_its_name_is_used_in_a_call() {
    let body = format!("    const string Sql = \"{SQL}\";\n    void M() {{ conn.Query(Sql); }}");
    assert_eq!(cs(&body).0, ["orders read @2"]);
    let body = format!(
        "    void M() {{\n        var sql =\n            \"{SQL}\";\n        conn.QueryAsync<int>(sql, p);\n    }}"
    );
    assert_eq!(cs(&body).0, ["orders read @4"]);
    let body = format!(
        "    private static readonly string Q = @\"{SQL}\";\n    void M() {{ var c = new SqlCommand(Queries.Q, conn); }}"
    );
    assert_eq!(cs(&body).0, ["orders read @2"]);
    let body = format!("    string q = \"{SQL}\";\n    void M() {{ cmd.CommandText = q; }}");
    assert_eq!(cs(&body).0, ["orders read @2"]);
    let body = format!("    string q = \"{SQL}\";\n    void M() {{ conn.Execute(sql: q); }}");
    assert_eq!(cs(&body).0, ["orders read @2"]);
}

#[test]
fn a_constant_that_does_not_parse_is_a_diagnostic_only_where_its_name_is_used_in_a_call() {
    let body = "    const string Bad = \"SELECT FROM WHERE (\";\n    void M() { conn.Query(Bad); }";
    let (got, notes) = cs(body);
    assert!(got.is_empty(), "{got:?}");
    assert!(notes[0].contains("SQL string not read"), "{notes:?}");
    let (got, notes) =
        cs("    const string Bad = \"SELECT FROM WHERE (\";\n    void M() { Log(Bad); }");
    assert!(got.is_empty() && notes.is_empty(), "{got:?} {notes:?}");
    let (_, notes) =
        cs("    const string T = $\"SELECT * FROM {t}\";\n    void M() { conn.Query(T); }");
    assert!(
        notes[0].contains("SQL string is built at run time"),
        "{notes:?}"
    );
}

#[test]
fn a_wrapped_literal_has_the_line_where_it_starts() {
    let (got, _) = cs(
        "    var r = conn.Query(\n        @\"SELECT *\n           FROM orders\n           WHERE id = 1\");",
    );
    assert_eq!(got, ["orders read @3"]);
    let (got, _) = cs(&format!(
        "    var r =\n        conn.Query(\n            \"{SQL}\",\n            new {{ id }});"
    ));
    assert_eq!(got, ["orders read @4"]);
}

#[test]
fn ef_interpolated_forms_take_holes_as_parameters_and_raw_forms_are_run_time_strings() {
    let (got, notes) = cs(
        "    var r = ctx.Orders.FromSqlInterpolated($\"SELECT * FROM orders WHERE id = {id} AND n = {n:N}\");",
    );
    assert_eq!(got, ["orders read @2"]);
    assert!(notes.is_empty(), "{notes:?}");
    let (got, notes) = cs(
        "    var r = ctx.Database.ExecuteSql($\"\"\"\n        UPDATE orders SET a = {a} WHERE id = {id}\n        \"\"\");",
    );
    assert_eq!(got, ["orders write @2"]);
    assert!(notes.is_empty(), "{notes:?}");
    let (got, notes) = cs(
        "    var r = ctx.Database.ExecuteSqlRaw(\"UPDATE orders SET a = {0} WHERE id = {1}\", a, id);",
    );
    assert_eq!(got, ["orders write @2"]);
    assert!(notes.is_empty(), "{notes:?}");
    let (got, notes) =
        cs("    var r = ctx.Orders.FromSqlRaw($\"SELECT * FROM orders WHERE id = {id}\");");
    assert!(got.is_empty(), "{got:?}");
    assert!(
        notes[0].contains("SQL string is built at run time"),
        "{notes:?}"
    );
    let (got, notes) = cs("    var r = conn.Query($\"SELECT * FROM {t} WHERE id = 1\");");
    assert!(got.is_empty(), "{got:?}");
    assert!(
        notes[0].contains("SQL string is built at run time"),
        "{notes:?}"
    );
}

#[test]
fn concatenated_sql_in_a_call_is_a_run_time_string_once() {
    let (got, notes) =
        cs("    var r = conn.Query(\"SELECT * FROM \" +\n        t + \" WHERE id = 1\");");
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("line 2:") && notes[0].contains("SQL string is built at run time"),
        "{notes:?}"
    );
}

#[test]
fn only_the_method_name_at_the_call_matches_never_a_receiver_or_a_lookalike_name() {
    for call in [
        "logger.LogInformation(\"{}\")",
        "MessageBox.Show(\"{}\")",
        "conn.QueryString(\"{}\")",
        "job.ExecuteJob(\"{}\")",
        "Query.Run(\"{}\")",
        "ctx.Execute.Foo(\"{}\")",
        "label.CommandTextLabel = \"{}\"",
        "new Queryable(\"{}\")",
        "new CommandLine(\"{}\")",
        "x.FromSqlRawish(\"{}\")",
        "Execute(\"{}\")",
    ] {
        let (got, notes) = cs(&format!("    {};", call.replace("{}", SQL)));
        assert!(
            got.is_empty() && notes.is_empty(),
            "{call}: {got:?} {notes:?}"
        );
    }
}

#[test]
fn strings_in_the_parameters_of_an_sql_call_are_not_sql() {
    let (got, notes) = cs(
        "    conn.Execute(\"UPDATE orders SET a = @a\", new { a = \"Select a file from the list\", b = \"select * from x where y = 1\" });",
    );
    assert_eq!(got, ["orders write @2"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn only_the_listed_ado_net_command_types_read_their_first_argument() {
    for ty in [
        "SqlCommand",
        "OleDbCommand",
        "OdbcCommand",
        "NpgsqlCommand",
        "MySqlCommand",
        "SqliteCommand",
    ] {
        let (got, notes) = cs(&format!("    var c = new {ty}(\"{SQL}\", conn);"));
        assert_eq!(got, ["orders read @2"], "{ty}");
        assert!(notes.is_empty(), "{ty}: {notes:?}");
    }
    for call in [
        "new RoutedUICommand(\"Delete from history, then refresh\", \"Delete\", typeof(Page))",
        "new RoutedUICommand(\"Select a file from the list\", \"Pick\", typeof(Page))",
        "new RoutedUICommand(\"Select All\", \"SelectAll\", typeof(Page))",
        "new UICommand(\"Delete from cart?\")",
        "new Command(\"select\", \"Select rows\")",
        "new RelayCommand(\"Update available\")",
        "new DelegateCommand(\"Select a file from the list\")",
        "ReactiveCommand.Create(\"Select All\")",
        "new MyCustomCommand(\"Delete from history, then refresh\")",
    ] {
        let (got, notes) = cs(&format!("    var c = {call};"));
        assert!(
            got.is_empty() && notes.is_empty(),
            "{call}: {got:?} {notes:?}"
        );
    }
}

#[test]
fn command_text_counts_only_as_a_member_or_initializer_assignment() {
    for body in [
        "    cmd.CommandText = \"UPDATE orders SET a = 1\";",
        "    var c = new SqlCommand { CommandText = \"UPDATE orders SET a = 1\" };",
        "    var c = new SqlCommand { Connection = conn, CommandText = \"UPDATE orders SET a = 1\" };",
    ] {
        assert_eq!(cs(body).0, ["orders write @2"], "{body}");
    }
    for body in [
        "    var CommandText = \"UPDATE orders SET a = 1\";",
        "    string CommandText = \"UPDATE orders SET a = 1\";",
    ] {
        let (got, notes) = cs(body);
        assert!(
            got.is_empty() && notes.is_empty(),
            "{body}: {got:?} {notes:?}"
        );
    }
}

#[test]
fn procedure_calls_in_an_sql_position_are_neither_access_nor_diagnostic() {
    let body = "    void M() {\n        var a = new SqlCommand(\"usp_One\", conn);\n        var b = new SqlCommand(\"dbo.usp_Two\", conn);\n        var c = new SqlCommand(\"[dbo].[usp Three]\", conn);\n        var d = new SqlCommand(\"\\\"dbo\\\".\\\"usp_Four\\\"\", conn);\n        var e = new SqlCommand(\"usp_Five\", conn);\n        conn.Execute(\"usp_Run\", commandType: CommandType.StoredProcedure);\n        conn.Execute(\"EXEC usp_Run @id\", new { id });\n        conn.Execute(\"execute dbo.usp_Run\");\n        conn.Execute(\"  CALL refresh_totals()\");\n        conn.Execute(\"orders\");\n        var f = new SqlCommand(\"SELECT * FROM orders WHERE id = 1\", conn);\n        conn.Execute(\"DELETE orders\");\n    }";
    let (got, notes) = cs(body);
    assert_eq!(got, ["orders read @13", "orders write @14"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn an_assignment_inside_a_call_is_not_a_named_argument_in_csharp() {
    let (got, notes) = cs("    c.Execute(x, sql = \"UPDATE weird SET a = 1\");");
    assert!(got.is_empty() && notes.is_empty(), "{got:?} {notes:?}");
    let (got, _) = cs("    c.Execute(x, sql: \"UPDATE named SET a = 1\");");
    assert_eq!(got, ["named write @2"]);
}
