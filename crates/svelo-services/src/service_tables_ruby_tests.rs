// Unit tests of the ruby reader (ticket 15).
use super::ruby::read;

/// (name, schema, line) of one mention.
type Seen = (Option<String>, Option<String>, u32);

/// The mentions and the diagnostics of one file.
fn run(text: &str) -> (Vec<Seen>, Vec<String>) {
    let (mut found, mut notes) = (Vec::new(), Vec::new());
    read("db/migrate/1.rb", text, &mut found, &mut notes);
    let found = found
        .into_iter()
        .map(|m| (m.name, m.schema, m.line))
        .collect();
    (found, notes.into_iter().map(|(_, n)| n.message).collect())
}

fn names(text: &str) -> Vec<String> {
    run(text).0.into_iter().filter_map(|m| m.0).collect()
}

const MIGRATION: &str = "class M < ActiveRecord::Migration[7.1]\n  def change\n";

#[test]
fn migration_calls_with_and_without_parentheses() {
    let body = "create_table(:a)\ncreate_table 'b', force: true do |t|\nend\ncreate_table(\"c\") { |t| }\n\
        rename_table :d, :e\ndrop_table :f, :g\nchange_table :h\nconnection.create_table :i\n\
        create_table %q(j)\ncreate_table %Q(k)\n";
    assert_eq!(
        names(&format!("{MIGRATION}{body}end\nend\n")),
        ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]
    );
}

#[test]
fn schema_files_are_read_like_migrations() {
    for head in [
        "ActiveRecord::Schema.define(version: 1) do",
        "ActiveRecord::Schema[7.1].define do",
    ] {
        assert_eq!(
            names(&format!(
                "{head}\n  create_table \"a\" do |t|\n  end\nend\n"
            )),
            ["a"]
        );
    }
}

#[test]
fn lookalikes_give_nothing() {
    let none = [
        // no migration or schema evidence
        "create_table :a\n".to_owned(),
        "# ActiveRecord\ndef create_table(n)\nend\ncreate_table :a\n".to_owned(),
        // method definitions, receivers, columns
        format!("{MIGRATION}def create_table(x)\nend\nt.create_table :a\nt.references :orders\nadd_column :b, :c, :string\nend\nend\n"),
        // comments, heredocs, strings, block comments, __END__
        format!("{MIGRATION}# create_table :a\nx = \"create_table :b\"\ny = 'create_table :c'\nz = %w[create_table d]\n\
            execute <<~SQL\n  create_table :e\nSQL\n=begin\ncreate_table :f\n=end\nend\nend\n__END__\ncreate_table :g\n"),
        // another ORM
        "# ActiveRecord is not used\nSequel.migration do\n  change { create_table(:a) { primary_key :id } }\nend\n".to_owned(),
        // a model without table_name and a class that is not a model
        "class User < ApplicationRecord\n  has_many :orders\nend\n".to_owned(),
        "# ActiveRecord\nclass Ser\n  self.table_name = \"a\"\nend\ntable_name = \"b\"\n".to_owned(),
    ];
    for text in none {
        let (found, notes) = run(&text);
        assert!(found.is_empty() && notes.is_empty(), "{text}: {notes:?}");
    }
}

#[test]
fn models_name_a_table_only_with_table_name() {
    let text = "class A < ApplicationRecord\n  self.table_name = \"x\"\nend\nclass B < A\n  self.table_name = :y\nend\n\
        class C < ActiveRecord::Base\n  self.table_name = 's.z'\nend\nclass D < Other\n  self.table_name = \"w\"\nend\n";
    assert_eq!(
        run(text).0,
        [
            (Some("x".into()), None, 2),
            (Some("y".into()), None, 5),
            (Some("z".into()), Some("s".into()), 8)
        ]
    );
}

#[test]
fn non_literal_names_are_diagnostics_not_guesses() {
    for call in [
        "create_table \"#{p}_a\"",
        "create_table A",
        "create_table name",
        "create_table %w[a]",
        "create_table <<~X\n  a\nX",
    ] {
        let (found, notes) = run(&format!("{MIGRATION}{call}\nend\nend\n"));
        assert_eq!(found.len(), 1, "{call}");
        assert_eq!(found[0].0, None, "{call}");
        assert!(notes.is_empty(), "{call}");
    }
}

#[test]
fn join_tables_need_an_explicit_name() {
    let (found, notes) = run(&format!(
        "{MIGRATION}create_join_table :a, :b, table_name: \"ab\"\ncreate_join_table :c, :d\nend\nend\n"
    ));
    assert_eq!(found.len(), 1);
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].contains("join table") && notes[0].contains("line 4"),
        "{notes:?}"
    );
}

#[test]
fn unterminated_input_is_a_diagnostic_only_in_a_migration() {
    for tail in [
        "x = \"abc",
        "x = 'abc",
        "execute <<~SQL\n  a",
        "=begin\nabc",
        "x = %q(abc",
    ] {
        let (_, notes) = run(&format!("{MIGRATION}create_table :a\n{tail}"));
        assert_eq!(notes.len(), 1, "{tail}");
    }
    assert!(run("x = \"abc").1.is_empty());
}

