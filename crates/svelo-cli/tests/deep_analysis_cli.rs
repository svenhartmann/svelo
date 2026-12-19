use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;

use assert_cmd::Command;
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/svelo-cli sits two levels below repo root")
        .to_path_buf()
}

fn fixture(rel: &str) -> PathBuf {
    repo_root().join("fixtures/deep-analysis").join(rel)
}

fn svelo(args: &[&str]) -> std::process::Output {
    Command::cargo_bin("svelo")
        .expect("svelo binary")
        .args(args)
        .output()
        .expect("run svelo")
}

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let out = StdCommand::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit_as(root: &Path, email: &str, name: &str, unix_ts: i64, msg: &str) {
    git(root, &["add", "--all"]);
    let date = format!("{unix_ts} +0000");
    let out = StdCommand::new("git")
        .current_dir(root)
        .args(["commit", "--quiet", "-m", msg])
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "commit {msg}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn complex_rust_body(tag: usize) -> String {
    let mut out = format!("// revision {tag}\npub fn evaluate(x: i32, y: i32) -> i32 {{\n");
    out.push_str("    let mut acc = 0;\n");
    for i in 0..8 {
        out.push_str(&format!(
            "    if x > {i} {{\n        if y > {i} {{\n            for k in 0..3 {{\n                if k == 1 && x != y {{\n                    acc += {i};\n                }}\n            }}\n        }}\n    }}\n"
        ));
    }
    out.push_str("    acc\n}\n");
    out
}

fn large_cyclic_rust(other: &str, tag: usize) -> String {
    let mut out = format!("// revision {tag}\nuse crate::{other}::ping;\n");
    out.push_str("pub fn ping(n: i32) -> i32 {\n    if n > 0 { ping(n - 1) } else { 0 }\n}\n");
    for i in 0..65 {
        out.push_str(&format!("pub fn pad_{i}() -> i32 {{ {i} }}\n"));
    }
    out
}

fn build_hotspot_git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "--quiet"]);
    git(
        dir.path(),
        &["config", "user.email", "alice@example.invalid"],
    );
    git(dir.path(), &["config", "user.name", "Alice"]);
    git(dir.path(), &["config", "commit.gpgsign", "false"]);
    write_file(
        dir.path(),
        "svelo.toml",
        "[project]\nsource_roots = [\"src\"]\n[review]\ngit_since = \"2024-01-01\"\n[review.hotspot_thresholds]\nmin_lines = 60\n",
    );
    write_file(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        dir.path(),
        "src/lib.rs",
        "pub mod chronic_solo;\npub mod unstable_a;\npub mod unstable_b;\npub mod clean;\n",
    );
    write_file(dir.path(), "src/clean.rs", "pub fn ok() -> i32 { 1 }\n");

    let day = 86_400i64;
    let base = 1_735_689_600i64;
    let authors = [
        ("alice@example.invalid", "Alice"),
        ("bob@example.invalid", "Bob"),
        ("carol@example.invalid", "Carol"),
    ];
    for i in 0..12 {
        write_file(dir.path(), "src/chronic_solo.rs", &complex_rust_body(i));
        commit_as(
            dir.path(),
            "alice@example.invalid",
            "Alice",
            base + (i as i64) * 11 * day,
            &format!("solo {i}"),
        );
    }
    for i in 0..12 {
        let (email, name) = authors[i % 3];
        write_file(
            dir.path(),
            "src/unstable_a.rs",
            &large_cyclic_rust("unstable_b", i),
        );
        write_file(
            dir.path(),
            "src/unstable_b.rs",
            &large_cyclic_rust("unstable_a", i),
        );
        commit_as(
            dir.path(),
            email,
            name,
            base + 120 * day + (i as i64) * 3600,
            &format!("team {i}"),
        );
    }
    dir
}

