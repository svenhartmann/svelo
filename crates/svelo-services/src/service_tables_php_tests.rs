// Unit tests of the php reader (ticket 14).
use super::php::read;
use super::sql_ddl::Mention;

type Out = (
    Vec<(Option<String>, Option<String>, u32, &'static str)>,
    Vec<String>,
);

fn run(file: &str, text: &str) -> Out {
    let (mut found, mut notes) = (Vec::<Mention>::new(), Vec::new());
    read(file, text, &mut found, &mut notes);
    let found = found
        .into_iter()
        .map(|m| (m.name, m.schema, m.line, m.pointer))
        .collect();
    (found, notes.into_iter().map(|(_, n)| n.message).collect())
}

fn names(out: &Out) -> Vec<String> {
    out.0.iter().filter_map(|m| m.0.clone()).collect()
}

const ORM: &str = "<?php\nuse Doctrine\\ORM\\Mapping as ORM;\n";

#[test]
fn doctrine_positional_table_argument_is_not_guessed() {
    let out = run(
        "a.php",
        &format!("{ORM}#[ORM\\Entity]\n#[ORM\\Table('x')]\nclass A {{}}\n"),
    );
    assert!(out.0.is_empty());
    assert_eq!(out.1.len(), 1, "{:?}", out.1);
    assert!(out.1[0].starts_with("line 5:"), "{:?}", out.1);
}

#[test]
fn doctrine_names_resolve_through_imports_only() {
    // `ORM` is not imported: the attribute is some other namespace's.
    let out = run(
        "a.php",
        "<?php\n#[ORM\\Entity]\n#[ORM\\Table(name: 'x')]\nclass A {}\n",
    );
    assert_eq!((out.0.len(), out.1.len()), (0, 0));
    // Another `Entity`/`Table` import is no Doctrine mapping.
    let out = run(
        "a.php",
        "<?php\nuse Foo\\Entity;\nuse Foo\\Table;\n#[Entity]\n#[Table(name: 'x')]\nclass A {}\n",
    );
    assert_eq!((out.0.len(), out.1.len()), (0, 0));
    // An alias of the single class works.
    let out = run(
        "a.php",
        "<?php\nuse Doctrine\\ORM\\Mapping\\Entity as E;\nuse Doctrine\\ORM\\Mapping\\Table as T;\n#[E] #[T(name: 'x')]\nclass A {}\n",
    );
    assert_eq!(names(&out), ["x"]);
}

#[test]
fn doctrine_annotation_namespaces_and_fully_qualified_attributes() {
    let src = "<?php\n#[\\Doctrine\\ORM\\Mapping\\Entity]\n#[\\Doctrine\\ORM\\Mapping\\Table(name: \"fq\")]\nclass A {}\n";
    assert_eq!(names(&run("a.php", src)), ["fq"]);
    // A docblock further up (not directly above the class) is not read.
    let src = format!(
        "{ORM}/** @ORM\\Entity @ORM\\Table(name=\"far\") */\nclass Far {{}}\n\nclass Near {{}}\n"
    );
    let out = run("a.php", &src);
    assert_eq!(names(&out), ["far"]);
    assert!(out.1.is_empty());
}

#[test]
fn doctrine_non_literal_and_dotted_names() {
    let out = run(
        "a.php",
        &format!("{ORM}#[ORM\\Entity]\n#[ORM\\Table(name: self::T)]\nclass A {{}}\n"),
    );
    assert_eq!(out.0, [(None, None, 4, "#[Table]")]);
    let out = run(
        "a.php",
        &format!("{ORM}#[ORM\\Entity]\n#[ORM\\Table(name: 'app.items')]\nclass A {{}}\n"),
    );
    assert_eq!(names(&out), ["items"]);
}

#[test]
fn eloquent_lookalikes() {
    // `$table` in a class of a library the project does not own.
    let src = "<?php\nnamespace App\\Http;\nuse Livewire\\Component;\nclass T extends Component { protected $table = 'x'; }\n";
    let out = run("app/Http/T.php", src);
    assert_eq!((out.0.len(), out.1.len()), (0, 0));
    // The same class without any parent, and a Model that is not Eloquent's.
    let src = "<?php\nnamespace App;\nuse Acme\\Model;\nclass T extends Model { protected $table = 'x'; }\nclass U { protected $table = 'y'; }\n";
    let out = run("app/Models/T.php", src);
    assert_eq!((out.0.len(), out.1.len()), (0, 0));
    // A local `$table` inside a method of a real model is not the property.
    let src = "<?php\nuse Illuminate\\Database\\Eloquent\\Model;\nclass T extends Model { protected $table = 'real'; function f() { $table = 'local'; } }\n";
    assert_eq!(names(&run("T.php", src)), ["real"]);
}

#[test]
fn eloquent_unknown_base_needs_a_model_property_under_app() {
    let src = "<?php\nnamespace App\\Models;\nclass T extends Base { protected $fillable = []; }\nclass U extends Base { }\n";
    assert_eq!(run("app/Models/T.php", src).1.len(), 1);
    assert_eq!(run("src/T.php", src).1.len(), 0);
    assert_eq!(run("modules/app/T.php", src).1.len(), 1);
}

#[test]
fn migration_forms() {
    let src = "<?php\nuse Illuminate\\Support\\Facades\\Schema;\nSchema::create('a', fn() => 1);\nSchema::connection('x')->table(\n'b', fn() => 1);\nSchema::rename('c', $to);\nSchema::hasTable('d');\nSchema::create();\n";
    let out = run("m.php", src);
    assert_eq!(
        out.0,
        [
            (Some("a".into()), None, 3, "Schema::create"),
            (Some("b".into()), None, 5, "Schema::table"),
            (Some("c".into()), None, 6, "Schema::rename"),
            (None, None, 6, "Schema::rename"),
            (None, None, 8, "Schema::create"),
        ]
    );
}

#[test]
fn hostile_inputs_neither_panic_nor_hang() {
    for text in [
        "<?php\nuse Doctrine\\ORM\\Mapping as ORM;\n#[ORM\\Entity\n",
        "<?php\nuse Doctrine\\ORM\\Mapping as ORM;\n/** @ORM\\Entity",
        "<?php\nuse Illuminate\\Support\\Facades\\Schema;\nSchema::create(",
        "<?php\nuse Illuminate\\Support\\Facades\\Schema;\nSchema::connection(",
        "<?php\nclass A extends",
        "<html>Illuminate Doctrine Schema:: #[ORM\\Entity]</html>",
        "",
    ] {
        run("a.php", text);
    }
    let long = format!(
        "<?php\nuse Illuminate\\Support\\Facades\\Schema;\n{}",
        "Schema::create('t'); ".repeat(50_000)
    );
    assert_eq!(run("a.php", &long).0.len(), 50_000);
    let deep = format!(
        "<?php\nuse Doctrine\\ORM\\Mapping as ORM;\n#[ORM\\Entity]\n#[ORM\\Table(name: {}'x'{})]\nclass A {{}}\n",
        "f(".repeat(20_000),
        ")".repeat(20_000)
    );
    let out = run("a.php", &deep);
    assert_eq!((out.0.len(), out.1.len()), (1, 0));
    let line = format!(
        "<?php use Illuminate\\Support\\Facades\\Schema; {}",
        "x".repeat(1 << 20)
    );
    run("a.php", &line);
}

fn growth(file: &str, head: &str, item: impl Fn(usize) -> String, n: usize) {
    let build = |n: usize| format!("{head}{}", (0..n).map(&item).collect::<String>());
    let (s_text, l_text) = (build(n), build(4 * n));
    let (small, large) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            run(file, &s_text);
        },
        || {
            run(file, &l_text);
        },
    );
    eprintln!(
        "growth {file}: small {:.1} ms, large {:.1} ms, ratio {:.2}",
        small * 1e3,
        large * 1e3,
        large / small
    );
    assert!(
        small >= 0.02,
        "pick a larger n: the small run took {small}s"
    );
    assert!(large / small < 8.0, "ratio {}", large / small);
}

