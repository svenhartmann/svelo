// One test binary for the crate; every other tests/*.rs is a `mod` below.
// Guard: a file not listed here (and not its own [[test]]) is never compiled.

mod devtools;
mod fos;
mod http;
mod inference;
mod json;
mod neural_queries;
mod pydsl;
mod quality;
mod serverless;
mod spring;
mod string_bodies;
mod synonyms;
mod terraform_names;
mod terraform_other;
mod ts_bodies;
mod unread_forms;
mod vector_embedded;
mod vector_fields;
mod yaml_limit;

#[test]
fn every_test_file_is_registered_in_all_rs() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    let all = include_str!("all.rs");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(dir.join("tests")).unwrap() {
        let path = entry.unwrap().path();
        // A `tests/<dir>/main.rs` is a test binary only when Cargo.toml lists it; with
        // `autotests = false` an unlisted one would silently never run.
        let main = path.join("main.rs");
        if main.is_file() {
            let dir_name = path.file_name().unwrap().to_str().unwrap();
            if !manifest.contains(&format!("path = \"tests/{dir_name}/main.rs\"")) {
                missing.push(format!("{dir_name}/main.rs"));
            }
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_str().unwrap().to_string();
        let own_binary = manifest.contains(&format!("path = \"tests/{stem}.rs\""));
        if stem != "all" && !own_binary && !all.contains(&format!("\nmod {stem};\n")) {
            missing.push(stem);
        }
    }
    assert!(
        missing.is_empty(),
        "tests/*.rs not listed as `mod` in tests/all.rs: {missing:?}"
    );
}
