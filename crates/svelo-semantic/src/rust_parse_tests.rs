//! Deeply nested Rust sources are reported, never parsed into a stack overflow.

use std::fs;
use std::path::Path;
use std::time::Instant;

use svelo_core::Config;
use svelo_extract::Extraction;

use crate::dead_code::{DeadCodeEntryPoints, collect_rust_exclusions};
use crate::rust_calls::{analyze_rust_calls, analyze_with, collect_rust_dead_code_exclusions};
use crate::rust_imports::{edges, edges_until};
use crate::scanned_file::ScannedFile;

pub(crate) fn parens(depth: usize) -> String {
    format!(
        "pub fn f() {{ let _ = {}1{}; }}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    )
}

pub(crate) fn scanned(root: &Path, source: &str) -> Vec<ScannedFile> {
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), source).expect("write");
    vec![ScannedFile {
        rel_path: "src/lib.rs".into(),
        stripped: "lib.rs".into(),
        prefix: String::new(),
        node_name: "lib.rs".into(),
        lang: "rs",
        extraction: Extraction::default(),
    }]
}

pub(crate) fn warnings_of(source: &str) -> Vec<String> {
    let tmp = tempfile::tempdir().expect("tempdir");
    let files = scanned(tmp.path(), source);
    edges(tmp.path(), &files).expect("edges").1
}

#[test]
fn deep_nesting_is_a_warning() {
    let mods = format!("{}{}", "mod m {".repeat(3000), "}".repeat(3000));
    let shebang = format!("#!x \"\n{}", parens(3000));
    for source in [parens(5000), mods, shebang] {
        let warnings = warnings_of(&source);
        assert!(
            warnings.iter().any(|w| w.contains("nesting")),
            "{warnings:?}"
        );
    }
}

#[test]
fn flat_brackets_still_parse() {
    let open = "(".repeat(3000);
    let siblings = "let _ = (1);\n".repeat(3000);
    let source = format!(
        "// {open}\n/* {open} */\npub const S: &str = \"{open}\";\npub fn f() {{\n{siblings}}}\n{}",
        "pub fn g() { let _ = ((((((((((1)))))))))); }\n"
    );
    assert_eq!(warnings_of(&source), Vec::<String>::new());
}

#[test]
fn the_call_analyses_survive_deep_nesting() {
    let tmp = tempfile::tempdir().expect("tempdir");
    scanned(tmp.path(), &parens(5000));
    let config = Config::default();
    analyze_with(tmp.path(), &config, None);
    collect_rust_dead_code_exclusions(tmp.path(), &config);
}

#[test]
fn an_expired_deadline_stops_the_parse() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let files = scanned(tmp.path(), "pub fn f() {}\n");
    let expired = edges_until(tmp.path(), &files, Some(Instant::now())).expect("edges");
    assert!(expired.is_none());
    let open = edges_until(tmp.path(), &files, None).expect("edges");
    assert!(open.is_some());
}

/// Shapes that recurse in `syn` without any bracket nesting, about 100 KB each.
fn chains() -> Vec<(&'static str, String)> {
    let fill = |unit: &str| unit.repeat(100_000 / unit.len());
    let value = |expr: String| format!("fn f() {{ let _ = {expr}; }}");
    let generic = fill("V<");
    let closed = ">".repeat(generic.len() / 2);
    let keyed = fill("V<u8,");
    let keyed_closed = ">".repeat(keyed.len() / 5);
    vec![
        ("not", value(format!("{}true", fill("!")))),
        ("ref", value(format!("{}x", fill("& ")))),
        ("neg", value(format!("{}1", fill("- ")))),
        ("add", value(format!("{}1", fill("1+")))),
        ("assign", format!("fn f() {{ {}1; }}", fill("a="))),
        ("field", value(format!("a{}", fill(".b")))),
        ("call", value(format!("a{}", fill(".b()")))),
        ("closure", value(format!("{}1", fill("|a| ")))),
        ("closure list", value(format!("{}1", fill("|a,b|")))),
        ("reftype", format!("type T = {}u8;", fill("& "))),
        ("generic", format!("type T = {generic}u8{closed};")),
        ("generic list", format!("type T = {keyed}u8{keyed_closed};")),
    ]
}

