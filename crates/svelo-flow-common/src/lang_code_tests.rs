//! Unit tests for `lang_code`: shared C#/Java domain-rule parsing helpers.
use crate::lang_code::{
    Code, assigned_news, call_text, condition, created_at, message, project_of, raw, split_args,
    top_news,
};
use crate::{lang_csharp, lang_java};
use std::collections::BTreeMap;

fn with_cs<R>(src: &str, f: impl FnOnce(Code) -> R) -> R {
    let masked = lang_csharp::mask(src);
    f(Code {
        text: &masked,
        raw: src,
    })
}

fn with_java<R>(src: &str, f: impl FnOnce(Code) -> R) -> R {
    let masked = lang_java::mask(src);
    f(Code {
        text: &masked,
        raw: src,
    })
}

// SPEC: R7
#[test]
fn project_of_finds_nearest_build_file_falls_back_and_caches() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let svc_dir = tmp.path().join("services/billing/src/Domain");
    std::fs::create_dir_all(&svc_dir).expect("mkdir");
    std::fs::write(tmp.path().join("services/billing/Billing.csproj"), "").expect("csproj");

    let mut cache = BTreeMap::new();
    let found = project_of(
        tmp.path(),
        "services/billing/src/Domain/Invoice.cs",
        &[".csproj"],
        &mut cache,
    );
    assert_eq!(found, "billing");

    // Cache hit avoids re-scanning disk even if build file disappears.
    std::fs::remove_file(tmp.path().join("services/billing/Billing.csproj")).expect("rm");
    let cached = project_of(
        tmp.path(),
        "services/billing/src/Domain/Other.cs",
        &[".csproj"],
        &mut cache,
    );
    assert_eq!(cached, "billing");

    // No build file falls back to first segment, or "" for root-level file.
    let fallback = project_of(
        tmp.path(),
        "orders/src/Order.java",
        &["pom.xml"],
        &mut cache,
    );
    assert_eq!(fallback, "orders");
    let root_file = project_of(tmp.path(), "Standalone.java", &["pom.xml"], &mut cache);
    assert_eq!(root_file, "");
}

// SPEC: R7
#[test]
fn created_at_matches_constructors_and_rejects_lookalikes() {
    let s = "throw new Com.Acme.OrderError(f(1), 2);";
    let (ty, span) = created_at(s, 6).expect("constructor found");
    assert_eq!(ty, "OrderError");
    assert_eq!(&s[span.0..span.1], "f(1), 2");

    let spaced = "  new   Simple  (x)";
    let (ty2, span2) = created_at(spaced, 0).expect("spaced constructor");
    assert_eq!(ty2, "Simple");
    assert_eq!(&spaced[span2.0..span2.1], "x");

    // Lookalikes and malformed calls must not match.
    assert_eq!(created_at("newOrder(1)", 0), None);
    assert_eq!(created_at("renew Foo()", 0), None);
    assert_eq!(created_at("new Foo", 0), None);
    assert_eq!(created_at("new Foo(1, 2", 0), None);
    assert_eq!(created_at("new (1)", 0), None);
}

// SPEC: R7
#[test]
fn raw_call_text_and_split_args_handle_brackets_and_comparisons() {
    let src = "raise(\n  a < b,\n  fn(1, [2, 3]),\n  c > d\n)";
    with_java(src, |c| {
        assert_eq!(
            call_text(c, 0, 5).as_deref(),
            Some("raise( a < b, fn(1, [2, 3]), c > d )")
        );
        assert_eq!(raw(c, (0, 5)), "raise");
    });

    // Unclosed parenthesis returns None.
    with_java("raise(a, b", |c| {
        assert_eq!(call_text(c, 0, 5), None);
    });

    // `<` and `>` are comparisons here, not generic brackets.
    let args = split_args("a < b, f(1, 2), arr[3, 4], {5, 6}, c > d");
    assert_eq!(
        args,
        ["a < b", " f(1, 2)", " arr[3, 4]", " {5, 6}", " c > d"]
    );
}

