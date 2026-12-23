//! A `{}` group ends no chain: only the start of a statement, item or arm does.
//! Paths and `raw` evidence are bounded, so imports cost no square of the file.

use std::fmt::Write as _;

use crate::rust_imports::{
    GlobLimits, MAX_GLOB_ALIASES, MAX_GLOB_STEPS, edges, resolve_files,
    resolve_files_with_glob_limit,
};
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

fn repeated_glob_source(n: usize) -> String {
    let mut source = String::from("mod m {\n");
    for i in 0..n {
        let _ = writeln!(source, "    pub fn f{i}() {{}}");
    }
    source.push_str("}\n");
    for _ in 0..n {
        source.push_str("use m::*;\n");
    }
    source
}

#[test]
fn repeated_glob_imports_are_not_quadratic() {
    let small_tmp = tempfile::tempdir().expect("tempdir");
    let small_files = scanned(small_tmp.path(), &repeated_glob_source(150));
    let large_tmp = tempfile::tempdir().expect("tempdir");
    let large_files = scanned(large_tmp.path(), &repeated_glob_source(600));
    let (small, large) = crate::rust_parse::on_large_stack(|| {
        svelo_test_support::test_clock::fastest_pair(
            3,
            || {
                resolve_files(small_tmp.path(), &small_files, None).expect("edges");
            },
            || {
                resolve_files(large_tmp.path(), &large_files, None).expect("edges");
            },
        )
    })
    .expect("thread");
    assert!(
        small >= svelo_test_support::test_clock::MIN_SMALL_SECS,
        "small {small:.4}s"
    );
    // 4x the definitions and 4x the repeated globs: linear is ~4, quadratic ~16.
    let ratio = large / small;
    assert!(
        ratio < 8.0,
        "ratio {ratio:.1} (small {small:.4}s, large {large:.4}s)"
    );
}

#[test]
fn glob_chains_and_ambiguity_resolve_like_rust() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let files = [
        (
            "src/lib.rs",
            "lib.rs",
            "mod a;\nmod b;\nmod c;\nmod d;\n#[path = \"x1.rs\"]\nmod dup;\n#[path = \"x2.rs\"]\nmod dup;\nmod consumer;\n",
        ),
        ("src/c.rs", "c.rs", "pub struct X;\n"),
        ("src/b.rs", "b.rs", "pub use crate::c::*;\n"),
        ("src/a.rs", "a.rs", "pub use crate::b::*;\nuse self::*;\n"),
        ("src/d.rs", "d.rs", "use crate::a::X;\n"),
        ("src/x1.rs", "x1.rs", "pub use crate::c::*;\n"),
        ("src/x2.rs", "x2.rs", "pub use crate::c::*;\n"),
        ("src/consumer.rs", "consumer.rs", "use crate::dup::X;\n"),
    ];
    std::fs::create_dir_all(tmp.path().join("src")).expect("mkdir");
    let scanned_files: Vec<_> = files
        .iter()
        .map(|(rel, stripped, content)| {
            std::fs::write(tmp.path().join(rel), content).expect("write");
            crate::scanned_file::ScannedFile {
                rel_path: (*rel).into(),
                stripped: (*stripped).into(),
                prefix: String::new(),
                node_name: (*stripped).into(),
                lang: "rs",
                extraction: svelo_extract::Extraction::default(),
            }
        })
        .collect();
    let (found, warnings) = edges(tmp.path(), &scanned_files).expect("edges");
    let pairs: Vec<_> = found
        .iter()
        .map(|(f, t, _)| (f.as_str(), t.as_str()))
        .collect();
    assert!(
        pairs.contains(&("d.rs", "a.rs")),
        "missing chained glob edge: {pairs:?}"
    );
    assert!(
        !pairs.iter().any(|(f, _)| *f == "consumer.rs"),
        "ambiguous two-file glob alias must not resolve: {pairs:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("crate::dup::X")),
        "expected unresolved warning for ambiguous alias: {warnings:?}"
    );
}

