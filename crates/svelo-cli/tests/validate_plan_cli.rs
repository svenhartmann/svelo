//! End-to-end CLI integration tests for `svelo validate-plan` and additive
//! `svelo simulate` (`--add-node`, `--add-edge`, `--ops`, `--brief` + `verify-brief`).

use std::fs;
use std::path::Path;
use std::process::Output;

use assert_cmd::Command;
use serde_json::Value;
use tempfile::{TempDir, tempdir};

fn svelo(args: &[&str]) -> Output {
    Command::cargo_bin("svelo")
        .expect("svelo binary")
        .args(args)
        .output()
        .expect("run svelo")
}

fn write_layered_project(extra_toml: &str) -> TempDir {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src/app/billing")).expect("mkdir billing");
    fs::create_dir_all(root.join("src/domain/money")).expect("mkdir money");
    fs::write(
        root.join("src/app/billing/a.ts"),
        "import { b } from './b';\nimport { money } from '../../domain/money/m';\nexport const a = () => b() + money();\n",
    )
    .expect("write a.ts");
    fs::write(
        root.join("src/app/billing/b.ts"),
        "export const b = () => 1;\n",
    )
    .expect("write b.ts");
    fs::write(
        root.join("src/domain/money/m.ts"),
        "export const money = () => 2;\n",
    )
    .expect("write m.ts");
    let base_toml = r#"
derive_layers = false

[project]
source_roots = ["src"]
languages = ["ts"]

[modules]
depth = 1

[[layers]]
name = "app"
contains = ["app/**"]
may_depend_on = ["domain"]

[[layers]]
name = "domain"
contains = ["domain/**"]
may_depend_on = []
"#;
    fs::write(
        root.join("svelo.toml"),
        format!("{base_toml}\n{extra_toml}"),
    )
    .expect("write svelo.toml");
    dir
}

fn write_review_gate_project() -> TempDir {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src/a")).expect("mkdir a");
    fs::create_dir_all(root.join("src/b")).expect("mkdir b");
    fs::write(
        root.join("src/a/one.ts"),
        "import { two } from '../b/two';\nexport const one = () => two();\n",
    )
    .expect("write one.ts");
    fs::write(root.join("src/b/two.ts"), "export const two = () => 1;\n").expect("write two.ts");
    fs::write(
        root.join("svelo.toml"),
        concat!(
            "derive_layers = false\n",
            "[project]\nsource_roots = ['src']\nlanguages = ['ts']\n",
            "[modules]\ndepth = 0\n",
            "[rules]\ndeny_cycles = 'off'\n",
            "[review]\nmax_tangledness = 0.2\nmax_propagation_cost = 0.2\n",
        ),
    )
    .expect("write svelo.toml");
    dir
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

#[test]
fn validate_plan_pass_text_and_json_deterministic() {
    let dir = write_layered_project("");
    let root = path_str(dir.path());

    let text = svelo(&[
        "validate-plan",
        root,
        "--add-node",
        "app/billing/tax.ts:file",
        "--add-node",
        "app/billing/helpers:module",
        "--add-edge",
        "app/billing/tax.ts,domain/money/m.ts",
    ]);
    assert_eq!(
        text.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&text.stderr)
    );
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("status: PASS"), "{stdout}");
    assert!(stdout.contains("ACD:"), "{stdout}");
    assert!(stdout.contains("SCCs:"), "{stdout}");
    assert!(stdout.contains("review gates: ok"), "{stdout}");

    let json_args = [
        "validate-plan",
        root,
        "--add-node",
        "app/billing/tax.ts",
        "--add-edge",
        "app/billing/tax.ts,domain/money/m.ts",
        "--format",
        "json",
    ];
    let first = svelo(&json_args);
    let second = svelo(&json_args);
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(
        first.stdout, second.stdout,
        "JSON output must be deterministic"
    );
    let val: Value = serde_json::from_slice(&first.stdout).expect("valid PlanValidation JSON");
    assert_eq!(val["status"], "pass");
    assert_eq!(val["introduced_findings"], serde_json::json!([]));
    assert_eq!(val["resolved_findings"], serde_json::json!([]));
    assert_eq!(val["review_gates"]["breached_gates"], serde_json::json!([]));
}

#[test]
fn validate_plan_pass_quiet_and_ops_file() {
    let dir = write_layered_project("");
    let root = path_str(dir.path());

    let quiet = svelo(&[
        "validate-plan",
        root,
        "--add-node",
        "app/billing/tax.ts",
        "--quiet",
    ]);
    assert_eq!(quiet.status.code(), Some(0));
    assert!(quiet.stdout.is_empty(), "quiet must suppress stdout");

    let ops_path = dir.path().join("plan-ops.json");
    fs::write(
        &ops_path,
        r#"[{"add_node":{"node":"app/billing/tax.ts"}},{"add_edge":{"from":"app/billing/tax.ts","to":"domain/money/m.ts"}}]"#,
    )
    .expect("write ops file");
    let from_file = svelo(&[
        "validate-plan",
        root,
        "--ops",
        path_str(&ops_path),
        "--format",
        "json",
    ]);
    assert_eq!(from_file.status.code(), Some(0));
    let from_file_val: Value = serde_json::from_slice(&from_file.stdout).expect("valid JSON");
    assert_eq!(from_file_val["status"], "pass");
}

