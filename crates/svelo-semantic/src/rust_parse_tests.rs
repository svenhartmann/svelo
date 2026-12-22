//! Deeply nested Rust sources are reported, never parsed into a stack overflow.

use std::fs;
use std::path::Path;
use std::time::Instant;

use svelo_core::Config;
use svelo_extract::Extraction;

use crate::rust_calls::{analyze_with, collect_rust_dead_code_exclusions};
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

fn warnings_of(source: &str) -> Vec<String> {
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
