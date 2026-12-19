use crate::security::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use svelo_core::Config;
use svelo_test_support::test_clock;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-datastores/01")
}

fn found(report: &SecurityReport, file: &str) -> Vec<(u32, String, Option<String>)> {
    report
        .configuration
        .iter()
        .filter(|f| f.file == file)
        .map(|f| (f.line, f.key.clone(), f.engine.clone()))
        .collect()
}

fn put(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn literal_credentials_in_each_form_are_findings_with_their_own_line() {
    let report = read_security(&fixture(), &Config::default());
    assert_eq!(
        found(&report, "appsettings.json"),
        [(3, "Password".into(), None)]
    );
    // The wrapped declaration: the finding sits on the line of the literal.
    assert_eq!(
        found(&report, "Wrapped.java"),
        [(3, "password".into(), Some("postgresql".into()))]
    );
    assert_eq!(
        found(&report, ".env"),
        [(1, "userinfo".into(), Some("postgresql".into()))]
    );
    assert!(
        report
            .configuration
            .iter()
            .all(|f| f.severity == "high" && f.rule == "hardcoded-connection-credentials")
    );
}

#[test]
fn no_credential_value_or_user_name_reaches_the_report() {
    let report = read_security(&fixture(), &Config::default());
    let text = serde_json::to_string(&report).unwrap();
    for secret in ["DUMMYPW", "DUMMYUSER", "DUMMYHINT", "DUMMYPROSE"] {
        assert!(!text.contains(secret), "{secret} leaked");
    }
}

#[test]
fn placeholders_lookalikes_test_paths_and_other_files_are_no_findings() {
    let report = read_security(&fixture(), &Config::default());
    for f in &report.configuration {
        assert!(
            !f.file.starts_with("unread/") && !f.file.starts_with("tests/"),
            "{}",
            f.file
        );
    }
    assert_eq!(report.configuration.len(), 3);
}

#[test]
fn configuration_findings_leave_status_and_snapshot_alone() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), ".env", "X=mysql://u:DUMMYPW-x@h/db\n");
    let report = read_security(root.path(), &Config::default());
    assert_eq!(report.status, "not_scanned");
    assert_eq!(report.configuration.len(), 1);
    assert!(!root.path().join(SNAPSHOT).exists());
}

#[cfg(unix)]
#[test]
fn explicit_scan_returns_findings_but_never_stores_them() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let runner = tempfile::tempdir().unwrap();
    put(root.path(), "Cargo.lock", "lock");
    put(root.path(), ".env", "X=mysql://u:DUMMYPW-x@h/db\n");
    let json = r#"{"SchemaVersion":2,"Trivy":{"Version":"0.76.0"},"CreatedAt":"2026-10-27T12:00:00Z","Results":[{"Target":"Cargo.lock","Type":"cargo","Class":"lang-pkgs","Packages":[{"Name":"demo","Version":"1.0"}],"Vulnerabilities":null}]}"#;
    let script = runner.path().join("fake-trivy");
    let body = format!(
        "#!/bin/sh\nif [ \"$1\" = version ]; then printf '%s' '{{\"Version\":\"0.76.0\"}}'; exit 0; fi\nprintf '%s' '{json}'\n"
    );
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let report = scan_security_with(
        root.path(),
        &Config::default(),
        &SecurityScanOptions::default(),
        &script,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(report.configuration.len(), 1);
    let stored: SecurityReport =
        serde_json::from_slice(&fs::read(root.path().join(SNAPSHOT)).unwrap()).unwrap();
    assert!(stored.configuration.is_empty());
    assert_eq!(read_security(root.path(), &Config::default()), report);
}

#[test]
fn an_oversized_config_file_is_a_diagnostic_not_a_silent_skip() {
    let root = tempfile::tempdir().unwrap();
    put(
        root.path(),
        "appsettings.json",
        &" ".repeat(9 * 1024 * 1024),
    );
    let report = read_security(root.path(), &Config::default());
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.contains("appsettings.json")),
        "{:?}",
        report.diagnostics
    );
}

fn timed(lines: usize) -> Duration {
    let root = tempfile::tempdir().unwrap();
    let text = "Password=a;password=b Pwd=c\n".repeat(lines)
        + &format!("Server=x;{}\n", "Password=${A};".repeat(lines));
    put(root.path(), "appsettings.json", &text);
    (0..3)
        .map(|_| {
            test_clock::cpu(|| {
                read_security(root.path(), &Config::default());
            })
        })
        .min()
        .unwrap()
}

#[test]
fn the_scan_grows_linearly_with_the_input() {
    let (small, large) = (timed(20_000), timed(80_000));
    assert!(large < small * 12, "{small:?} -> {large:?} for 4x input");
}

#[test]
fn an_mssql_url_with_a_literal_password_is_a_finding() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), ".env", "X=mssql://u:DUMMYPW-m@h/db\n");
    let report = read_security(root.path(), &Config::default());
    assert_eq!(
        found(&report, ".env"),
        [(1, "userinfo".into(), Some("sqlserver".into()))]
    );
}

/// One line without any terminator: `xpassword=` never matches, `Password=${A}` is a placeholder.
fn timed_unterminated(bytes: usize) -> Duration {
    let root = tempfile::tempdir().unwrap();
    let text = format!(
        "Server=x;{}\nServer=x;{}\n",
        "xpassword=".repeat(bytes / 10),
        "Password=${A}".repeat(bytes / 13)
    );
    put(root.path(), "appsettings.json", &text);
    (0..3)
        .map(|_| {
            test_clock::cpu(|| {
                read_security(root.path(), &Config::default());
            })
        })
        .min()
        .unwrap()
}

#[test]
fn an_unterminated_line_of_repeated_keys_grows_linearly() {
    let (small, large) = (timed_unterminated(100_000), timed_unterminated(400_000));
    eprintln!("unterminated growth {small:?} -> {large:?}");
    assert!(large < small * 12, "{small:?} -> {large:?} for 4x input");
}
