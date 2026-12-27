//! Integration tests for `svelo check --fail-on-goal-findings`,
//! `[[architecture.goals]] enforce = true`, `--baseline` ratcheting,
//! and adversarial goal-name sanitization across text/JSON/SARIF.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use tempfile::TempDir;

fn write_file(dir: &Path, rel: &str, content: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().expect("parent dir")).expect("mkdir");
    fs::write(path, content).expect("write file");
}

fn svelo(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run svelo");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Cyclic TS fixture where default `svelo check` exits 0 (cycles off, rule is
/// warning only), while maintainability goal evaluation finds both the warning
/// dependency rule and `tangledness = 1.0`.
fn goal_project(goals_toml: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "src/app/a.ts",
        "import { b } from '../lib/b';\nexport const a = () => b();\n",
    );
    write_file(
        dir.path(),
        "src/lib/b.ts",
        "import { a } from '../app/a';\nexport const b = () => a();\n",
    );
    let config = format!(
        "derive_layers = false\n\
         [project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n\
         [modules]\ndepth = 0\n\
         [rules]\ndeny_cycles = \"off\"\nmax_scc_size = 100\n\
         [[dependency_rules]]\nname = \"app-to-lib\"\nfrom = [\"app/**\"]\nto = [\"lib/**\"]\nseverity = \"warning\"\n\
         {goals_toml}"
    );
    write_file(dir.path(), "svelo.toml", &config);
    svelo_engine::load_config(None, dir.path()).expect("fixture svelo.toml must parse cleanly");
    dir
}

/// Clean acyclic TS fixture with zero findings and zero tangledness.
fn clean_goal_project(goals_toml: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "src/app/a.ts",
        "import { b } from '../lib/b';\nexport const a = () => b();\n",
    );
    write_file(dir.path(), "src/lib/b.ts", "export const b = () => 1;\n");
    let config = format!(
        "derive_layers = false\n\
         [project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n\
         [modules]\ndepth = 0\n\
         {goals_toml}"
    );
    write_file(dir.path(), "svelo.toml", &config);
    svelo_engine::load_config(None, dir.path()).expect("clean fixture svelo.toml must parse");
    dir
}

