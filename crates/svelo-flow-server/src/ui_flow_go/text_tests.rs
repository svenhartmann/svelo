//! Unit tests for Go source text helpers (`ui_flow_go/text.rs`).
// SPEC: R7

use super::text::{
    Src, chain, close_of, collapse, default_name, field, funcs_of, is_ident, lines_before, mask,
    skip_ws, skipper_paths, split_or, split_top, stmts,
};

// SPEC: R7
#[test]
fn mask_blanks_comments_and_literals_while_preserving_length_and_newlines() {
    let raw = concat!(
        "a := \"// not comment \\\"escaped\\\" \\\\\"\n",
        "b := 'x' // \"not string\n",
        "c := /* multi\nline /* comment */ d()\n",
        "e := `raw\\n\"line1\nline2` + f()\n",
        "g := '\\'' + /* unterminated",
    );
    let masked = mask(raw);
    assert_eq!(masked.len(), raw.len());
    assert_eq!(
        masked.matches('\n').count(),
        raw.matches('\n').count(),
        "newline count must be preserved"
    );
    assert!(masked.contains("a := \""));
    assert!(!masked.contains("not comment"));
    assert!(!masked.contains("not string"));
    assert!(!masked.contains("line1"));
    assert!(!masked.contains("line2"));
    assert!(!masked.contains("unterminated"));
    assert!(masked.contains("d()"));
    assert!(masked.contains("f()"));
    // Byte offset of `d()` and `f()` stays identical to `raw`.
    assert_eq!(masked.find("d()"), raw.find("d()"));
    assert_eq!(masked.find("f()"), raw.find("f()"));
}

// SPEC: R7
#[test]
fn mask_preserves_multibyte_utf8_byte_offsets_and_surrounding_code() {
    let raw = "r.GET(\"/über/🚀\", handler) // Kommentar äöüß\n/* 块注释 */\nrouter.POST(\"/café\", caféHandler)\n";
    let masked = mask(raw);
    assert_eq!(masked.len(), raw.len());
    assert_eq!(masked.find("handler)"), raw.find("handler)"));
    assert_eq!(masked.find("router.POST("), raw.find("router.POST("));
    assert_eq!(masked.find("caféHandler)"), raw.find("caféHandler)"));
    assert!(!masked.contains("über"));
    assert!(!masked.contains("Kommentar"));
    assert!(!masked.contains("块注释"));
}

// SPEC: R7
#[test]
fn close_of_matches_nested_brackets_and_rejects_unbalanced() {
    let code = "f(a[b{c(1)}], d)";
    let open_paren = code.find('(').unwrap();
    assert_eq!(close_of(code, open_paren), Some(code.len() - 1));

    let open_bracket = code.find('[').unwrap();
    assert_eq!(close_of(code, open_bracket), code.find(']'));

    let open_brace = code.find('{').unwrap();
    assert_eq!(close_of(code, open_brace), code.find('}'));

    assert_eq!(close_of("f(a, b", 1), None);
    assert_eq!(close_of(")abc", 0), None);
}

// SPEC: R7
#[test]
fn split_top_splits_only_depth_zero_and_drops_empty_parts() {
    let code = "  a(1, 2), [3, 4], , {k: v, x: \"ü\"} , final_arg , ";
    let parts: Vec<&str> = split_top(code, 0, code.len(), b',')
        .into_iter()
        .map(|(s, e)| &code[s..e])
        .collect();
    assert_eq!(
        parts,
        vec!["a(1, 2)", "[3, 4]", "{k: v, x: \"ü\"}", "final_arg"]
    );
}

