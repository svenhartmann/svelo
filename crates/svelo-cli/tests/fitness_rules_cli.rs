use std::fs;
use std::process::Command;

use serde_json::Value;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
}

fn make_fitness_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/domain")).unwrap();
    fs::create_dir_all(dir.path().join("src/adapters")).unwrap();
    fs::write(
        dir.path().join("src/domain/order.ts"),
        "import { Db } from '../adapters/db';\nexport const x = new Db();\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/adapters/db.ts"),
        "export class Db {}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("svelo.toml"),
        r#"[rules]
packs = ["clean-architecture@1"]
[rules.pack_overrides]
disabled = ["clean-architecture/domain-cohesion", "clean-architecture/ui-no-direct-sql"]
"#,
    )
    .unwrap();
    dir
}

#[test]
fn rules_list_and_explain_work_without_scan_and_reject_unknown_with_exit_2() {
    let dir = tempfile::tempdir().unwrap();

    let out = bin()
        .args(["--format", "json", "rules", "list"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let pack_names: Vec<&str> = json["packs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        pack_names,
        [
            "clean-architecture",
            "ddd-boundaries",
            "hexagonal",
            "microservice-autonomy",
            "modular-monolith"
        ]
    );

    let explain = bin()
        .args(["rules", "explain", "microservice-autonomy"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(explain.status.code(), Some(0));
    let text = String::from_utf8_lossy(&explain.stdout);
    assert!(text.contains("microservice-autonomy@1"), "{text}");
    assert!(
        text.contains("microservice-autonomy/no-shared-table"),
        "{text}"
    );

    let bad = bin()
        .args(["rules", "explain", "no-such-pack"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn invalid_pack_config_exits_with_code_3() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/a.ts"), "export const a = 1;\n").unwrap();
    fs::write(
        dir.path().join("svelo.toml"),
        "[rules]\npacks = [\"unknown-pack\"]\n",
    )
    .unwrap();

    let out = bin().arg("check").arg(dir.path()).output().unwrap();
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn check_baseline_sarif_and_adr_accept_risk_work_end_to_end() {
    let dir = make_fitness_project();

    // 1. Check fails with exit 1 on domain -> adapters violation.
    let fail = bin()
        .args(["--format", "json", "check"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        fail.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&fail.stderr)
    );
    let report: Value = serde_json::from_slice(&fail.stdout).unwrap();
    let fitness_id = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "fitness_rule" && f["severity"] == "error")
        .expect("error fitness finding")["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 2. SARIF emits svelo/fitness/<rule_id> with physicalLocation.
    let sarif_out = bin()
        .args(["--format", "sarif", "check"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(sarif_out.status.code(), Some(1));
    let sarif: Value = serde_json::from_slice(&sarif_out.stdout).unwrap();
    let result = sarif["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["ruleId"].as_str().is_some_and(|id| {
                id.starts_with("svelo/fitness/clean-architecture/domain-isolation")
            })
        })
        .expect("fitness SARIF result");
    assert_eq!(result["level"], "error");
    assert!(result["locations"][0]["physicalLocation"]["artifactLocation"]["uri"].is_string());

    // 3. Baseline write + check --baseline + baseline diff -> exit 0.
    let write = bin()
        .args(["baseline", "write"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        write.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&write.stderr)
    );
    let pass_bl = bin()
        .arg("check")
        .arg(dir.path())
        .arg("--baseline")
        .output()
        .unwrap();
    assert_eq!(
        pass_bl.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&pass_bl.stderr)
    );
    let diff = bin()
        .args(["baseline", "diff"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(diff.status.code(), Some(0));

    // 4. Accept-risk with ADR link passes `check` without baseline and emits SARIF suppression.
    fs::create_dir_all(dir.path().join(".svelo")).unwrap();
    let register = serde_json::json!({
        "version": 1,
        "decisions": [{
            "id": "d-fit-1",
            "finding_ref": fitness_id,
            "decision": "accept-risk",
            "adr_link": "docs/adr/0032-waiver.md",
            "note": "Temporary migration bridge",
            "author": "alice",
            "ts": "2026-12-08T12:00:00Z"
        }]
    });
    fs::write(
        dir.path().join(".svelo/reviews.json"),
        serde_json::to_string_pretty(&register).unwrap(),
    )
    .unwrap();

    let accepted_sarif = bin()
        .args(["--format", "sarif", "check"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(accepted_sarif.status.code(), Some(0));
    let sarif2: Value = serde_json::from_slice(&accepted_sarif.stdout).unwrap();
    let suppressed = sarif2["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["ruleId"].as_str().is_some_and(|id| {
                id.starts_with("svelo/fitness/clean-architecture/domain-isolation")
            })
        })
        .expect("suppressed SARIF result");
    assert_eq!(suppressed["level"], "note");
    assert_eq!(suppressed["suppressions"][0]["kind"], "external");
}
