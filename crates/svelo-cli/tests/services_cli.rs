use serde_json::Value;
use std::{fs, process::Command};

fn compose_project(api_cycle: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for context in ["api", "worker"] {
        fs::create_dir(dir.path().join(context)).unwrap();
    }
    let endpoint = if api_cycle {
        "http://api:8080"
    } else {
        "https://external.example"
    };
    fs::write(dir.path().join("compose.yaml"), format!(
        "services:\n  api:\n    build: ./api\n    environment:\n      WORKER_URL: http://worker:8080\n    depends_on: [worker]\n  worker:\n    build: ./worker\n    environment:\n      API_URL: {endpoint}\n    depends_on: [api]\n"
    )).unwrap();
    // Services discovery is independent of the import-analysis configuration.
    fs::write(
        dir.path().join("svelo.toml"),
        "not a valid TOML document = [",
    )
    .unwrap();
    dir
}

#[test]
fn services_finds_configured_api_cycles_without_source_roots() {
    let dir = compose_project(true);
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(["services", "--format", "json", "--fail-on-found"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["monorepo"], true);
    assert_eq!(value["services"].as_array().unwrap().len(), 2);
    let cycles = value["cycles"].as_array().unwrap();
    assert!(
        cycles
            .iter()
            .any(|cycle| cycle["kind"] == "configured_http")
    );
    assert!(cycles.iter().any(|cycle| cycle["kind"] == "startup"));
    assert_eq!(value["dependencies"].as_array().unwrap().len(), 4);
    assert!(
        !dir.path().join(".svelo").exists(),
        "service discovery must not invoke the import graph pipeline"
    );
}

#[test]
fn services_startup_cycles_do_not_fail_the_configured_api_gate() {
    let dir = compose_project(false);
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(["services", "--fail-on-found"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Configured HTTP cycle groups: 0"), "{text}");
    assert!(text.contains("Startup cycle groups: 1"), "{text}");
    assert!(text.contains("not observed runtime calls"), "{text}");
}

#[test]
fn services_quiet_preserves_exit_code_and_rejects_foreign_formats() {
    let dir = compose_project(true);
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(["services", "--fail-on-found", "--quiet"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(["services", "--format", "sarif"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn services_reports_manifest_apps_and_tools_without_compose_or_source_analysis() {
    let dir = tempfile::tempdir().unwrap();
    for (folder, name) in [
        ("functions/search", "search"),
        ("functions/import", "import"),
    ] {
        let path = dir.path().join(folder);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("pom.xml"), format!("<project><modelVersion>4.0.0</modelVersion><artifactId>{name}</artifactId><build><plugins><plugin><groupId>com.microsoft.azure</groupId><artifactId>azure-functions-maven-plugin</artifactId></plugin></plugins></build></project>")).unwrap();
    }
    fs::create_dir(dir.path().join("tests")).unwrap();
    fs::write(dir.path().join("tests/package.json"), r#"{"name":"browser-tests","scripts":{"dev":"playwright test --ui","test":"playwright test"},"devDependencies":{"@playwright/test":"1.0.0"}}"#).unwrap();
    for format in ["json", "text"] {
        let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
            .args(["services", "--format", format, "--fail-on-found"])
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if format == "json" {
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["monorepo"], true);
            assert_eq!(report["projects"].as_array().unwrap().len(), 3);
            assert_eq!(report["services"].as_array().unwrap().len(), 2);
            assert!(
                report["dependencies"].as_array().unwrap().is_empty(),
                "shared libraries do not prove API calls"
            );
            assert!(
                report["services"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|service| service["project"].is_string())
            );
        } else {
            let text = String::from_utf8(output.stdout).unwrap();
            assert!(text.contains("Projects: 3"), "{text}");
            assert!(
                text.contains("application") && text.contains("tooling"),
                "{text}"
            );
            assert!(
                text.contains("functions/search") && text.contains("tests/package.json"),
                "{text}"
            );
        }
    }
    assert!(
        !dir.path().join(".svelo").exists(),
        "read-only inventory must not build or scan imports"
    );
}

#[test]
fn services_text_reports_shared_databases_without_failing_the_gate() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("compose.yaml"),
        "services:\n  orders:\n    environment: {DATABASE_URL: 'postgres://u:hunter2@db/shop'}\n  billing:\n    environment: {DB_HOST: db, DB_NAME: shop}\n  db:\n    image: postgres:16\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(["services", "--fail-on-found"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains(
            "shared database: compose.yaml::db database shop: compose.yaml::billing, compose.yaml::orders"
        ),
        "{text}"
    );
    assert!(text.contains("do not prove runtime use"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
}

fn run_services(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg("services")
        .args(args)
        .output()
        .unwrap()
}

const ES_INFRA: &str = "../../fixtures/es-set/infra";
const ES_ADAPTER: &str = "../../fixtures/es-set/adapter";
const ES_SET: &str = "../../fixtures/es-set/search.svelo-set.toml";

fn stdout_of(args: &[&str]) -> String {
    let out = run_services(args);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn services_two_paths_merge_the_search_model_with_origins_in_text() {
    let text = stdout_of(&[ES_INFRA, ES_ADAPTER]);
    assert!(text.contains("project set: infra, adapter"), "{text}");
    assert!(text.contains(" [from infra]"), "{text}");
    assert!(text.contains(" [from infra, adapter]"), "{text}");
    assert!(!text.contains("undeclared_index"), "{text}");
}

#[test]
fn services_two_paths_merge_the_search_model_with_origins_in_json() {
    let out = stdout_of(&["--format", "json", ES_INFRA, ES_ADAPTER]);
    let value: Value = serde_json::from_str(&out).unwrap();
    let es = &value["elasticsearch"];
    assert_eq!(es["projects"], serde_json::json!(["infra", "adapter"]));
    assert!(
        es["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a.get("origins").is_some())
    );
    assert!(!out.contains("undeclared_index"));
}

#[test]
fn services_set_file_equals_the_path_list() {
    for format in ["text", "json"] {
        let paths = stdout_of(&["--format", format, ES_INFRA, ES_ADAPTER]);
        let set = stdout_of(&["--format", format, "--set", ES_SET]);
        // The root line differs by construction; everything else must match.
        let strip = |s: &str| {
            s.lines()
                .filter(|l| !l.contains("\"root\"") && !l.contains("/fixtures/"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(strip(&paths), strip(&set), "{format}");
    }
}

#[test]
fn services_set_with_paths_is_a_usage_error() {
    for args in [
        &["--set", ES_SET, ES_INFRA][..],
        &[ES_INFRA, "--set", ES_SET][..],
    ] {
        let out = run_services(args);
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("--set"));
    }
}

#[test]
fn services_invalid_sets_report_errors_without_file_contents() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.svelo-set.toml");
    fs::write(&bad, "name = \"SECRET-VALUE\"\nbogus = [\n").unwrap();
    let one = dir.path().join("one.svelo-set.toml");
    fs::write(&one, "name = \"SECRET-VALUE\"\nprojects = [\".\"]\n").unwrap();
    for file in [bad, one, dir.path().join("missing.toml")] {
        let out = run_services(&["--set", file.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(3));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains(file.file_name().unwrap().to_str().unwrap()),
            "{err}"
        );
        assert!(!err.contains("SECRET-VALUE"), "{err}");
    }
}

#[test]
fn services_single_path_output_has_no_set_markers() {
    let text = stdout_of(&[ES_ADAPTER]);
    assert!(
        !text.contains("project set:") && !text.contains("[from "),
        "{text}"
    );
}

#[test]
fn services_help_shows_paths_and_set() {
    let text = stdout_of_help();
    assert!(text.contains("[PFAD]..."), "{text}");
    assert!(text.contains("--set <DATEI>"), "{text}");
}

fn stdout_of_help() -> String {
    let out = run_services(&["--help"]);
    String::from_utf8(out.stdout).unwrap()
}