// SPEC: R7
#[test]
fn stmts_splits_semicolons_and_terminating_newlines_only() {
    let code = concat!(
        "r := gin.New(); r.Use(auth)\n",
        "r.\n\tGET(\"/ml\",\n\t\thandler)\n",
        "x := a +\n\tb\n",
        "ok()\n",
    );
    let list: Vec<&str> = stmts(code, 0, code.len())
        .into_iter()
        .map(|(s, e)| &code[s..e])
        .collect();
    assert_eq!(
        list,
        vec![
            "r := gin.New()",
            "r.Use(auth)",
            "r.\n\tGET(\"/ml\",\n\t\thandler)",
            "x := a +\n\tb",
            "ok()",
        ]
    );
}

// SPEC: R7
#[test]
fn chain_parses_chained_calls_curried_calls_multiline_and_utf8() {
    let code = "r.With(auth).\n\tGroup(\"/api\").Über(x)(y)";
    let segs = chain(code, 0, code.len()).expect("valid chain");
    assert_eq!(segs.len(), 5);
    assert_eq!(segs[0].name, "r");
    assert_eq!(segs[0].args, None);
    assert_eq!(segs[1].name, "With");
    assert_eq!(segs[1].args.map(|(a, b)| &code[a..b]), Some("auth"));
    assert_eq!(segs[2].name, "Group");
    assert_eq!(segs[2].args.map(|(a, b)| &code[a..b]), Some("\"/api\""));
    assert_eq!(segs[3].name, "Über");
    assert_eq!(segs[3].args.map(|(a, b)| &code[a..b]), Some("x"));
    assert_eq!(segs[4].name, "");
    assert_eq!(segs[4].args.map(|(a, b)| &code[a..b]), Some("y"));
    assert_eq!(&code[segs[4].at..segs[4].at + 1], "(");
}

// SPEC: R7
#[test]
fn chain_rejects_malformed_expressions_and_is_ident_checks_boundaries() {
    assert!(chain("(a).foo()", 0, 9).is_none());
    assert!(chain("+r.GET()", 0, 8).is_none());
    assert!(chain("r.", 0, 2).is_none());
    assert!(chain("r.GET(", 0, 6).is_none());
    assert!(chain("a + b", 0, 5).is_none());
    assert!(chain("", 0, 0).is_none());

    assert!(is_ident("router_v2"));
    assert!(is_ident("_hidden"));
    assert!(is_ident("größe"));
    assert!(!is_ident(""));
    assert!(!is_ident("2fast"));
    assert!(!is_ident("a-b"));
    assert!(!is_ident("a.b"));
}

// SPEC: R7
#[test]
fn funcs_of_handles_receivers_interface_and_struct_returns_and_skips_closures() {
    let raw = concat!(
        "package main\n",
        "func (s *Srv) Handle(r *gin.Engine) interface{} {\n",
        "\tf := func() { ok() }\n",
        "\t_ = f\n",
        "}\n",
        "func Empty() struct{} {\n",
        "\treturn struct{}{}\n",
        "}\n",
        "type Iface interface {\n",
        "\tfunc SignatureOnly(x int)\n",
        "}\n",
    );
    let src = Src::new("main.go".into(), raw.into());
    let funcs = funcs_of(7, &src);
    assert_eq!(funcs.len(), 2);
    assert_eq!(funcs[0].src, 7);
    assert_eq!(funcs[0].name, "Handle");
    assert_eq!(src.text(funcs[0].params), "r *gin.Engine");
    assert!(src.text(funcs[0].body).contains("f := func()"));
    assert_eq!(funcs[1].name, "Empty");
    assert!(src.text(funcs[1].body).contains("return struct{}{}"));
}

// SPEC: R7
#[test]
fn field_respects_word_boundaries_and_nested_commas() {
    let raw = "Config{MySkipper: bad, Skipper: func(a, b int) bool { return true }, Key: \"ok\"}";
    let open = raw.find('{').unwrap() + 1;
    let close = raw.rfind('}').unwrap();

    let skipper = field(raw, (open, close), "Skipper").expect("Skipper field");
    assert_eq!(
        &raw[skipper.0..skipper.1],
        "func(a, b int) bool { return true }"
    );
    let key = field(raw, (open, close), "Key").expect("Key field");
    assert_eq!(&raw[key.0..key.1], "\"ok\"");
    assert_eq!(field(raw, (open, close), "Missing"), None);
    // Must not match suffix `Skipper` inside `MySkipper` when `Skipper` is absent.
    let only_lookalike = "Config{MySkipper: bad}";
    assert_eq!(
        field(only_lookalike, (7, only_lookalike.len() - 1), "Skipper"),
        None
    );
}

