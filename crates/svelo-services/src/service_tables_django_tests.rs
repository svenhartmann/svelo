// Unit tests of the django reader (ticket 12).
use super::django::read;
use svelo_test_support::test_clock;

/// (name, line, pointer) per mention and the diagnostics, for one file.
type Found = Vec<(Option<String>, u32, &'static str)>;

fn run(file: &str, text: &str) -> (Found, Vec<String>) {
    let (mut found, mut notes) = (vec![], vec![]);
    read(file, text, &mut found, &mut notes);
    (
        found
            .into_iter()
            .map(|m| (m.name, m.line, m.pointer))
            .collect(),
        notes.into_iter().map(|(_, n)| n.message).collect(),
    )
}

fn names(file: &str, text: &str) -> Vec<String> {
    let (found, notes) = run(file, text);
    assert!(notes.is_empty(), "{notes:?}");
    found.into_iter().map(|m| m.0.unwrap_or_default()).collect()
}

const HEAD: &str = "from django.db import models\n\n";

#[test]
fn default_name_is_app_and_lowercase_class() {
    let text = format!("{HEAD}class OrderLine(models.Model):\n    x = 1\n");
    assert_eq!(names("shop/models.py", &text), ["shop_orderline"]);
    assert_eq!(names("shop/models/order.py", &text), ["shop_orderline"]);
    assert_eq!(names("a/b/shop/models/x/y.py", &text), ["shop_orderline"]);
}

#[test]
fn path_without_an_app_is_a_diagnostic() {
    let text = format!("{HEAD}class Order(models.Model):\n    pass\n");
    for file in ["shop/domain.py", "models.py", "models/order.py"] {
        let (found, notes) = run(file, &text);
        assert!(found.is_empty(), "{file}");
        assert_eq!(notes.len(), 1, "{file}: {notes:?}");
        assert!(
            notes[0].starts_with("line 3:") && notes[0].contains("app"),
            "{notes:?}"
        );
    }
}

#[test]
fn app_label_and_db_table_in_meta() {
    let text = format!(
        "{HEAD}class A(models.Model):\n    class Meta:\n        app_label = 'sales'\n\nclass B(models.Model):\n\tclass Meta:\n\t\tdb_table: str = 'Tab_B'\n"
    );
    let (found, notes) = run("domain.py", &text);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(
        found,
        [
            (Some("sales_a".into()), 3, "class"),
            (Some("tab_b".into()), 9, "Meta.db_table")
        ]
    );
}

#[test]
fn wrapped_db_table_and_inline_meta() {
    let text = format!(
        "{HEAD}class A(models.Model):\n    class Meta:\n        db_table = (\n            \"x\"\n        )\n\nclass B(models.Model):\n    class Meta: abstract = True\n\nclass C(B):\n    pass\n"
    );
    let (found, _) = run("shop/models.py", &text);
    assert_eq!(
        found,
        [
            (Some("x".into()), 5, "Meta.db_table"),
            (Some("shop_c".into()), 12, "class")
        ]
    );
}

#[test]
fn abstract_proxy_and_unmanaged() {
    let text = format!(
        "{HEAD}class Base(models.Model):\n    class Meta:\n        abstract = True\n        db_table = 'never'\n\nclass P(Real):\n    class Meta:\n        proxy = True\n\nclass Real(Base):\n    class Meta:\n        managed = False\n"
    );
    // `P` names `Real` before its definition: a base of unknown origin, no Meta option it reads
    // as a model, hence nothing for it; `proxy = True` is an option, so it is a diagnostic.
    let (found, notes) = run("shop/models.py", &text);
    assert_eq!(found, [(Some("shop_real".into()), 12, "class")]);
    assert_eq!(notes.len(), 1, "{notes:?}");
}

#[test]
fn proxy_of_a_model_of_the_same_file_has_no_table_of_its_own() {
    let text = format!(
        "{HEAD}class Real(models.Model):\n    pass\n\nclass P(Real):\n    class Meta:\n        proxy = True\n"
    );
    assert_eq!(names("shop/models.py", &text), ["shop_real"]);
}

#[test]
fn child_of_abstract_base_extends_its_meta() {
    let text = format!(
        "{HEAD}class Base(models.Model):\n    class Meta:\n        abstract = True\n        app_label = 'k'\n\nclass A(Base):\n    pass\n\nclass B(Base):\n    class Meta(Base.Meta):\n        db_table = 'b'\n"
    );
    assert_eq!(names("x/models.py", &text), ["k_a", "b"]);
}

#[test]
fn import_forms() {
    for (import, base) in [
        ("import django.db.models", "django.db.models.Model"),
        ("import django.db.models as m", "m.Model"),
        ("from django.db import models as m", "m.Model"),
        ("from django.db.models import Model", "Model"),
        ("from django.db.models import Model as M", "M"),
    ] {
        let text = format!("{import}\n\nclass A({base}):\n    pass\n");
        assert_eq!(names("shop/models.py", &text), ["shop_a"], "{import}");
    }
}

#[test]
fn many_to_many_reads_a_literal_db_table_only() {
    let text = format!(
        "{HEAD}class A(models.Model):\n    t = models.ManyToManyField(\"T\", db_table=\"links\")\n    u = models.ManyToManyField(\"U\")\n    v = models.ManyToManyField(\"V\", db_table=LINKS)\n"
    );
    let (found, notes) = run("shop/models.py", &text);
    assert!(notes.is_empty());
    assert_eq!(
        found,
        [
            (Some("links".into()), 4, "db_table"),
            (None, 6, "db_table"),
            (Some("shop_a".into()), 3, "class")
        ]
    );
}

#[test]
fn non_literal_db_table_is_a_mention_without_a_name() {
    let text = format!(
        "{HEAD}class A(models.Model):\n    class Meta:\n        db_table = f\"x_{{y}}\"\n\nclass B(models.Model):\n    class Meta:\n        db_table = TABLE\n"
    );
    let (found, _) = run("shop/models.py", &text);
    assert_eq!(
        found,
        [(None, 5, "Meta.db_table"), (None, 9, "Meta.db_table")]
    );
}

#[test]
fn dotted_db_table_keeps_the_last_identifier_without_schema() {
    let text = format!(
        "{HEAD}class A(models.Model):\n    class Meta:\n        db_table = '\"sales\".\"orders\"'\n"
    );
    assert_eq!(names("shop/models.py", &text), ["orders"]);
}

#[test]
fn db_table_that_is_no_plain_name_is_a_diagnostic() {
    let text =
        format!("{HEAD}class A(models.Model):\n    class Meta:\n        db_table = 'a\"b'\n");
    let (found, notes) = run("shop/models.py", &text);
    assert!(found.is_empty());
    assert!(notes[0].starts_with("line 5:"), "{notes:?}");
}

#[test]
fn base_from_another_file_is_one_diagnostic_when_it_looks_like_a_model() {
    let text = format!(
        "{HEAD}from core import BaseModel\n\nclass A(BaseModel):\n    n = models.IntegerField()\n\nclass B(BaseModel):\n    class Meta:\n        db_table = 'b'\n\nclass C(BaseModel):\n    pass\n"
    );
    let (found, notes) = run("shop/models.py", &text);
    assert!(found.is_empty());
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0].starts_with("line 5:") && notes[0].contains("another file"));
    assert!(notes[1].starts_with("line 8:"));
}