#[test]
fn validate_plan_fails_on_layer_violation_and_quiet_keeps_exit_1() {
    let dir = write_layered_project("");
    let root = path_str(dir.path());

    let text = svelo(&[
        "validate-plan",
        root,
        "--add-node",
        "domain/money/bad.ts",
        "--add-edge",
        "domain/money/bad.ts,app/billing/a.ts",
    ]);
    assert_eq!(
        text.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&text.stderr)
    );
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("status: FAIL"), "{stdout}");
    assert!(stdout.contains("layer_violation"), "{stdout}");
    assert!(
        stdout.contains("Layer \"domain\" cannot depend on \"app\""),
        "{stdout}"
    );

    let json_out = svelo(&[
        "validate-plan",
        root,
        "--add-node",
        "domain/money/bad.ts",
        "--add-edge",
        "domain/money/bad.ts,app/billing/a.ts",
        "--format",
        "json",
    ]);
    assert_eq!(json_out.status.code(), Some(1));
    let val: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(val["status"], "fail");
    assert_eq!(val["introduced_findings"][0]["kind"], "layer_violation");

    let quiet = svelo(&[
        "validate-plan",
        root,
        "--add-node",
        "domain/money/bad.ts",
        "--add-edge",
        "domain/money/bad.ts,app/billing/a.ts",
        "--quiet",
    ]);
    assert_eq!(quiet.status.code(), Some(1));
    assert!(quiet.stdout.is_empty(), "quiet must suppress stdout");
}

#[test]
fn validate_plan_enforces_file_cycle_under_deny_cycles_file() {
    let file_dir = write_layered_project("[rules]\ndeny_cycles = \"file\"\n");
    let file_root = path_str(file_dir.path());

    let fail = svelo(&[
        "validate-plan",
        file_root,
        "--add-edge",
        "app/billing/b.ts,app/billing/a.ts",
        "--format",
        "json",
    ]);
    assert_eq!(
        fail.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&fail.stderr)
    );
    let val: Value = serde_json::from_slice(&fail.stdout).expect("valid JSON");
    assert_eq!(val["status"], "fail");
    assert_eq!(val["introduced_findings"][0]["kind"], "file_cycle");

    let mod_dir = write_layered_project("[rules]\ndeny_cycles = \"module\"\n");
    let mod_root = path_str(mod_dir.path());
    let pass = svelo(&[
        "validate-plan",
        mod_root,
        "--add-edge",
        "app/billing/b.ts,app/billing/a.ts",
    ]);
    assert_eq!(pass.status.code(), Some(0));
}

#[test]
fn validate_plan_fails_on_review_gate_breach() {
    let dir = write_review_gate_project();
    let root = path_str(dir.path());

    let text = svelo(&["validate-plan", root, "--add-edge", "b/two.ts,a/one.ts"]);
    assert_eq!(
        text.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&text.stderr)
    );
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("status: FAIL"), "{stdout}");
    assert!(stdout.contains("BREACHED"), "{stdout}");
    assert!(stdout.contains("max_tangledness"), "{stdout}");
    assert!(stdout.contains("max_propagation_cost"), "{stdout}");

    let json_out = svelo(&[
        "validate-plan",
        root,
        "--add-edge",
        "b/two.ts,a/one.ts",
        "--format",
        "json",
    ]);
    assert_eq!(json_out.status.code(), Some(1));
    let val: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(val["status"], "fail");
    assert_eq!(
        val["review_gates"]["breached_gates"],
        serde_json::json!(["max_propagation_cost", "max_tangledness"])
    );
}