// SPEC: R7
#[test]
fn skipper_paths_and_split_or_extract_literal_paths_and_reject_dynamic() {
    let raw = concat!(
        "func(c echo.Context) bool { return c.Path() == \"/login\" || c.Path() == `/health` }\n",
        "func(c echo.Context) bool { return c.Method() == \"GET\" }\n",
        "func(c echo.Context) bool { return c.Path() == dynamicPath }\n",
        "notAFunc\n",
    );
    let src = Src::new("mw.go".into(), raw.into());
    let lines: Vec<(usize, usize)> = {
        let mut out = Vec::new();
        let mut start = 0;
        for line in raw.lines() {
            out.push((start, start + line.len()));
            start += line.len() + 1;
        }
        out
    };
    assert_eq!(
        skipper_paths(&src, lines[0]),
        Some(vec!["/login".to_string(), "/health".to_string()])
    );
    assert_eq!(skipper_paths(&src, lines[1]), None);
    assert_eq!(skipper_paths(&src, lines[2]), None);
    assert_eq!(skipper_paths(&src, lines[3]), None);

    let expr = " a == 1 || b == 2 ||  c == 3 ";
    let parts: Vec<&str> = split_or(expr, 0, expr.len())
        .into_iter()
        .map(|(a, b)| &expr[a..b])
        .collect();
    assert_eq!(parts, vec!["a == 1", "b == 2", "c == 3"]);
}

// SPEC: R7
#[test]
fn src_imports_literals_default_name_and_small_helpers() {
    let raw = concat!(
        "package main\n",
        "import \"net/http\"\n",
        "import (\n",
        "\t\"github.com/go-chi/chi/v5\"\n",
        "\techojwt \"github.com/labstack/echo-jwt/v4\"\n",
        "\t\"gopkg.in/yaml.v3\"\n",
        ")\n",
        "const a = \"/über\"\n",
        "const b = `/raw/path`\n",
        "const c = \"has\\nescape\"\n",
    );
    let src = Src::new("app.go".into(), raw.into());
    assert_eq!(
        src.imports.get("http").map(String::as_str),
        Some("net/http")
    );
    assert_eq!(
        src.imports.get("chi").map(String::as_str),
        Some("github.com/go-chi/chi/v5")
    );
    assert_eq!(
        src.imports.get("echojwt").map(String::as_str),
        Some("github.com/labstack/echo-jwt/v4")
    );
    assert_eq!(
        src.imports.get("yaml").map(String::as_str),
        Some("gopkg.in/yaml.v3")
    );

    let span_of = |needle: &str| {
        let s = raw.find(needle).unwrap();
        (s, s + needle.len())
    };
    assert_eq!(src.lit(span_of("\"/über\"")), Some("/über".into()));
    assert_eq!(src.lit(span_of("`/raw/path`")), Some("/raw/path".into()));
    assert_eq!(src.lit(span_of("\"has\\nescape\"")), None);

    assert_eq!(default_name("github.com/labstack/echo-jwt/v4"), "echojwt");
    assert_eq!(default_name("example.org/foo.bar/v12"), "foobar");
    assert_eq!(collapse("a\t\n  b   c"), "a b c");
    assert_eq!(skip_ws("  \t\nx", 0), 4);
    assert_eq!(lines_before(raw, 0), 1);
    assert_eq!(lines_before(raw, raw.find("const a").unwrap()), 8);
    assert_eq!(lines_before(raw, raw.len() + 99), 11);
}
