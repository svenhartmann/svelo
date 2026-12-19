//! Helpers shared by the service test targets (`service_tables`, `service_readers`).
#![allow(dead_code)]
use std::{fs, path::Path};
use svelo_engine::core::ServiceTopology;

pub fn put(root: &Path, path: &str, text: &str) {
    let p = root.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

pub fn tables(report: &ServiceTopology, service: &str) -> Vec<String> {
    let mut out: Vec<String> = report
        .datastores
        .tables
        .iter()
        .filter(|t| t.service == service)
        .map(|t| t.name.clone())
        .collect();
    out.sort();
    out
}

pub fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sql-datastores/08")
        .join(name)
}

/// One service `a` on one database; `url` names the engine, `image` the server.
pub fn sql_site(url: &str, image: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "compose.yaml",
        &format!(
            "services:\n  a:\n    build: ./a\n    environment:\n      DATABASE_URL: {url}\n  db:\n    image: {image}\n"
        ),
    );
    for (to, from) in files {
        put(
            root,
            &format!("a/{to}"),
            &fs::read_to_string(fixture(from)).unwrap(),
        );
    }
    dir
}

pub fn pg_site(files: &[(&str, &str)]) -> tempfile::TempDir {
    sql_site("postgres://u:p@db:5432/shop", "postgres:16", files)
}

pub fn strings(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|s| s.as_str().unwrap().to_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

/// (kind, schema, name, tables, first evidence line) per object of the service, as listed.
pub fn objects(report: &ServiceTopology) -> Vec<(String, String, String, Vec<String>, u64)> {
    let all = serde_json::to_value(&report.datastores).unwrap();
    all["objects"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|o| o["service"] == "compose.yaml::a")
        .map(|o| {
            (
                o["kind"].as_str().unwrap().to_owned(),
                o["schema"].as_str().unwrap_or("").to_owned(),
                o["name"].as_str().unwrap().to_owned(),
                strings(&o["tables"]),
                o["evidence"][0]["line"].as_u64().unwrap(),
            )
        })
        .collect()
}

pub fn object_of(
    report: &ServiceTopology,
    name: &str,
) -> (String, String, String, Vec<String>, u64) {
    objects(report)
        .into_iter()
        .find(|o| o.2 == name)
        .unwrap_or_else(|| panic!("no object {name}: {:?}", objects(report)))
}

/// `table mode @line` of the accesses of one service.
pub fn accesses_of(report: &ServiceTopology, service: &str) -> Vec<String> {
    let mut out: Vec<String> = report
        .datastores
        .accesses
        .iter()
        .filter(|a| a.service == service)
        .map(|a| {
            let json = serde_json::to_value(a).unwrap();
            format!(
                "{} {} @{}",
                a.table,
                json["mode"].as_str().unwrap(),
                json["evidence"][0]["line"]
            )
        })
        .collect();
    out.sort();
    out
}

pub fn count_diagnostics(report: &ServiceTopology, text: &str) -> usize {
    report
        .diagnostics
        .iter()
        .filter(|d| d.service.as_deref() == Some("a") && d.message.contains(text))
        .count()
}