#[test]
fn growth_doctrine_classes() {
    growth(
        "a.php",
        ORM,
        |i| {
            format!(
                "#[ORM\\Entity]\n#[ORM\\Table(name: 't{i}')]\nclass C{i} extends P {{ public $a; }}\n"
            )
        },
        3_000,
    );
    growth(
        "a.php",
        ORM,
        |i| {
            format!(
                "/**\n * @ORM\\Entity\n * @ORM\\Table(name=\"t{i}\")\n */\nclass C{i} {{ use T; }}\n"
            )
        },
        3_000,
    );
}

#[test]
fn growth_eloquent_models() {
    let head = "<?php\nuse Illuminate\\Database\\Eloquent\\Model;\n";
    growth(
        "a.php",
        head,
        |i| {
            format!(
                "class C{i} extends Model {{ protected $table = 't{i}'; function f() {{ $table = 1; }} }}\n"
            )
        },
        12_000,
    );
    growth(
        "a.php",
        head,
        |i| format!("class C{i} extends Model {{ }}\n"),
        12_000,
    );
}

#[test]
fn growth_migrations_and_imports() {
    let head = "<?php\nuse Illuminate\\Support\\Facades\\Schema;\n";
    growth(
        "a.php",
        head,
        |i| format!("Schema::create('t{i}', function ($table) {{ $table->id(); }});\n"),
        6_000,
    );
    growth(
        "a.php",
        "<?php\n",
        |i| format!("use Foo\\Bar{i};\n"),
        1_200_000,
    );
}