#[test]
fn long_chains_are_a_warning() {
    for (shape, source) in chains() {
        let warnings = warnings_of(&source);
        assert!(
            warnings.iter().any(|w| w.contains("nesting")),
            "{shape}: {warnings:?}"
        );
    }
}

#[test]
fn the_call_analyses_survive_long_chains() {
    for (_, source) in chains() {
        let tmp = tempfile::tempdir().expect("tempdir");
        scanned(tmp.path(), &source);
        let config = Config::default();
        analyze_with(tmp.path(), &config, None);
        collect_rust_dead_code_exclusions(tmp.path(), &config);
    }
}

/// `body` next to a `use` of a module: its edges and warnings.
pub(crate) fn edges_beside(body: &str) -> (Vec<(String, String)>, Vec<String>) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let source = format!("mod b;\nuse crate::b::X;\n{body}");
    let mut files = scanned(tmp.path(), &source);
    fs::write(tmp.path().join("src/b.rs"), "pub struct X;\n").expect("write");
    files.push(ScannedFile {
        rel_path: "src/b.rs".into(),
        stripped: "b.rs".into(),
        prefix: String::new(),
        node_name: "b.rs".into(),
        lang: "rs",
        extraction: Extraction::default(),
    });
    let (edges, warnings) = edges(tmp.path(), &files).expect("edges");
    (edges.into_iter().map(|e| (e.0, e.1)).collect(), warnings)
}

#[test]
fn long_but_flat_code_parses_with_the_same_edges() {
    let expected = edges_beside("").0;
    assert!(!expected.is_empty());
    let statements = "let a = x.y + 1;\n".repeat(20_000);
    let blocks = "if a { b() }\n".repeat(5_000);
    let bodies = [
        format!("fn f() {{ {statements} }}"),
        format!("fn f() {{ {blocks} }}"),
        format!("const A: &[i32] = &[{}];", "-1, ".repeat(100_000)),
        format!("fn f() {{ m!({}); }}", "a => b.c(), ".repeat(20_000)),
        format!("fn f() {{ a{}; }}", ".b()".repeat(1_000)),
        format!("fn f() {{ if a {{}} {} }}", "else if a {} ".repeat(500)),
        format!("fn f() {{ let _ = [{}]; }}", "x as V<u8>, ".repeat(20_000)),
        format!("fn f() {{ {} }}", "let _: fn() -> u8; ".repeat(5_000)),
        format!(
            "fn f() {{ match x {{ {} }} }}",
            "A | B => 1, ".repeat(20_000)
        ),
    ];
    for body in bodies {
        let start: String = body.chars().take(40).collect();
        let (edges, warnings) = edges_beside(&body);
        assert_eq!(warnings, Vec::<String>::new(), "{start}");
        assert_eq!(edges, expected, "{start}");
    }
}

#[test]
fn the_most_expensive_shapes_just_below_the_limit_parse() {
    let references = "& ".repeat(9_900);
    let generics = "V<".repeat(3_300);
    let closed = ">".repeat(3_300);
    // Inside `<...>`, commas no longer reset `run`: 4 tokens + `<` = 5 per link.
    let keyed = "V<{1},".repeat(1_950);
    let keyed_closed = ">".repeat(1_950);
    for body in [
        format!("type T = {keyed}u8{keyed_closed};"),
        format!("type T = {references}u8;"),
        format!("type T = {generics}u8{closed};"),
        format!("fn f() {{ let _ = {}x; }}", "& ".repeat(9_900)),
        format!("fn f() {{ let _ = {}1; }}", "1+".repeat(4_900)),
    ] {
        assert_eq!(edges_beside(&body).1, Vec::<String>::new());
    }
}

/// Admitted sources as deep as the limits allow, through the entry points
/// that parse with a large stack of their own.
#[test]
fn the_call_entry_points_survive_just_below_the_limit() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let generics = "V<".repeat(3_300);
    let closed = ">".repeat(3_300);
    scanned(tmp.path(), &format!("type T = {generics}u8{closed};"));
    let config = Config::default();
    let report = analyze_rust_calls(tmp.path(), &config);
    assert!(report.diagnostics.iter().all(|d| !d.contains("nesting")));
    collect_rust_exclusions(tmp.path(), &config, &mut DeadCodeEntryPoints::default());
}