#[test]
fn lookalikes_give_nothing() {
    let text = "from django.db import models\nfrom django import forms\nfrom django.contrib import admin\nfrom rest_framework import serializers\nfrom dataclasses import dataclass\nfrom pydantic import BaseModel\nfrom sqlalchemy.orm import DeclarativeBase\n# class Fake(models.Model):\nDOC = \"\"\"\nclass Fake2(models.Model):\n    class Meta:\n        db_table = 'fake2'\n\"\"\"\nclass F(forms.ModelForm):\n    class Meta:\n        model = X\n        fields = '__all__'\nclass S(serializers.ModelSerializer):\n    class Meta:\n        model = X\nclass AD(admin.ModelAdmin):\n    list_display = ('a',)\n@dataclass\nclass D:\n    db_table: str = 'd'\nclass P(BaseModel):\n    x: int = 1\nclass Sa(DeclarativeBase):\n    __tablename__ = 'sa'\n    c = Column(Integer)\n";
    let (found, notes) = run("shop/models.py", text);
    assert!(found.is_empty() && notes.is_empty(), "{found:?} {notes:?}");
}

#[test]
fn migrations_and_files_without_django_give_nothing() {
    let migration = "from django.db import migrations, models\n\nclass Migration(migrations.Migration):\n    initial = True\n    operations = [\n        migrations.CreateModel(\n            name='Order',\n            fields=[('id', models.AutoField(primary_key=True))],\n            options={'db_table': 'orders'},\n        ),\n    ]\n";
    let (found, notes) = run("shop/migrations/0001_initial.py", migration);
    assert!(found.is_empty() && notes.is_empty());
    let plain = "class A(models.Model):\n    class Meta:\n        db_table = 'a'\n";
    let (found, notes) = run("shop/models.py", plain);
    assert!(found.is_empty() && notes.is_empty());
}