#[test]
fn validate_plan_usage_errors_exit_2_and_analysis_errors_exit_3() {
    let dir = write_layered_project("");
    let root = path_str(dir.path());

    // Usage errors (exit 2).
    for args in [
        vec!["validate-plan", root],
        vec!["validate-plan", root, "--add-node", "foo:bar"],
        vec!["validate-plan", root, "--add-node", ":file"],
        vec!["validate-plan", root, "--add-node", "foo:"],
        vec!["validate-plan", root, "--add-edge", "missing_comma"],
        vec!["validate-plan", root, "--add-edge", "a,"],
        vec![
            "validate-plan",
            root,
            "--add-node",
            "app/billing/x.ts",
            "--format",
            "dot",
        ],
        vec!["simulate", root, "--add-node", "foo:bar"],
    ] {
        let out = svelo(&args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {args:?}, stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Analysis / op errors (exit 3): unknown node, collision, empty analysis.
    let unknown = svelo(&[
        "validate-plan",
        root,
        "--add-edge",
        "ghost/missing.ts,domain/money/m.ts",
    ]);
    assert_eq!(
        unknown.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );

    let collision = svelo(&["validate-plan", root, "--add-node", "app/billing/a.ts"]);
    assert_eq!(
        collision.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&collision.stderr)
    );

    let empty_dir = tempdir().expect("empty tempdir");
    let empty = svelo(&[
        "validate-plan",
        path_str(empty_dir.path()),
        "--add-node",
        "app/x.ts",
    ]);
    assert_eq!(
        empty.status.code(),
        Some(3),
        "empty project must return exit 3, stderr: {}",
        String::from_utf8_lossy(&empty.stderr)
    );
}

#[test]
fn simulate_additive_delta_and_ops_file() {
    let dir = write_layered_project("");
    let root = path_str(dir.path());

    let delta = svelo(&[
        "simulate",
        root,
        "--add-node",
        "app/billing/tax.ts",
        "--add-edge",
        "app/billing/tax.ts,domain/money/m.ts",
        "--format",
        "json",
    ]);
    assert_eq!(
        delta.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&delta.stderr)
    );
    let delta_val: Value = serde_json::from_slice(&delta.stdout).expect("valid SimDelta JSON");
    assert_eq!(delta_val["introduced_findings"], serde_json::json!([]));
    assert_eq!(delta_val["scc_count_after"], 0);

    let ops_path = dir.path().join("sim-ops.json");
    fs::write(
        &ops_path,
        r#"[{"add_node":{"node":"app/billing/tax.ts","kind":"file"}},{"add_edge":{"from":"app/billing/tax.ts","to":"domain/money/m.ts"}}]"#,
    )
    .expect("write ops");
    let from_file = svelo(&[
        "simulate",
        root,
        "--ops",
        path_str(&ops_path),
        "--format",
        "json",
    ]);
    assert_eq!(from_file.status.code(), Some(0));
}

#[test]
fn simulate_additive_brief_and_verify_brief_e2e() {
    let dir = write_layered_project("");
    let root = path_str(dir.path());
    let brief_path = dir.path().join("brief.json");
    let brief_arg = path_str(&brief_path);

    let brief_out = svelo(&[
        "simulate",
        root,
        "--add-node",
        "app/billing/tax.ts",
        "--add-edge",
        "app/billing/tax.ts,domain/money/m.ts",
        "--brief",
        "--format",
        "json",
        "--out",
        brief_arg,
    ]);
    assert_eq!(
        brief_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&brief_out.stderr)
    );
    let brief_val: Value =
        serde_json::from_str(&fs::read_to_string(&brief_path).expect("read brief")).expect("json");
    assert_eq!(brief_val["schema_version"], 1);
    assert_eq!(
        brief_val["target_invariants"]["added_nodes"][0]["node"],
        "app/billing/tax.ts"
    );
    assert_eq!(
        brief_val["target_invariants"]["added_edges"][0]["from"],
        "app/billing/tax.ts"
    );

    let before = svelo(&["verify-brief", brief_arg, root]);
    assert_eq!(before.status.code(), Some(1));

    fs::write(
        dir.path().join("src/app/billing/tax.ts"),
        "import { money } from '../../domain/money/m';\nexport const tax = () => money() * 0.19;\n",
    )
    .expect("write tax.ts");
    let after = svelo(&["verify-brief", brief_arg, root, "--format", "json"]);
    assert_eq!(
        after.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&after.stdout),
        String::from_utf8_lossy(&after.stderr)
    );
    let after_val: Value = serde_json::from_slice(&after.stdout).expect("valid verify JSON");
    assert_eq!(after_val["status"], "pass");
}

#[test]
fn validate_plan_cut_resolves_cycle_and_lists_resolved_findings() {
    let dir = write_review_gate_project();
    let root = path_str(dir.path());
    fs::write(
        dir.path().join("src/b/two.ts"),
        "import { one } from '../a/one';\nexport const two = () => one();\n",
    )
    .expect("write cyclic two.ts");
    fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[project]\nsource_roots = ['src']\nlanguages = ['ts']\n[modules]\ndepth = 0\n[rules]\ndeny_cycles = 'module'\n",
    )
    .expect("write config");

    let text = svelo(&["validate-plan", root, "--cut", "b/two.ts,a/one.ts"]);
    assert_eq!(
        text.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&text.stderr)
    );
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("status: PASS"), "{stdout}");
    assert!(stdout.contains("SCCs: 1 -> 0"), "{stdout}");
    assert!(stdout.contains("resolved findings (1):"), "{stdout}");
    assert!(stdout.contains("module_cycle"), "{stdout}");

    let json_out = svelo(&[
        "validate-plan",
        root,
        "--cut",
        "b/two.ts,a/one.ts",
        "--format",
        "json",
    ]);
    assert_eq!(json_out.status.code(), Some(0));
    let val: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(val["status"], "pass");
    assert_eq!(val["resolved_findings"][0]["kind"], "module_cycle");
}