#[test]
fn loops_text_and_json_report_hotspots_cycles_n_plus_one_and_coverage() {
    let root = fixture("n-plus-one/python-shop");
    let root_str = root.to_str().unwrap();

    let text_out = svelo(&["loops", root_str, "--format", "text"]);
    assert!(
        text_out.status.success(),
        "loops text failed: {}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text = String::from_utf8(text_out.stdout).unwrap();
    for needle in [
        "outer_nested",
        "transitive=2",
        "recursive_loop_a",
        "recursive_loop_cycle",
        "[sql]",
        "items",
        "line_items",
        "fetch_line_items",
        "php",
        "unmeasured",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }

    let json_out = svelo(&["loops", root_str, "--format", "json"]);
    assert!(
        json_out.status.success(),
        "loops json failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let doc: Value = serde_json::from_slice(&json_out.stdout).expect("valid loops JSON");
    assert_eq!(doc["schema_version"], 1);
    assert!(
        doc["nested_loop_hotspots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "outer_nested"
                && m["local_loop_depth"] == 1
                && m["transitive_loop_depth"] == 2)
    );
    assert!(
        doc["methods"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "recursive_loop_a" && m["in_recursive_loop_cycle"] == true)
    );
    let n1 = doc["n_plus_one_candidates"].as_array().unwrap();
    assert!(
        n1.iter()
            .any(|c| c["kind"] == "sql" && c["target"] == "items")
    );
    assert!(n1.iter().any(|c| c["kind"] == "sql"
        && c["target"] == "line_items"
        && !c["call_chain"].as_array().unwrap().is_empty()));
    assert!(
        doc["language_coverage"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["language"] == "php"
                && c["status"] == "unmeasured"
                && c["measured"] == false)
    );
}

#[test]
fn dead_code_default_include_exported_and_json() {
    let root = fixture("dead-code/python-app");
    let root_str = root.to_str().unwrap();

    let text_out = svelo(&["dead-code", root_str, "--format", "text"]);
    assert!(
        text_out.status.success(),
        "dead-code text failed: {}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text = String::from_utf8(text_out.stdout).unwrap();
    let lower = text.to_ascii_lowercase();
    assert!(text.contains("_orphan_format"), "{text}");
    assert!(
        !text.contains("ExportedUtility"),
        "exported hidden by default:\n{text}"
    );
    assert!(text.contains("unresolved_calls="), "{text}");
    assert!(lower.contains("reflection"), "{text}");
    assert!(lower.contains("dynamic dispatch"), "{text}");

    let exp_out = svelo(&[
        "dead-code",
        root_str,
        "--include-exported",
        "--format",
        "text",
    ]);
    assert!(
        exp_out.status.success(),
        "dead-code --include-exported text failed: {}",
        String::from_utf8_lossy(&exp_out.stderr)
    );
    let exp_text = String::from_utf8(exp_out.stdout).unwrap();
    assert!(exp_text.contains("_orphan_format"), "{exp_text}");
    assert!(exp_text.contains("ExportedUtility"), "{exp_text}");
    assert!(exp_text.contains("public_api"), "{exp_text}");

    let json_default = svelo(&["dead-code", root_str, "--format", "json"]);
    assert!(json_default.status.success());
    let doc_default: Value = serde_json::from_slice(&json_default.stdout).unwrap();
    assert_eq!(doc_default["schema_version"], 1);
    assert!(
        doc_default["internal_unreferenced"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "_orphan_format")
    );
    assert!(
        doc_default.get("exported_unreferenced").is_none()
            || doc_default["exported_unreferenced"]
                .as_array()
                .unwrap()
                .is_empty(),
        "default JSON should omit exported_unreferenced: {doc_default}"
    );
    assert!(
        doc_default["language_coverage"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["language"] == "python" && c["unresolved_calls"].is_u64())
    );

    let json_exp = svelo(&[
        "dead-code",
        root_str,
        "--include-exported",
        "--format",
        "json",
    ]);
    assert!(json_exp.status.success());
    let doc_exp: Value = serde_json::from_slice(&json_exp.stdout).unwrap();
    assert!(
        doc_exp["exported_unreferenced"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "ExportedUtility")
    );
}

#[test]
fn hotspots_profiles_text_and_json_and_plain_hotspots_unchanged() {
    let repo = build_hotspot_git_repo();
    let root_str = repo.path().to_str().unwrap();
    assert_hotspots_profiles(root_str);

    // Without --profiles, existing hotspots output keeps its original contract.
    let plain_text = svelo(&["hotspots", root_str, "--format", "text"]);
    assert!(plain_text.status.success());
    let plain_str = String::from_utf8(plain_text.stdout).unwrap();
    assert!(plain_str.starts_with("Review priorities"), "{plain_str}");

    let plain_json = svelo(&["hotspots", root_str, "--format", "json"]);
    assert!(plain_json.status.success());
    let plain_doc: Value = serde_json::from_slice(&plain_json.stdout).unwrap();
    assert!(plain_doc.get("nodes").is_some(), "{plain_doc}");
    assert!(plain_doc.get("total").is_some(), "{plain_doc}");
    assert!(plain_doc.get("profiles").is_none(), "{plain_doc}");
}

fn assert_hotspots_profiles(root_str: &str) {
    let text_out = svelo(&["hotspots", root_str, "--profiles", "--format", "text"]);
    assert!(
        text_out.status.success(),
        "hotspots --profiles text failed: {}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text = String::from_utf8(text_out.stdout).unwrap();
    for needle in [
        "chronic_solo.rs",
        "bus_factor_risk",
        "chronic_hotspot",
        "unstable_a.rs",
        "unstable_module",
        "dimensions:",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }

    let json_out = svelo(&[
        "hotspots",
        root_str,
        "--profiles",
        "--with-complexity",
        "--format",
        "json",
    ]);
    assert!(
        json_out.status.success(),
        "hotspots --profiles json failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let doc: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(doc["schema_version"], 1);
    let profiles = doc["profiles"].as_array().unwrap();
    let solo = profiles
        .iter()
        .find(|p| p["node"] == "chronic_solo.rs")
        .expect("chronic_solo profile");
    let solo_arch: Vec<&str> = solo["archetypes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(solo_arch.contains(&"bus_factor_risk"), "{solo}");
    assert!(solo_arch.contains(&"chronic_hotspot"), "{solo}");
    assert!(profiles.iter().any(|p| {
        p["node"] == "unstable_a.rs"
            && p["archetypes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == "unstable_module")
    }));
}

#[test]
fn services_coupling_text_and_json_and_plain_services_unchanged() {
    let root = fixture("service-coupling/direct-self-call");
    let root_str = root.to_str().unwrap();

    let text_out = svelo(&["services", root_str, "--coupling", "--format", "text"]);
    assert!(
        text_out.status.success(),
        "services --coupling text failed: {}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text = String::from_utf8(text_out.stdout).unwrap();
    for needle in [
        "Service coupling",
        "self-call",
        "compose.yaml::orders",
        "compose.yaml::billing",
        "instability=1.00",
        "self_calls=2",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }

    let json_out = svelo(&["services", root_str, "--coupling", "--format", "json"]);
    assert!(
        json_out.status.success(),
        "services --coupling json failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let doc: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["self_calls"].as_array().unwrap().len(), 2);
    assert!(
        doc["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["from_service"] == "compose.yaml::orders"
                && p["to_service"] == "compose.yaml::billing")
    );
    assert!(
        doc["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["service"] == "compose.yaml::orders"
                && m["self_call_count"] == 2
                && m["fan_out"] == 1)
    );

    // Without --coupling, existing services output stays unchanged.
    let plain_text = svelo(&["services", root_str, "--format", "text"]);
    assert!(plain_text.status.success());
    let plain_str = String::from_utf8(plain_text.stdout).unwrap();
    assert!(plain_str.contains("Services:"), "{plain_str}");
    assert!(plain_str.contains("Monorepo:"), "{plain_str}");

    let plain_json = svelo(&["services", root_str, "--format", "json"]);
    assert!(plain_json.status.success());
    let plain_doc: Value = serde_json::from_slice(&plain_json.stdout).unwrap();
    assert!(plain_doc.get("services").is_some(), "{plain_doc}");
    assert!(plain_doc.get("dependencies").is_some(), "{plain_doc}");
    assert!(plain_doc.get("pairs").is_none(), "{plain_doc}");
}

#[test]
fn invalid_format_flag_exits_with_usage_code_2() {
    let shop = fixture("n-plus-one/python-shop");
    let app = fixture("dead-code/python-app");
    let svc = fixture("service-coupling/direct-self-call");
    let cases: [Vec<&str>; 4] = [
        vec!["loops", shop.to_str().unwrap(), "--format", "sarif"],
        vec!["dead-code", app.to_str().unwrap(), "--format", "mermaid"],
        vec![
            "hotspots",
            app.to_str().unwrap(),
            "--profiles",
            "--format",
            "sarif",
        ],
        vec![
            "services",
            svc.to_str().unwrap(),
            "--coupling",
            "--format",
            "sarif",
        ],
    ];
    for args in &cases {
        let out = svelo(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {args:?}, got {:?} stderr={stderr}",
            out.status.code()
        );
        assert!(
            stderr.contains("usage error:") && stderr.contains("--format"),
            "expected format usage error for {args:?}, got: {stderr}"
        );
    }
}