const HEAD_ORM: &str =
    "<?php\nuse Doctrine\\ORM\\Mapping as ORM;\nuse Other\\Table;\nuse Other\\Entity;\n";

#[test]
fn doctrine_only_counts_with_doctrine_names_next_to_other_vendors() {
    let src = format!(
        "{HEAD_ORM}#[ORM\\Entity]\n#[ORM\\Table(name: 'right')]\nclass A {{}}\n\
         #[ORM\\Entity]\n#[Table(name: 'wrong')]\nclass B {{}}\n\
         #[ORM\\Entity]\n#[\\Other\\Table(name: 'wrong2')]\nclass C {{}}\n\
         #[Entity]\n#[ORM\\Table(name: 'wrong3')]\nclass D {{}}\n"
    );
    let out = run("a.php", &src);
    assert_eq!(names(&out), ["right"]);
    assert_eq!(
        out.1.len(),
        2,
        "B and C name no Doctrine table: {:?}",
        out.1
    );
}

#[test]
fn doctrine_name_is_the_top_level_argument_not_a_nested_one() {
    let attr = format!(
        "{ORM}#[ORM\\Entity]\n#[ORM\\Table(indexes: [new ORM\\Index(name: 'idx_a')], name: 'right')]\nclass A {{}}\n"
    );
    assert_eq!(names(&run("a.php", &attr)), ["right"]);
    let doc = format!(
        "{ORM}/**\n * @ORM\\Entity\n * @ORM\\Table(indexes={{@ORM\\Index(name=\"idx_a\")}}, name=\"right\")\n */\nclass A {{}}\n"
    );
    assert_eq!(names(&run("a.php", &doc)), ["right"]);
}

#[test]
fn only_single_table_makes_children_silent() {
    for (kind, silent) in [
        ("SINGLE_TABLE", true),
        ("JOINED", false),
        ("TABLE_PER_CLASS", false),
        ("self::KIND", false),
    ] {
        let attr = format!(
            "{ORM}#[ORM\\Entity]\n#[ORM\\Table(name: 'root')]\n#[ORM\\InheritanceType({})]\nclass Root {{}}\n\
             #[ORM\\Entity]\nclass Child extends Root {{}}\n\
             #[ORM\\Entity]\n#[ORM\\Table(name: 'own')]\nclass Own extends Root {{}}\n",
            if kind.starts_with("self") {
                kind.to_owned()
            } else {
                format!("'{kind}'")
            }
        );
        let out = run("a.php", &attr);
        assert_eq!(names(&out), ["root", "own"], "{kind}");
        assert_eq!(out.1.len(), usize::from(!silent), "{kind}: {:?}", out.1);
        let doc = format!(
            "{ORM}/**\n * @ORM\\Entity\n * @ORM\\Table(name=\"root\")\n * @ORM\\InheritanceType(\"{kind}\")\n */\nclass Root {{}}\n\
             /** @ORM\\Entity */\nclass Child extends Root {{}}\n"
        );
        let out = run("a.php", &doc);
        if !kind.starts_with("self") {
            assert_eq!(out.1.len(), usize::from(!silent), "doc {kind}: {:?}", out.1);
        }
    }
}