#[test]
fn hostile_input_does_not_panic() {
    let long = format!(
        "{MIGRATION}x = \"{}\"\ncreate_table :a\n",
        "a".repeat(1 << 20)
    );
    assert_eq!(names(&long), ["a"]);
    let deep = format!("{MIGRATION}{}create_table :a\n", "foo do\n".repeat(200_000));
    assert_eq!(names(&deep), ["a"]);
    let braces = format!(
        "{MIGRATION}x = \"{}\"\n{}",
        "#{".repeat(100_000),
        "}".repeat(10)
    );
    run(&braces);
    run("class A < ApplicationRecord\n  self.table_name =");
    run("ActiveRecord::Migration[\n");
}

fn schema_text(n: usize) -> String {
    let text = format!(
        "ActiveRecord::Schema.define do\n{}end\n",
        "  create_table \"t\", force: :cascade do |t|\n    t.string \"a\"\n  end\n".repeat(n)
    );
    let (mut f, mut notes) = (Vec::new(), Vec::new());
    read("db/schema.rb", &text, &mut f, &mut notes);
    assert_eq!(f.len(), n_of(&text));
    text
}

fn n_of(text: &str) -> usize {
    text.matches("create_table").count()
}

#[test]
fn reading_grows_linearly_with_the_blocks() {
    let (small_src, large_src) = (schema_text(50_000), schema_text(200_000));
    let (small, large) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            let (mut f, mut n) = (Vec::new(), Vec::new());
            read("db/schema.rb", &small_src, &mut f, &mut n);
        },
        || {
            let (mut f, mut n) = (Vec::new(), Vec::new());
            read("db/schema.rb", &large_src, &mut f, &mut n);
        },
    );
    assert!(large / small < 8.0, "ratio {}", large / small);
}

#[test]
fn a_closing_brace_ends_the_argument() {
    for text in [
        format!("{MIGRATION}safety_assured {{ create_table :audits }}\nend\nend\n"),
        "ActiveRecord::Schema.define { create_table :audits }\n".to_owned(),
    ] {
        let (found, notes) = run(&text);
        assert_eq!(names(&text), ["audits"], "{text}");
        assert!(found.len() == 1 && notes.is_empty(), "{text}");
    }
}

#[test]
fn an_inheritance_chain_of_models_reads_in_linear_time() {
    let chain = |n: usize| {
        let mut text = String::from("class M0 < ApplicationRecord\nend\n");
        for i in 1..n {
            text.push_str(&format!(
                "class M{i} < M{}\n  self.table_name = \"t{i}\"\nend\n",
                i - 1
            ));
        }
        text
    };
    let (small, large) = (chain(12_000), chain(48_000));
    assert_eq!(names(&large).len(), 47_999);
    let (t_small, t_large) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            let (mut f, mut n) = (Vec::new(), Vec::new());
            read("a.rb", &small, &mut f, &mut n);
        },
        || {
            let (mut f, mut n) = (Vec::new(), Vec::new());
            read("a.rb", &large, &mut f, &mut n);
        },
    );
    let ratio = t_large / t_small;
    assert!(ratio < 8.0, "ratio {ratio}");
}

#[test]
fn a_nested_class_does_not_end_the_model() {
    let text = include_str!("../../../fixtures/sql-followups/16/unread/nested_class.rb");
    assert_eq!(
        run(text),
        (vec![(Some("invoices_nested".into()), None, 6)], vec![])
    );
}

#[test]
fn a_module_after_the_model_does_not_inherit_it() {
    let text = include_str!("../../../fixtures/sql-followups/16/lookalike/module_after_model.rb");
    assert_eq!(
        run(text),
        (vec![(Some("invoices_own".into()), None, 2)], vec![])
    );
}

#[test]
fn unclear_indentation_is_a_diagnostic_not_a_guess() {
    let text = include_str!("../../../fixtures/sql-followups/16/unread/unclear_nesting.rb");
    let (found, notes) = run(text);
    assert!(found.is_empty(), "{found:?}");
    assert!(notes.len() == 1 && notes[0].contains("line 2"), "{notes:?}");
}

#[test]
fn an_end_that_matches_no_open_frame_is_a_diagnostic_not_a_guess() {
    let dedented = include_str!("../../../fixtures/sql-followups/16/unread/dedented_end.rb");
    let mixed = include_str!("../../../fixtures/sql-followups/16/unread/mixed_indent.rb");
    for text in [dedented, mixed] {
        let (found, notes) = run(text);
        assert!(
            found.is_empty() && notes.len() == 1,
            "{text}: {found:?} {notes:?}"
        );
    }
}

#[test]
fn blocks_deeper_than_the_model_do_not_trigger_the_diagnostic() {
    let text = "class A < ApplicationRecord\n  if x\n    y\n  end\n  items.each do |i|\n  end\n  self.table_name = \"a\"\nend\n";
    assert_eq!(run(text), (vec![(Some("a".into()), None, 7)], vec![]));
}
