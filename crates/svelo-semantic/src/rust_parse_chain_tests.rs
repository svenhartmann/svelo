//! A `{}` group ends no chain: only the start of a statement, item or arm does.
//! Paths and `raw` evidence are bounded, so imports cost no square of the file.

use crate::rust_imports::resolve_files;
use crate::rust_parse_tests::{edges_beside, scanned, warnings_of};

/// Chain links that carry a `{}` group and can prefix any expression.
const PREFIXES: [&str; 9] = [
    "S{}=",
    "{1}+",
    "S{}<<",
    "{1} as u8+",
    "break {}+",
    "return {1}-",
    "|S{}|",
    "-{1}*",
    "&S{}&&",
];

/// Every `{}` chain link and every pair of prefix links, `n` times each.
fn brace_chains(n: usize) -> Vec<(String, String)> {
    let body = |expr: String| format!("fn f() {{ loop {{ let _ = {expr}; }} }}");
    let mut table = Vec::new();
    for (i, a) in PREFIXES.iter().enumerate() {
        for b in &PREFIXES[i..] {
            let unit = format!("{a}{b}");
            table.push((unit.clone(), body(format!("{}1", unit.repeat(n)))));
        }
    }
    // Only the open `<` outlive the commas: one of them per link.
    let (open, close) = ("V<{1},".repeat(2 * n), ">".repeat(2 * n));
    let more = [
        ("generic", format!("type T = {open}u8{close};")),
        ("turbofish", body(format!("x as {open}u8{close}"))),
        ("cast", body(format!("{{1}}{}", " as u8 + {1}".repeat(n)))),
        ("method", body(format!("a{}", ".b::<{1}>()".repeat(n)))),
        (
            "pattern",
            body(format!("match x {{ {}y => 1 }}", "S{}|".repeat(n))),
        ),
        (
            "else if",
            format!("fn f() {{ if a {{}} {} }}", "else if a {} ".repeat(n)),
        ),
        (
            "if condition",
            format!("fn f() {{ if {}1 {{}} }}", "a.b::<{1}>()&&".repeat(n)),
        ),
        (
            "for in",
            format!(
                "fn f() {{ {}a{} }}",
                "for S{} in ".repeat(n),
                " {}".repeat(n)
            ),
        ),
    ];
    table.extend(more.map(|(name, source)| (name.to_owned(), source)));
    table
}

#[test]
fn the_brace_chain_table_is_valid_rust() {
    for (link, source) in brace_chains(3) {
        assert_eq!(
            warnings_of(&source),
            Vec::<String>::new(),
            "{link}: {source}"
        );
    }
}

#[test]
fn brace_chains_past_the_limit_are_a_warning() {
    for (link, source) in brace_chains(6_000) {
        let warnings = warnings_of(&source);
        assert!(
            warnings.iter().any(|w| w.contains("nesting")),
            "{link}: {warnings:?}"
        );
    }
}

#[test]
fn statements_items_and_arms_ending_in_braces_stay_flat() {
    let expected = edges_beside("").0;
    for body in [
        "impl T for X {} ".repeat(20_000),
        "#[a] fn g() {} ".repeat(20_000),
        // A leading `::` after `name:` starts its own path.
        format!("fn g({}) {{}}", "p: ::a::b::C, ".repeat(200)),
        format!("fn f() {{ {} }}", "if a {} else {} ".repeat(20_000)),
        format!("fn f() {{ match x {{ {} }} }}", "S{} => {} ".repeat(20_000)),
    ] {
        let start: String = body.chars().take(40).collect();
        let (edges, warnings) = edges_beside(&body);
        assert_eq!(warnings, Vec::<String>::new(), "{start}");
        assert_eq!(edges, expected, "{start}");
    }
}

#[test]
fn paths_past_the_limit_are_a_warning() {
    let segments = "a::".repeat(200);
    let long = "a".repeat(2_000);
    let nested = format!("{}{}", "a::{".repeat(60), "a::a::{".repeat(60));
    for source in [
        format!("use {segments}{{b, c}};"),
        format!("use {long}::{{b, c}};"),
        format!("mod {long} {{ use b; use c; }}"),
        format!("use {nested}b{};", "}".repeat(120)),
    ] {
        let warnings = warnings_of(&source);
        let start: String = source.chars().take(40).collect();
        assert!(
            warnings.iter().any(|w| w.contains("nesting")),
            "{start}: {warnings:?}"
        );
    }
}

#[test]
fn imports_on_one_line_are_not_quadratic() {
    let seconds = |n: usize| {
        let tmp = tempfile::tempdir().expect("tempdir");
        let source = format!(
            "{}fn f() {{ {}}} /*{}*/",
            "use crate::X as _; ".repeat(n),
            "crate::X::y(); ".repeat(n),
            "x".repeat(400 * n)
        );
        let files = scanned(tmp.path(), &source);
        crate::rust_parse::on_large_stack(|| {
            svelo_test_support::test_clock::fastest(3, || {
                resolve_files(tmp.path(), &files, None).expect("edges");
            })
        })
        .expect("thread")
    };
    let small = seconds(500);
    // 4x the imports on a 4x longer line: linear is about 4, quadratic about 16.
    let large = seconds(2_000);
    let ratio = large / small.max(0.001);
    assert!(ratio < 8.0, "ratio {ratio:.1}");
}

/// Every import copies its path: the sum over all `use` leaves of a file is bounded.
#[test]
fn use_segments_past_the_limit_are_a_warning() {
    let flat = format!("use crate::{{{}}};", "X,".repeat(30_000));
    let deep = format!("use {}{{{}}};", "a::".repeat(127), "b,".repeat(500));
    let globs = format!("use {}{{{}}};", "a::".repeat(127), "*,".repeat(500));
    let many = "use crate::a::X;\n".repeat(20_000);
    for source in [flat, deep, globs, many] {
        let warnings = warnings_of(&source);
        let start: String = source.chars().take(40).collect();
        assert!(
            warnings.iter().any(|w| w.contains("nesting")),
            "{start}: {} warnings",
            warnings.len()
        );
    }
}

/// The largest real file sums 9,360 segments.
#[test]
fn use_segments_below_the_limit_parse() {
    let body = "use crate::b::X as _;\n".repeat(12_000);
    let (edges, warnings) = edges_beside(&body);
    assert_eq!(warnings, Vec::<String>::new());
    assert!(!edges.is_empty());
}