/// N against 4N of an input that must stay linear; the ratio is printed.
fn stays_linear(what: &str, build: impl Fn(usize) -> String, n: usize, reps: usize) {
    let (small_src, large_src) = (build(n), build(4 * n));
    let (small, large) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            for _ in 0..reps {
                run("a.php", &small_src);
            }
        },
        || {
            for _ in 0..reps {
                run("a.php", &large_src);
            }
        },
    );
    eprintln!(
        "stall {what}: small {:.1} ms, large {:.1} ms, ratio {:.2}",
        small * 1e3,
        large * 1e3,
        large / small
    );
    assert!(large / small < 8.0, "{what}: ratio {}", large / small);
}

#[test]
fn stall_schema_prefix_walk_with_and_without_the_import() {
    let item = |n: usize| format!("{}::create('t');\n", "\\Schema".repeat(n));
    stays_linear(
        "schema walk, no import",
        |n| format!("<?php\n{}", item(n)),
        5_000,
        1,
    );
    let head = "<?php\nuse Illuminate\\Support\\Facades\\Schema;\n";
    stays_linear(
        "schema walk, import",
        |n| format!("{head}{}", item(n)),
        5_000,
        1,
    );
}

#[test]
fn stall_nested_attribute_groups() {
    let build = |n: usize| format!("{ORM}{}{}\nclass A {{}}\n", "#[".repeat(n), "]".repeat(n));
    stays_linear("nested #[", build, 5_000, 3);
    stays_linear(
        "unclosed #[",
        |n| format!("{ORM}{}\n", "#[".repeat(n)),
        5_000,
        5,
    );
}

#[test]
fn stall_classes_that_never_close() {
    let plain = |n: usize| {
        let body: String = (0..n).map(|i| format!("class C{i} {{\n")).collect();
        format!("<?php\n// $table\n{body}")
    };
    stays_linear("unclosed classes", plain, 3_000, 2);
    let entity = |n: usize| {
        let body: String = (0..n)
            .map(|i| format!("#[ORM\\Entity]\nclass C{i} {{\n"))
            .collect();
        format!("{ORM}{body}")
    };
    stays_linear("unclosed entities", entity, 2_000, 1);
}

#[test]
fn stall_attribute_arguments_that_never_close() {
    let build = |n: usize| {
        let body: String = (0..n)
            .map(|i| format!("#[ORM\\Entity]\n#[ORM\\Table(name: 'a{i}'\nclass C{i} {{ }}\n"))
            .collect();
        format!("{ORM}{body}")
    };
    stays_linear("unclosed Table(", build, 3_000, 3);
}

/// Ticket 15: one fixture per form, the diagnostics name the true cause.
fn unread(name: &str) -> Out {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sql-followups/15/unread");
    run(
        "app/Models/a.php",
        &std::fs::read_to_string(root.join(name)).unwrap(),
    )
}

#[test]
fn class_header_over_the_window_names_the_window() {
    for (name, what) in [
        ("eloquent_header_long.php", "Eloquent model Order"),
        ("doctrine_header_long.php", "Doctrine entity Order"),
    ] {
        let out = unread(name);
        assert_eq!(out.1.len(), 1, "{name}: {out:?}");
        assert!(
            out.1[0].contains(what) && out.1[0].contains("header longer than 512 bytes"),
            "{name}: {out:?}"
        );
        assert!(!out.1[0].contains("not closed"), "{name}: {out:?}");
    }
}

#[test]
fn schema_argument_after_the_window_names_the_window() {
    let out = unread("migration_argument_after_comment.php");
    assert!(out.0.is_empty(), "{out:?}");
    assert_eq!(out.1.len(), 1, "{out:?}");
    assert!(
        out.1[0].starts_with("line 5:") && out.1[0].contains("argument starts after 512 bytes"),
        "{out:?}"
    );
    // `rename`: the first name is read, only the second is diagnosed.
    let out = unread("migration_rename_comment.php");
    assert_eq!(names(&out), ["old_orders"], "{out:?}");
    assert_eq!(out.0.len(), 1, "{out:?}");
    assert_eq!(out.1.len(), 1, "{out:?}");
    assert!(
        out.1[0].contains("argument starts after 512 bytes"),
        "{out:?}"
    );
}