#[test]
fn glob_alias_limit_emits_warning_and_keeps_explicit_edges() {
    const {
        assert!(MAX_GLOB_ALIASES >= 6_000_000);
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut lib = String::from("mod b;\nuse crate::b::X;\nmod m {\n");
    for i in 0..10 {
        let _ = writeln!(lib, "    pub fn f{i}() {{}}");
    }
    lib.push_str("}\n");
    for i in 0..3 {
        let _ = writeln!(lib, "mod a{i} {{ use super::m::*; }}");
    }
    let mut files = scanned(tmp.path(), &lib);
    std::fs::write(tmp.path().join("src/b.rs"), "pub struct X;\n").expect("write");
    files.push(crate::scanned_file::ScannedFile {
        rel_path: "src/b.rs".into(),
        stripped: "b.rs".into(),
        prefix: String::new(),
        node_name: "b.rs".into(),
        lang: "rs",
        extraction: svelo_extract::Extraction::default(),
    });
    let (found, warnings) = crate::rust_parse::on_large_stack(|| {
        resolve_files_with_glob_limit(tmp.path(), &files, None, 20)
    })
    .expect("thread")
    .expect("resolve")
    .expect("no deadline");
    assert!(
        warnings.iter().any(|w| w
            .contains("Rust import analysis stopped expanding glob imports in lib.rs")
            && w.contains("20")),
        "expected glob-limit warning: {warnings:?}"
    );
    assert!(
        found.iter().any(|(f, t, _)| f == "lib.rs" && t == "b.rs"),
        "explicit edge must survive glob limit: {found:?}"
    );
    let (at_cap_edges, at_cap_warnings) = crate::rust_parse::on_large_stack(|| {
        resolve_files_with_glob_limit(tmp.path(), &files, None, 30)
    })
    .expect("thread")
    .expect("resolve")
    .expect("no deadline");
    assert_eq!(at_cap_warnings, Vec::<String>::new());
    assert!(
        at_cap_edges
            .iter()
            .any(|(f, t, _)| f == "lib.rs" && t == "b.rs")
    );
}

#[test]
fn commas_inside_generics_do_not_reset_chain_weight() {
    let assign = format!("fn f() {{ {}1; }}", "a::<_,_> = ".repeat(1_500));
    let hrtb = format!("type T = {}();", "for<'a,'b> fn() -> ".repeat(1_500));
    for (name, source) in [("turbofish assign", assign), ("hrtb fn chain", hrtb)] {
        let warnings = warnings_of(&source);
        assert!(
            warnings.iter().any(|w| w.contains("nesting")),
            "{name}: {warnings:?}"
        );
    }
}

#[test]
fn turbofish_paths_past_the_limit_are_a_warning() {
    let source = format!("fn f() {{ let _ = crate::{}a; }}", "a::<_,_>::".repeat(200));
    let warnings = warnings_of(&source);
    assert!(
        warnings.iter().any(|w| w.contains("nesting")),
        "turbofish path: {warnings:?}"
    );
    let ok = "fn f() { let _ = Box::<dyn Fn() -> i32>::new; }";
    assert_eq!(warnings_of(ok), Vec::<String>::new());
}

#[test]
fn comparison_and_generic_paths_stay_within_limits() {
    let segs = "a::".repeat(200);
    let long = "a".repeat(2_000);
    let const_turbofish = "a::<{ 1 }>::".repeat(200);
    let cases = [
        (
            "after comparison long path",
            format!("fn f() {{ if a < b {{}} let _ = crate::{segs}a; }}"),
        ),
        (
            "after comparison long ident",
            format!("fn f() {{ if a < b {{}} use {long}::{{b, c}}; }}"),
        ),
        (
            "long path inside generics",
            format!("fn f() {{ let _ = a::<b::{segs}c>::d; }}"),
        ),
        (
            "const generic turbofish path",
            format!("fn f() {{ let _ = crate::{const_turbofish}a; }}"),
        ),
    ];
    for (name, source) in cases {
        let warnings = warnings_of(&source);
        assert!(
            warnings.iter().any(|w| w.contains("nesting")),
            "{name}: {warnings:?}"
        );
    }
    let (found, warnings) = edges_beside("fn f() { if a < b {} use crate::b::X; }");
    assert_eq!(warnings, Vec::<String>::new());
    assert!(!found.is_empty());
}

fn opaque_chain_source(n: usize) -> String {
    let mut src = String::from("mod target {}\nmod m0 { pub use ext_crate::*; }\n");
    for i in 1..12 {
        let prev = i - 1;
        let _ = writeln!(src, "mod m{i} {{ pub use super::m{prev}::*; }}");
    }
    src.push_str("mod holder {\n");
    for _ in 0..n {
        src.push_str("    use ext::bar;\n");
    }
    src.push_str("    use crate::target as bar;\n");
    for _ in 0..n {
        src.push_str("    pub use bar::*;\n");
    }
    src.push_str("}\n");
    src
}

#[test]
fn opaque_glob_propagation_is_not_quadratic() {
    let small_tmp = tempfile::tempdir().expect("tempdir");
    let small_files = scanned(small_tmp.path(), &opaque_chain_source(400));
    let large_tmp = tempfile::tempdir().expect("tempdir");
    let large_files = scanned(large_tmp.path(), &opaque_chain_source(1_600));
    let (small, large) = crate::rust_parse::on_large_stack(|| {
        svelo_test_support::test_clock::fastest_pair(
            3,
            || {
                resolve_files(small_tmp.path(), &small_files, None).expect("edges");
            },
            || {
                resolve_files(large_tmp.path(), &large_files, None).expect("edges");
            },
        )
    })
    .expect("thread");
    assert!(
        small >= svelo_test_support::test_clock::MIN_SMALL_SECS,
        "small {small:.4}s"
    );
    let ratio = large / small;
    assert!(
        ratio < 8.0,
        "ratio {ratio:.1} (small {small:.4}s, large {large:.4}s)"
    );
}

fn glob_step_fixture(root: &std::path::Path) -> Vec<crate::scanned_file::ScannedFile> {
    let mut m_src = String::from("pub use crate::c7::*;\n");
    for i in 0..20 {
        let _ = writeln!(m_src, "pub fn f{i}() {{}}");
    }
    let mut lib = String::from("mod m;\nmod b;\nuse crate::b::X;\nmod c0 { pub fn k0() {} }\n");
    for i in 1..8 {
        let _ = writeln!(
            lib,
            "mod c{i} {{ pub fn k{i}() {{}} pub use super::c{}::*; }}",
            i - 1
        );
    }
    let mut extra = vec![
        ("src/m.rs".into(), "m.rs".into(), m_src),
        ("src/b.rs".into(), "b.rs".into(), "pub struct X;\n".into()),
    ];
    for i in 0..6 {
        let _ = writeln!(lib, "#[path = \"g{i}.rs\"]\nmod dst;");
        extra.push((
            format!("src/g{i}.rs"),
            format!("g{i}.rs"),
            "pub use crate::m::*;\n".into(),
        ));
    }
    let mut files = scanned(root, &lib);
    for (rel, stripped, body) in extra {
        std::fs::write(root.join(&rel), body).expect("write");
        files.push(crate::scanned_file::ScannedFile {
            rel_path: rel,
            node_name: stripped.clone(),
            stripped,
            prefix: String::new(),
            lang: "rs",
            extraction: svelo_extract::Extraction::default(),
        });
    }
    files
}

#[test]
fn glob_step_limit_emits_warning_when_many_targets_stay_below_alias_cap() {
    const {
        assert!(MAX_GLOB_STEPS >= 24_000_000);
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let files = glob_step_fixture(tmp.path());
    let run = |steps| {
        let limits = GlobLimits {
            aliases: 1_000,
            steps,
        };
        crate::rust_parse::on_large_stack(|| {
            resolve_files_with_glob_limit(tmp.path(), &files, None, limits)
        })
        .expect("thread")
        .expect("resolve")
        .expect("no deadline")
    };
    let (found, warnings) = run(60);
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("stopped expanding glob imports") && w.contains("60")),
        "expected glob-step-limit warning: {warnings:?}"
    );
    assert!(found.iter().any(|(f, t, _)| f == "lib.rs" && t == "b.rs"));
    assert_eq!(run(450).1, Vec::<String>::new());
}
