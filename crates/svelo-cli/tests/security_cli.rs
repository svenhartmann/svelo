//! The CLI adapter stores dependency-advisory snapshots without analyzing source code.
#![cfg(unix)]
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::{TempDir, tempdir};

fn fixture() -> (TempDir, TempDir) {
    let root = tempdir().unwrap();
    fs::write(root.path().join("Cargo.lock"), "version = 4\n[[package]]\nname = 'demo-dep'\nversion = '1.0.0'\nsource = 'registry+https://github.com/rust-lang/crates.io-index'\n").unwrap();
    let bin = tempdir().unwrap();
    let scanner = bin.path().join("trivy");
    fs::write(&scanner, r#"#!/bin/sh
if [ "$SVELO_TEST_FAIL" = 1 ]; then echo 'fixture scanner unavailable' >&2; exit 2; fi
case "$1" in
  version) printf '%s\n' '{"Version":"0.76.0","VulnerabilityDB":{"UpdatedAt":"2026-10-27T08:00:00Z"}}';;
  *) printf '%s\n' '{"SchemaVersion":2,"CreatedAt":"2026-10-27T09:00:00Z","Results":[{"Target":"Cargo.lock","Class":"lang-pkgs","Type":"cargo","Packages":[{"Name":"demo-dep","Version":"1.0.0"}],"Vulnerabilities":[{"VulnerabilityID":"CVE-2026-11111","PkgName":"demo-dep","InstalledVersion":"1.0.0","FixedVersion":"1.0.1","Severity":"HIGH","Title":"Synthetic test advisory","PrimaryURL":"https://example.invalid/advisory/CVE-2026-11111"}]}]}' ;;
