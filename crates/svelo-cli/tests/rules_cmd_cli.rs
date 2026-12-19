use std::fs;
use std::process::Command;

use serde_json::Value;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
}

#[test]
fn rules_list_and_explain_dispatch_through_cli_with_expected_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("svelo.toml"),
        "[rules]\npacks = [\"microservice-autonomy@1\"]\n",
    )
    .unwrap();

    let list = bin()
        .args(["--format", "json", "rules", "list"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        list.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let parsed: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert!(
        parsed["packs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "microservice-autonomy" && p["enabled"] == true)
    );

    let explain_pack = bin()
        .args(["rules", "explain", "microservice-autonomy"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(explain_pack.status.code(), Some(0));

    let explain_rule = bin()
        .args([
            "--format",
            "json",
            "rules",
            "explain",
            "microservice-autonomy/no-shared-table",
        ])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(explain_rule.status.code(), Some(0));
    let rule_json: Value = serde_json::from_slice(&explain_rule.stdout).unwrap();
    assert_eq!(rule_json["id"], "microservice-autonomy/no-shared-table");

    let unknown = bin()
        .args(["rules", "explain", "does-not-exist"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
}