// SPEC: R7
#[test]
fn message_extracts_literals_interpolations_and_expressions() {
    with_cs(r#"new E("plain message", 1)"#, |c| {
        let (_, span) = created_at(c.text, 0).unwrap();
        assert_eq!(message(c, span).as_deref(), Some("plain message"));
    });
    with_cs(r#"new E($"Amount {n}", 2)"#, |c| {
        let (_, span) = created_at(c.text, 0).unwrap();
        assert_eq!(message(c, span).as_deref(), Some("Amount {n}"));
    });
    with_cs(r#"new E($@"Path C:\tmp\{n}")"#, |c| {
        let (_, span) = created_at(c.text, 0).unwrap();
        assert_eq!(message(c, span).as_deref(), Some(r#"Path C:\tmp\{n}"#));
    });
    // Concatenated literals and variables are kept as raw expressions, not stripped.
    with_cs(r#"new E("a" + "b")"#, |c| {
        let (_, span) = created_at(c.text, 0).unwrap();
        assert_eq!(message(c, span).as_deref(), Some(r#""a" + "b""#));
    });
    with_java("new E(errMsg, cause)", |c| {
        let (_, span) = created_at(c.text, 0).unwrap();
        assert_eq!(message(c, span).as_deref(), Some("errMsg"));
    });
    with_java("new E(   )", |c| {
        let (_, span) = created_at(c.text, 0).unwrap();
        assert_eq!(message(c, span), None);
    });
}

// SPEC: R7
#[test]
fn condition_handles_inline_if_block_if_else_and_lookalikes() {
    let inline = "{ if (qty <= 0) throw new E(); }";
    with_java(inline, |c| {
        let pos = c.text.find("throw").unwrap();
        assert_eq!(
            condition(c, (0, c.text.len()), pos).as_deref(),
            Some("qty <= 0")
        );
    });

    let block = "{ if (user == null) { /* note */ throw new E(); } else { throw new E2(); } }";
    with_java(block, |c| {
        let p1 = c.text.find("throw new E()").unwrap();
        let p2 = c.text.find("throw new E2()").unwrap();
        assert_eq!(
            condition(c, (0, c.text.len()), p1).as_deref(),
            Some("user == null")
        );
        assert_eq!(
            condition(c, (0, c.text.len()), p2).as_deref(),
            Some("!(user == null)")
        );
    });

    // Lookalike `iffy(...)` must not be parsed as `if`.
    let lookalike = "{ iffy(x); throw new E(); }";
    with_java(lookalike, |c| {
        let pos = c.text.find("throw").unwrap();
        assert_eq!(condition(c, (0, c.text.len()), pos), None);
    });
}

// SPEC: R7
#[test]
fn condition_handles_ternary_null_coalescing_and_expression_boundaries() {
    let ternary = "{ var x = a?.b && c[0] != null ? ok?.val : throw new E(); }";
    with_cs(ternary, |c| {
        let pos = c.text.find("throw").unwrap();
        assert_eq!(
            condition(c, (0, c.text.len()), pos).as_deref(),
            Some("!(a?.b && c[0] != null)")
        );
    });

    let coalesce = "{ return item ?? throw new E(); }";
    with_cs(coalesce, |c| {
        let pos = c.text.find("throw").unwrap();
        assert_eq!(
            condition(c, (0, c.text.len()), pos).as_deref(),
            Some("item == null")
        );
    });

    // `returnVal` is an identifier, not the `return` keyword; `=>` is not plain assignment.
    let lookalike_return = "{ f(1, returnVal ?? throw new E()); }";
    with_cs(lookalike_return, |c| {
        let pos = c.text.find("throw").unwrap();
        assert_eq!(
            condition(c, (0, c.text.len()), pos).as_deref(),
            Some("returnVal == null")
        );
    });
}

// SPEC: R7
#[test]
fn condition_and_message_handle_multibyte_utf8_comments_and_strings() {
    let cs_src =
        r#"{ /* Prüfung € */ if (größe < 0) { throw new E($"Ungültige Größe: €{größe}"); } }"#;
    with_cs(cs_src, |c| {
        let throw_pos = c.text.find("throw").unwrap();
        let new_pos = c.text.find("new ").unwrap();
        assert_eq!(
            condition(c, (0, c.text.len()), throw_pos).as_deref(),
            Some("größe < 0")
        );
        let (ty, span) = created_at(c.text, new_pos).unwrap();
        assert_eq!(ty, "E");
        assert_eq!(
            message(c, span).as_deref(),
            Some("Ungültige Größe: €{größe}")
        );
    });

    let java_src =
        "{ // Überprüfung 🚀\n  if (betrag == null) throw new Fehler(\"Fehlbetrag €10\"); }";
    with_java(java_src, |c| {
        let throw_pos = c.text.find("throw").unwrap();
        let new_pos = c.text.find("new ").unwrap();
        assert_eq!(
            condition(c, (0, c.text.len()), throw_pos).as_deref(),
            Some("betrag == null")
        );
        let (ty, span) = created_at(c.text, new_pos).unwrap();
        assert_eq!(ty, "Fehler");
        assert_eq!(message(c, span).as_deref(), Some("Fehlbetrag €10"));
    });
}

// SPEC: R7
#[test]
fn top_news_extracts_only_depth_zero_constructors() {
    let s = "new Outer(new Inner()), [new InList()], newItem(), new Second()";
    assert_eq!(top_news(s, (0, s.len())), ["Outer", "Second"]);
}

// SPEC: R7
#[test]
fn assigned_news_tracks_reassignments_and_ignores_comparisons_or_lambdas() {
    let s = "\
err = new First(new Nested());
if (err == new IgnoredEq()) {}
var f = err => new IgnoredLambda();
err = new Second();
call(err = new InCall());
";
    assert_eq!(
        assigned_news(s, (0, s.len()), "err"),
        ["First", "Second", "InCall"]
    );
}