fn goal_ids(json_stdout: &str) -> Vec<String> {
    let doc: Value = serde_json::from_str(json_stdout).expect("valid JSON");
    doc["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .filter(|f| f["kind"] == "quality_goal")
        .map(|f| f["id"].as_str().expect("finding id").to_string())
        .collect()
}

#[test]
fn default_check_without_flag_or_enforce_stays_unchanged() {
    let plain = goal_project("");
    let with_goal = goal_project(
        "[[architecture.goals]]\n\
         name = \"Low Coupling\"\n\
         attribute = \"maintainability\"\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    for args in [&["check"][..], &["check", "--format", "sarif"][..]] {
        let (code_a, out_a, err_a) = svelo(plain.path(), args);
        let (code_b, out_b, err_b) = svelo(with_goal.path(), args);
        assert_eq!(code_a, Some(0), "plain stderr: {err_a}");
        assert_eq!(code_b, Some(0), "with_goal stderr: {err_b}");
        assert_eq!(
            out_b, out_a,
            "output for {args:?} must remain byte-identical"
        );
    }
    let (code_a, json_a, _) = svelo(plain.path(), &["check", "--format", "json"]);
    let (code_b, json_b, _) = svelo(with_goal.path(), &["check", "--format", "json"]);
    assert_eq!((code_a, code_b), (Some(0), Some(0)));
    assert!(goal_ids(&json_b).is_empty(), "{json_b}");
    let doc_a: Value = serde_json::from_str(&json_a).expect("plain JSON");
    let doc_b: Value = serde_json::from_str(&json_b).expect("goal JSON");
    for key in ["summary", "findings", "metrics", "review_kpis"] {
        assert_eq!(doc_b[key], doc_a[key], "JSON `{key}` drifted without flag");
    }
}

#[test]
fn fail_on_goal_findings_exits_one_across_text_json_and_sarif() {
    let dir = goal_project(
        "[[architecture.goals]]\n\
         name = \"Low Coupling\"\n\
         attribute = \"maintainability\"\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    let (code, text, err) = svelo(dir.path(), &["check", "--fail-on-goal-findings"]);
    assert_eq!(code, Some(1), "stderr: {err}\nstdout: {text}");
    assert!(text.contains("goal:low-coupling:"), "{text}");
    assert!(text.contains("tangledness"), "{text}");

    let (code, json_out, err) = svelo(
        dir.path(),
        &["check", "--fail-on-goal-findings", "--format", "json"],
    );
    assert_eq!(code, Some(1), "stderr: {err}\nstdout: {json_out}");
    let doc: Value = serde_json::from_str(&json_out).expect("valid JSON");
    assert_eq!(doc["summary"]["status"], "fail");
    let ids = goal_ids(&json_out);
    assert!(ids.len() >= 2, "expected finding + breach: {ids:?}");
    assert!(ids.iter().any(|id| id == "goal:low-coupling:tangledness"));
    assert!(ids.iter().any(|id| id != "goal:low-coupling:tangledness"));

    let (code, sarif_out, err) = svelo(
        dir.path(),
        &["check", "--fail-on-goal-findings", "--format", "sarif"],
    );
    assert_eq!(code, Some(1), "stderr: {err}\nstdout: {sarif_out}");
    let sarif: Value = serde_json::from_str(&sarif_out).expect("valid SARIF");
    assert!(
        sarif["runs"][0]["results"]
            .as_array()
            .expect("results")
            .iter()
            .any(|r| r["ruleId"] == "svelo/quality-goal/low-coupling" && r["level"] == "error"),
        "{sarif_out}"
    );
    assert!(
        sarif["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .expect("rules")
            .iter()
            .any(|r| r["id"] == "svelo/quality-goal/low-coupling"),
        "{sarif_out}"
    );
}

#[test]
fn fail_on_goal_findings_exits_zero_on_clean_project() {
    let clean = clean_goal_project(
        "[[architecture.goals]]\n\
         name = \"Low Coupling\"\n\
         attribute = \"maintainability\"\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    let (code, out, err) = svelo(clean.path(), &["check", "--fail-on-goal-findings"]);
    assert_eq!(code, Some(0), "clean stderr: {err}\nstdout: {out}");
}

#[test]
fn enforce_true_in_config_fails_even_without_cli_flag() {
    let dir = goal_project(
        "[[architecture.goals]]\n\
         name = \"Strict Coupling\"\n\
         attribute = \"maintainability\"\n\
         enforce = true\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    let (code, json_out, err) = svelo(dir.path(), &["check", "--format", "json"]);
    assert_eq!(code, Some(1), "stderr: {err}\nstdout: {json_out}");
    let doc: Value = serde_json::from_str(&json_out).expect("valid JSON");
    assert_eq!(doc["summary"]["status"], "fail");
    let ids = goal_ids(&json_out);
    assert!(
        ids.iter()
            .any(|id| id == "goal:strict-coupling:tangledness")
    );

    let (code, sarif_out, err) = svelo(dir.path(), &["check", "--format", "sarif"]);
    assert_eq!(code, Some(1), "stderr: {err}\nstdout: {sarif_out}");
    let sarif: Value = serde_json::from_str(&sarif_out).expect("valid SARIF");
    assert!(
        sarif["runs"][0]["results"]
            .as_array()
            .expect("results")
            .iter()
            .any(|r| r["ruleId"] == "svelo/quality-goal/strict-coupling" && r["level"] == "error"),
        "{sarif_out}"
    );
}

#[test]
fn baseline_ratchets_enforced_goal_findings() {
    let enforced = goal_project(
        "[[architecture.goals]]\n\
         name = \"Strict Coupling\"\n\
         attribute = \"maintainability\"\n\
         enforce = true\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    let (code, _, err) = svelo(enforced.path(), &["baseline", "write"]);
    assert_eq!(code, Some(0), "baseline write stderr: {err}");
    let (code, out, err) = svelo(
        enforced.path(),
        &["check", "--baseline", "--format", "json"],
    );
    assert_eq!(code, Some(0), "baseline stderr: {err}\nstdout: {out}");
    let doc: Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(doc["summary"]["status"], "pass");
    assert!(
        goal_ids(&out).is_empty(),
        "baselined goals suppressed: {out}"
    );
}

#[test]
fn baseline_ratchets_fail_on_goal_findings_flag() {
    let opt_in = goal_project(
        "[[architecture.goals]]\n\
         name = \"Opt In Goal\"\n\
         attribute = \"maintainability\"\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    let (code, json_out, err) = svelo(
        opt_in.path(),
        &["check", "--fail-on-goal-findings", "--format", "json"],
    );
    assert_eq!(code, Some(1), "stderr: {err}\nstdout: {json_out}");
    let recorded = goal_ids(&json_out);
    assert!(!recorded.is_empty(), "{json_out}");

    let baseline_json = json!({
        "schema_version": 1,
        "hashes": [],
        "quality_goals": recorded,
    });
    write_file(
        opt_in.path(),
        "goal-baseline.json",
        &serde_json::to_string_pretty(&baseline_json).unwrap(),
    );
    let (code, out, err) = svelo(
        opt_in.path(),
        &[
            "check",
            "--fail-on-goal-findings",
            "--baseline",
            "goal-baseline.json",
            "--format",
            "json",
        ],
    );
    assert_eq!(code, Some(0), "ratcheted stderr: {err}\nstdout: {out}");
    let doc: Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(doc["summary"]["status"], "pass");

    let updated = format!(
        "{}\nmax_propagation_cost = 0.2\n",
        fs::read_to_string(opt_in.path().join("svelo.toml")).unwrap()
    );
    write_file(opt_in.path(), "svelo.toml", &updated);
    let (code, out, err) = svelo(
        opt_in.path(),
        &[
            "check",
            "--fail-on-goal-findings",
            "--baseline",
            "goal-baseline.json",
        ],
    );
    assert_eq!(code, Some(1), "new breach stderr: {err}\nstdout: {out}");
    assert!(out.contains("propagation_cost"), "{out}");
}

#[test]
fn adversarial_goal_name_preserves_text_json_and_sarif_framing() {
    let dir = goal_project(
        "[[architecture.goals]]\n\
         name = \"Evil\\nGoal\\r\\u2028\\u2029\\u001b[31m:\\\"inject\\\"\"\n\
         attribute = \"maintainability\"\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    let (code, text, err) = svelo(dir.path(), &["check", "--fail-on-goal-findings"]);
    assert_eq!(code, Some(1), "text stderr: {err}\nstdout: {text}");
    assert!(!text.contains('\u{2028}') && !text.contains('\u{2029}') && !text.contains('\x1b'));

    let (code, json_out, err) = svelo(
        dir.path(),
        &["check", "--fail-on-goal-findings", "--format", "json"],
    );
    assert_eq!(code, Some(1), "json stderr: {err}\nstdout: {json_out}");
    let doc: Value = serde_json::from_str(&json_out).expect("valid JSON");
    let goals: Vec<&Value> = doc["findings"]
        .as_array()
        .expect("findings")
        .iter()
        .filter(|f| f["kind"] == "quality_goal")
        .collect();
    assert!(!goals.is_empty());
    for finding in goals {
        for field in [finding["id"].as_str(), finding["message"].as_str()] {
            let s = field.expect("string field");
            assert!(
                !s.contains(['\n', '\r', '\u{2028}', '\u{2029}', '\x1b']),
                "unsanitized control/separator in {s:?}"
            );
        }
    }

    let (code, sarif_out, err) = svelo(
        dir.path(),
        &["check", "--fail-on-goal-findings", "--format", "sarif"],
    );
    assert_eq!(code, Some(1), "sarif stderr: {err}\nstdout: {sarif_out}");
    let sarif: Value = serde_json::from_str(&sarif_out).expect("valid SARIF");
    assert!(!sarif["runs"][0]["results"].as_array().unwrap().is_empty());
}

#[test]
fn changed_conflicts_with_fail_on_goal_findings() {
    let dir = goal_project(
        "[[architecture.goals]]\n\
         name = \"Low Coupling\"\n\
         attribute = \"maintainability\"\n\
         [architecture.goals.thresholds]\n\
         max_tangledness = 0.2\n",
    );
    for args in [
        &[
            "check",
            "--changed",
            "src/app/a.ts",
            "--fail-on-goal-findings",
        ][..],
        &[
            "check",
            "--fail-on-goal-findings",
            "--changed",
            "src/app/a.ts",
        ][..],
    ] {
        let (code, stdout, stderr) = svelo(dir.path(), args);
        assert_eq!(
            code,
            Some(2),
            "args={args:?} must fail closed with usage conflict, stdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stderr.contains("--changed") && stderr.contains("--fail-on-goal-findings"),
            "args={args:?} stderr should name conflicting flags: {stderr}"
        );
    }
    let (code, stdout, stderr) = svelo(dir.path(), &["check", "--changed", "src/app/a.ts"]);
    assert_eq!(
        code,
        Some(0),
        "--changed without --fail-on-goal-findings must still succeed, stdout: {stdout}\nstderr: {stderr}"
    );
}