esac
"#).unwrap();
    fs::set_permissions(scanner, fs::Permissions::from_mode(0o700)).unwrap();
    (root, bin)
}
fn run(root: &Path, bin: &Path, args: &[&str], fail: bool) -> std::process::Output {
    Command::new(assert_cmd::cargo::cargo_bin!("svelo"))
        .current_dir(bin)
        .arg("security")
        .arg(root)
        .args(args)
        .env("PATH", bin)
        .env("SVELO_TEST_FAIL", if fail { "1" } else { "0" })
        .output()
        .unwrap()
}
fn data(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}; stderr {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}
#[test]
fn missing_cached_scan_is_explicit_and_never_a_successful_gate() {
    let (root, bin) = fixture();
    let result = run(
        root.path(),
        bin.path(),
        &["--cached", "--format", "json"],
        false,
    );
    assert_eq!(
        result.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(data(&result)["status"], "not_scanned");
    assert!(!root.path().join(".svelo/security.json").exists());
    assert!(!root.path().join(".svelo/cache.json").exists());
}
#[test]
fn fresh_scan_saves_in_analyzed_project_and_gate_counts_real_findings() {
    let (root, bin) = fixture();
    let result = run(root.path(), bin.path(), &["--format", "json"], false);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report = data(&result);
    assert_eq!(report["status"], "ready");
    assert_eq!(report["packages_scanned"], 1);
    assert_eq!(report["findings"][0]["id"], "CVE-2026-11111");
    assert_eq!(report["findings"][0]["fixed_version"], "1.0.1");
    assert_eq!(
        serde_json::from_slice::<Value>(
            &fs::read(root.path().join(".svelo/security.json")).unwrap()
        )
        .unwrap(),
        report
    );
    assert!(!bin.path().join(".svelo/security.json").exists());
    assert!(
        !root.path().join(".svelo/cache.json").exists(),
        "dependency-only scan must not require source extraction"
    );
    assert!(
        fs::read_to_string(root.path().join(".svelo/.gitignore"))
            .unwrap()
            .contains("/security.json")
    );
    let result = run(
        root.path(),
        bin.path(),
        &["--cached", "--fail-on-found", "--quiet"],
        true,
    );
    assert_eq!(
        result.status.code(),
        Some(1),
        "cached mode must not execute the failing scanner"
    );
    assert!(result.stdout.is_empty());
}
#[test]
fn failure_preserves_snapshot_and_changed_dependencies_mark_it_stale() {
    let (root, bin) = fixture();
    assert!(
        run(root.path(), bin.path(), &["--quiet"], false)
            .status
            .success()
    );
    let before = fs::read(root.path().join(".svelo/security.json")).unwrap();
    let result = run(root.path(), bin.path(), &["--quiet"], true);
    assert_eq!(result.status.code(), Some(3));
    assert_eq!(
        fs::read(root.path().join(".svelo/security.json")).unwrap(),
        before
    );
    fs::write(root.path().join("Cargo.lock"), "version = 4\n").unwrap();
    let result = run(
        root.path(),
        bin.path(),
        &["--cached", "--format", "json", "--fail-on-found"],
        false,
    );
    assert_eq!(result.status.code(), Some(3));
    let report = data(&result);
    assert_eq!(report["status"], "stale");
    assert_eq!(report["findings"].as_array().unwrap().len(), 1);
}
#[test]
fn scanner_specific_options_and_unsupported_formats_fail_before_scanning() {
    let (root, bin) = fixture();
    for args in [vec!["--format", "html"], vec!["--cached", "--offline"]] {
        let result = run(root.path(), bin.path(), &args, false);
        assert_eq!(result.status.code(), Some(2));
        assert!(!root.path().join(".svelo/security.json").exists());
    }
}
fn with_credentials() -> (TempDir, TempDir) {
    let (root, bin) = fixture();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/01");
    for name in ["appsettings.json", ".env", "Wrapped.java"] {
        fs::copy(source.join(name), root.path().join(name)).unwrap();
    }
    (root, bin)
}
fn all_output(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
#[test]
fn text_lists_configuration_findings_without_credentials() {
    let (root, bin) = with_credentials();
    let result = run(root.path(), bin.path(), &[], false);
    assert_eq!(result.status.code(), Some(0), "{}", all_output(&result));
    let text = all_output(&result);
    assert!(text.contains("Configuration findings: "), "{text}");
    assert!(
        text.lines()
            .any(|line| line.starts_with("appsettings.json:")
                && line.contains("hardcoded-connection-credentials")
                && line.contains("Password")),
        "{text}"
    );
    assert!(
        !text.contains("DUMMYPW") && !text.contains("DUMMYUSER"),
        "{text}"
    );
}
#[test]
fn json_and_cached_reads_carry_configuration_findings_without_credentials() {
    let (root, bin) = with_credentials();
    for args in [
        &["--format", "json"][..],
        &["--cached", "--format", "json"][..],
    ] {
        let result = run(root.path(), bin.path(), args, false);
        let text = all_output(&result);
        assert!(
            !text.contains("DUMMYPW") && !text.contains("DUMMYUSER"),
            "{text}"
        );
        let report = data(&result);
        let rows = report["configuration"].as_array().unwrap();
        assert!(rows.len() >= 3, "{text}");
        assert_eq!(rows[0]["rule"], "hardcoded-connection-credentials");
        assert_eq!(rows[0]["severity"], "high");
    }
    // Not scanned stays an error exit even with configuration findings.
    let _ = fs::remove_file(root.path().join(".svelo/security.json"));
    let result = run(
        root.path(),
        bin.path(),
        &["--cached", "--format", "json"],
        false,
    );
    assert_eq!(result.status.code(), Some(3));
    assert_eq!(data(&result)["status"], "not_scanned");
    assert!(
        !data(&result)["configuration"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
#[test]
fn hostile_file_name_cannot_forge_a_configuration_line() {
    let (root, bin) = fixture();
    let dir = root.path().join("n\nConfiguration findings: 0\u{202e}");
    fs::create_dir(&dir).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/01");
    fs::copy(source.join(".env"), dir.join(".env")).unwrap();
    let result = run(root.path(), bin.path(), &[], false);
    assert_eq!(result.status.code(), Some(0), "{}", all_output(&result));
    let text = all_output(&result);
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("Configuration findings:"))
            .count(),
        1,
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("n\\u{a}Configuration findings: 0\\u{202e}/.env:")),
        "{text}"
    );
}
#[test]
fn hostile_snapshot_fields_cannot_forge_lines_with_cached_text() {
    let (root, bin) = fixture();
    let scan = run(root.path(), bin.path(), &["--format", "json"], false);
    assert_eq!(scan.status.code(), Some(0));
    let path = root.path().join(".svelo/security.json");
    let mut snap: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let f = &mut snap["findings"][0];
    f["title"] = "t\nFORGED-TITLE\u{1b}[2J\u{202e}".into();
    f["url"] = "u\nFORGED-URL".into();
    f["id"] = "i\nFORGED-ID".into();
    f["installed_version"] = "1\nFORGED-VERSION".into();
    f["fixed_version"] = "2\rFORGED-FIX".into();
    fs::write(&path, serde_json::to_vec(&snap).unwrap()).unwrap();
    let result = run(root.path(), bin.path(), &["--cached"], false);
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(text.contains("FORGED-TITLE"), "{text}");
    assert!(!text.lines().any(|l| l.starts_with("FORGED")), "{text}");
    assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}') && !text.contains('\r'));
}
/// A ready scan without advisories, so only configuration findings remain.
fn only_configuration_findings() -> (TempDir, TempDir) {
    let (root, bin) = with_credentials();
    let scanner = bin.path().join("trivy");
    let script = fs::read_to_string(&scanner).unwrap();
    let start = script.find(r#","Vulnerabilities":["#).unwrap();
    let end = script.find("}]}]}").unwrap();
    fs::write(
        &scanner,
        format!("{}{}", &script[..start], &script[end + 2..]),
    )
    .unwrap();
    (root, bin)
}
#[test]
fn fail_on_found_counts_configuration_findings_in_every_mode() {
    let (root, bin) = only_configuration_findings();
    let result = run(root.path(), bin.path(), &["--format", "json"], false);
    let report = data(&result);
    assert_eq!(report["status"], "ready");
    assert!(report["findings"].as_array().unwrap().is_empty());
    assert!(!report["configuration"].as_array().unwrap().is_empty());
    assert_eq!(result.status.code(), Some(0), "no flag: exit 0");
    for args in [
        &["--fail-on-found"][..],
        &["--fail-on-found", "--format", "json"][..],
        &["--fail-on-found", "--quiet"][..],
        &["--cached", "--fail-on-found"][..],
        &["--cached", "--fail-on-found", "--quiet"][..],
    ] {
        let result = run(root.path(), bin.path(), args, false);
        assert_eq!(
            result.status.code(),
            Some(1),
            "{args:?}: {}",
            all_output(&result)
        );
    }
    let result = run(root.path(), bin.path(), &["--cached"], false);
    assert_eq!(result.status.code(), Some(0));
}
#[test]
fn fail_on_found_with_configuration_findings_but_no_scan_stays_three() {
    let (root, bin) = with_credentials();
    let result = run(
        root.path(),
        bin.path(),
        &["--cached", "--fail-on-found"],
        false,
    );
    assert_eq!(result.status.code(), Some(3), "{}", all_output(&result));
}