#[test]
fn hostile_input_does_not_hang_or_panic() {
    let cycle = format!(
        "{HEAD}class A(B):\n    pass\nclass B(A):\n    pass\nclass C(models.Model, C):\n    pass\n"
    );
    let (found, _) = run("shop/models.py", &cycle);
    assert_eq!(found.len(), 1);
    let line = format!(
        "{HEAD}x = '{}\nclass D(models.Model):\n    class Meta:\n        db_table = \"{}",
        "a".repeat(1 << 20),
        "b".repeat(100)
    );
    run("shop/models.py", &line);
    let deep = format!(
        "{HEAD}{}class E(models.Model):\n    pass\n",
        " ".repeat(5000)
    );
    run("shop/models.py", &deep);
    run(
        "shop/models.py",
        &format!("{HEAD}class F(models.Model:\n    class Meta:\n        db_table = '"),
    );
}

fn models_text(n: usize) -> String {
    let mut text = String::from(HEAD);
    for i in 0..n {
        let base = if i == 0 {
            "models.Model".to_owned()
        } else {
            format!("C{}", i - 1)
        };
        text += &format!("class C{i}({base}):\n    class Meta:\n        db_table = \"t{i}\"\n");
    }
    text
}

#[test]
fn fifty_thousand_classes_grow_linearly() {
    let (small_src, large_src) = (models_text(12_500), models_text(50_000));
    let (small, large) = test_clock::fastest_pair(
        3,
        || {
            let (found, _) = run("shop/models.py", &small_src);
            assert_eq!(found.len(), 12_500);
        },
        || {
            let (found, _) = run("shop/models.py", &large_src);
            assert_eq!(found.len(), 50_000);
        },
    );
    assert!(large < small * 8.0, "{small} -> {large}");
}

#[test]
fn app_is_the_directory_above_the_models_package_also_for_models_py_inside_it() {
    let text = format!("{HEAD}class Bookmark(models.Model):\n    pass\n");
    // A package inside the models package still belongs to the app above `models/`
    // (the app is the one whose `models` package it is; AppConfig.label docs).
    for file in [
        "extras/models/models.py",
        "extras/models/sub/extra.py",
        "x/models/shop/models.py",
    ] {
        let want = if file.starts_with("x/") {
            "shop_bookmark"
        } else {
            "extras_bookmark"
        };
        assert_eq!(names(file, &text), [want], "{file}");
    }
}

#[test]
fn models_module_that_is_not_djangos_gives_nothing() {
    // The word django is in the text, but `models` is a sibling module, not django.db.models.
    let text = "# serves django views\nfrom django.http import HttpResponse\nfrom . import models\n\nclass X(models.Model):\n    class Meta:\n        db_table = 'x'\n    n = models.CharField()\n";
    let (found, notes) = run("shop/models.py", text);
    assert!(found.is_empty() && notes.is_empty(), "{found:?} {notes:?}");
}

#[test]
fn only_field_constructors_count_as_model_evidence_for_a_base_from_another_file() {
    let other = format!(
        "{HEAD}from core import Base\n\nclass Q(Base):\n    q = models.Q(a=1)\n    f = models.F('x')\n    m = models.Manager()\n    i = models.Index(fields=['a'])\n    c = models.Count('x')\n"
    );
    let (found, notes) = run("shop/models.py", &other);
    assert!(found.is_empty() && notes.is_empty(), "{found:?} {notes:?}");
    for field in [
        "models.CharField(max_length=3)",
        "models.ForeignKey('A', models.CASCADE)",
        "models.OneToOneField('A', models.CASCADE)",
        "models.ManyToManyField('A')",
        "CharField()",
    ] {
        let text = format!(
            "from django.db import models\nfrom django.db.models import CharField\nfrom core import Base\n\nclass M(Base):\n    f = {field}\n"
        );
        let (found, notes) = run("shop/models.py", &text);
        assert!(found.is_empty() && notes.len() == 1, "{field}: {notes:?}");
    }
}

#[test]
fn geodjango_models_read_like_django_models() {
    let geo = include_str!("../../../fixtures/sql-followups/16/geo/shop/models.py");
    assert_eq!(names("shop/models.py", geo), ["shop_store"]);
    let named = "from django.contrib.gis.db.models import Model, PointField\n\nclass Store(Model):\n    p = PointField()\n";
    assert_eq!(names("shop/models.py", named), ["shop_store"]);
    let dotted = "import django.contrib.gis.db.models\n\nclass Store(django.contrib.gis.db.models.Model):\n    pass\n";
    assert_eq!(names("shop/models.py", dotted), ["shop_store"]);
}

#[test]
fn a_models_module_called_gis_is_no_orm_evidence() {
    let text = include_str!("../../../fixtures/sql-followups/16/lookalike/gis_models.py");
    assert_eq!(run("shop/models.py", text), (vec![], vec![]));
}
