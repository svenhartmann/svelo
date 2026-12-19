//! Fail-first CLI integration tests for `svelo preflight` (F1) and its
//! Desktop Help / German translation entries.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::{TempDir, tempdir};

fn svelo(args: &[&str]) -> Output {
    Command::new(assert_cmd::cargo::cargo_bin!("svelo"))
        .args(args)
        .output()
        .expect("run svelo")
}

fn svelo_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(assert_cmd::cargo::cargo_bin!("svelo"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run svelo in dir")
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent dir")).expect("mkdir");
    fs::write(path, content).expect("write file");
}

fn create_project(with_git: bool) -> TempDir {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let config = concat!(
        "derive_layers = false\n",
        "[project]\n",
        "source_roots = [\"src\"]\n",
        "languages = [\"ts\"]\n",
        "[modules]\n",
        "depth = 1\n",
        "[[layers]]\n",
        "name = \"app\"\n",
        "contains = [\"app/**\"]\n",
        "may_depend_on = [\"domain\"]\n",
        "[[layers]]\n",
        "name = \"domain\"\n",
        "contains = [\"domain/**\"]\n",
        "may_depend_on = []\n",
        "[[layers]]\n",
        "name = \"other\"\n",
        "contains = [\"other/**\"]\n",
        "may_depend_on = []\n",
    );
    write_file(root, "svelo.toml", config);
    write_file(
        root,
        "src/app/billing/invoice.ts",
        "import { money } from '../../domain/money/money';\nexport const invoice = () => money() + 1;\n",
    );
    write_file(
        root,
        "src/domain/money/money.ts",
        "export const money = () => 42;\n",
    );
    write_file(
        root,
        "src/other/unrelated.ts",
        "export const unrelated = () => 7;\n",
    );
    write_file(root, ".github/CODEOWNERS", "src/domain/** @domain-team\n");
    svelo_engine::load_config(None, root).expect("preflight fixture svelo.toml must parse cleanly");
    if with_git {
        git(root, &["init", "-q"]);
        git(root, &["config", "user.name", "Test"]);
        git(root, &["config", "user.email", "test@example.invalid"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "base"]);
    }
    dir
}

fn parse_quoted_literal(input: &str) -> Option<String> {
    let mut chars = input.chars();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => out.extend(chars.next()),
            other => out.push(other),
        }
    }
    None
}

fn parse_po_entries(po: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let (mut current_id, mut current_str) = (None::<String>, None::<String>);
    for line in po.lines() {
        if let Some(rest) = line.strip_prefix("msgid \"") {
            if let (Some(id), Some(val)) = (current_id.take(), current_str.take()) {
                entries.insert(id, val);
            }
            current_id = parse_quoted_literal(rest);
        } else if let Some(rest) = line.strip_prefix("msgstr \"") {
            current_str = parse_quoted_literal(rest);
        } else if let Some(rest) = line.strip_prefix('"')
            && let Some(chunk) = parse_quoted_literal(rest)
        {
            if let Some(val) = current_str.as_mut() {
                val.push_str(&chunk);
            } else if let Some(id) = current_id.as_mut() {
                id.push_str(&chunk);
            }
        }
    }
    if let (Some(id), Some(val)) = (current_id, current_str) {
        entries.insert(id, val);
    }
    entries
}

fn assert_help_entry_translated(section: &str, title: &str, po: &BTreeMap<String, String>) {
    let marker = format!("{{ title: \"{title}\"");
    let start = section
        .find(&marker)
        .unwrap_or_else(|| panic!("missing help_dialog.slint entry for `{title}`"));
    let rest = &section[start..];
    let block = &rest[..rest.find('}').expect("closing brace for HelpBlock")];
    let tr_start = block
        .find("@tr(\"")
        .unwrap_or_else(|| panic!("entry `{title}` must use @tr(...) text: {block}"));
    let msgid = parse_quoted_literal(&block[tr_start + 5..])
        .unwrap_or_else(|| panic!("unterminated @tr string in `{title}`"));
    assert!(
        !msgid.trim().is_empty(),
        "entry `{title}` has empty @tr text"
    );
    let msgstr = po
        .get(&msgid)
        .unwrap_or_else(|| panic!("missing German msgid in help.po for `{title}`: {msgid:?}"));
    assert!(
        !msgstr.trim().is_empty(),
        "empty German msgstr in help.po for `{title}`: {msgid:?}"
    );
}

#[test]
fn preflight_args_and_main_wiring_respect_box_contract() {
    let help = svelo(&["preflight", "--help"]);
    assert_eq!(
        help.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&help.stderr)
    );
    let stdout = String::from_utf8_lossy(&help.stdout);
    for flag in ["--base", "--staged", "--targets", "--format"] {
        assert!(stdout.contains(flag), "missing {flag} in --help:\n{stdout}");
    }
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let args_rs = fs::read_to_string(manifest_dir.join("src/args.rs")).expect("read args.rs");
    assert!(
        args_rs.contains("Preflight(Box<PreflightArgs>)"),
        "Command::Preflight must box PreflightArgs against debug stack overflow"
    );
    let main_rs = fs::read_to_string(manifest_dir.join("src/main.rs")).expect("read main.rs");
    assert!(
        main_rs.contains("preflight_cmd::run"),
        "main.rs must delegate Command::Preflight to preflight_cmd::run"
    );
}

#[test]
fn preflight_targets_json_is_deterministic_with_honest_evidence() {
    let dir = create_project(false);
    let root = dir.path().to_str().expect("utf-8 path");
    let args = [
        "preflight",
        root,
        "--targets",
        "src/domain/money/money.ts",
        "--format",
        "json",
    ];
    let first = svelo(&args);
    let second = svelo(&args);
    assert_eq!(
        first.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout, "JSON must be deterministic");
    let report: Value = serde_json::from_slice(&first.stdout).expect("valid PreflightReport");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["risk_level"], "low");
    assert_eq!(report["scope"]["mode"], "targets");
    assert_eq!(
        report["scope"]["targets"],
        serde_json::json!(["src/domain/money/money.ts"])
    );
    for key in [
        "layers_and_rules",
        "impact",
        "tests",
        "hotspots",
        "reviewers",
        "security",
    ] {
        assert!(report["evidence_status"].get(key).is_some(), "{key}");
    }
    assert_eq!(report["tests"]["status"], "not_imported");
    assert!(report["tests"].get("count").is_none());
    assert_eq!(report["security"]["status"], "not_imported");
    assert!(report["security"].get("count").is_none());
    assert!(
        report["impact"]["items"]
            .as_array()
            .expect("impact items")
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("invoice.ts"))),
        "impact must include dependent invoice.ts: {}",
        report["impact"]
    );
    assert!(
        report["reviewers"]["items"]
            .as_array()
            .expect("reviewer items")
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("@domain-team"))),
        "reviewers must include @domain-team: {}",
        report["reviewers"]
    );
}

#[test]
fn preflight_targets_text_and_quiet_are_deterministic() {
    let dir = create_project(false);
    let root = dir.path().to_str().expect("utf-8 path");
    let args = [
        "preflight",
        root,
        "--targets",
        "src/domain/money/money.ts",
        "--format",
        "text",
    ];
    let first = svelo(&args);
    let second = svelo(&args);
    let default = svelo(&["preflight", root, "--targets", "src/domain/money/money.ts"]);
    assert_eq!(
        first.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout, "text must be deterministic");
    assert_eq!(first.stdout, default.stdout, "default must match text");
    let stdout = String::from_utf8(first.stdout).expect("utf-8 text");
    let lower = stdout.to_ascii_lowercase();
    assert!(!stdout.trim_start().starts_with('{'), "must not emit JSON");
    assert!(lower.contains("low"), "must report risk level:\n{stdout}");
    assert!(stdout.contains("invoice.ts"), "must show impact:\n{stdout}");
    assert!(
        stdout.contains("@domain-team"),
        "must show reviewer:\n{stdout}"
    );
    assert!(
        lower.contains("not_imported") || lower.contains("not imported"),
        "must show honest unimported evidence status:\n{stdout}"
    );

    let quiet = svelo(&[
        "preflight",
        root,
        "--targets",
        "src/domain/money/money.ts",
        "--quiet",
    ]);
    assert_eq!(quiet.status.code(), Some(0));
    assert!(quiet.stdout.is_empty(), "--quiet must suppress stdout");
}

#[test]
fn preflight_detects_layer_violation_and_multiple_targets() {
    let dir = create_project(false);
    write_file(
        dir.path(),
        "src/domain/money/money.ts",
        "import { invoice } from '../../app/billing/invoice';\nexport const money = () => invoice();\n",
    );
    let root = dir.path().to_str().expect("utf-8 path");
    let json_out = svelo(&[
        "preflight",
        root,
        "--targets",
        "src/domain/money/money.ts",
        "--targets",
        "src/app/billing/invoice.ts",
        "--format",
        "json",
    ]);
    assert_eq!(
        json_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let report: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(report["risk_level"], "high");
    assert_eq!(
        report["scope"]["targets"],
        serde_json::json!(["src/app/billing/invoice.ts", "src/domain/money/money.ts"])
    );
    assert!(
        report["layers_and_rules"]["count"].as_u64().unwrap_or(0) >= 1,
        "expected layer violation finding: {}",
        report["layers_and_rules"]
    );

    let text_out = svelo(&[
        "preflight",
        root,
        "--targets",
        "src/domain/money/money.ts",
        "--format",
        "text",
    ]);
    assert_eq!(text_out.status.code(), Some(0));
    let stdout = String::from_utf8(text_out.stdout).expect("utf-8 text");
    assert!(
        stdout.to_ascii_lowercase().contains("high"),
        "text output must reflect high risk:\n{stdout}"
    );
}

#[test]
fn preflight_staged_and_base_modes_detect_git_changes() {
    let dir = create_project(true);
    let root = dir.path();
    let root_str = root.to_str().expect("utf-8 path");
    write_file(
        root,
        "src/domain/money/money.ts",
        "export const money = () => 99;\n",
    );
    git(root, &["add", "src/domain/money/money.ts"]);
    // Unstaged modification must not appear in `--staged` scope.
    write_file(
        root,
        "src/other/unrelated.ts",
        "export const unrelated = () => 8;\n",
    );

    let staged_json = svelo(&["preflight", root_str, "--staged", "--format", "json"]);
    assert_eq!(
        staged_json.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&staged_json.stderr)
    );
    let report: Value = serde_json::from_slice(&staged_json.stdout).expect("valid JSON");
    assert_eq!(report["scope"]["mode"], "staged");
    assert_eq!(report["scope"]["staged"], true);
    assert_eq!(
        report["scope"]["targets"],
        serde_json::json!(["src/domain/money/money.ts"])
    );
    assert!(
        report["impact"]["items"]
            .as_array()
            .expect("impact items")
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("invoice.ts"))),
        "staged preflight must compute reverse impact: {}",
        report["impact"]
    );

    let staged_text_a = svelo(&["preflight", root_str, "--staged", "--format", "text"]);
    let staged_text_b = svelo(&["preflight", root_str, "--staged", "--format", "text"]);
    assert_eq!(staged_text_a.status.code(), Some(0));
    assert_eq!(staged_text_a.stdout, staged_text_b.stdout);
    let staged_text = String::from_utf8(staged_text_a.stdout).expect("utf-8");
    assert!(staged_text.contains("invoice.ts"), "{staged_text}");

    // Default path (current directory) with `--base HEAD` sees all worktree/index changes.
    let base_json = svelo_in(root, &["preflight", "--base", "HEAD", "--format", "json"]);
    assert_eq!(
        base_json.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&base_json.stderr)
    );
    let base_report: Value = serde_json::from_slice(&base_json.stdout).expect("valid JSON");
    assert_eq!(base_report["scope"]["mode"], "base");
    assert_eq!(base_report["scope"]["base"], "HEAD");
    assert_eq!(
        base_report["scope"]["targets"],
        serde_json::json!(["src/domain/money/money.ts", "src/other/unrelated.ts"])
    );
}

#[test]
fn preflight_usage_errors_exit_2() {
    let dir = create_project(true);
    let root = dir.path().to_str().expect("utf-8 path");
    let t = "src/domain/money/money.ts";
    for args in [
        vec!["preflight", root],
        vec!["preflight", root, "--staged", "--base", "HEAD"],
        vec!["preflight", root, "--staged", "--targets", t],
        vec!["preflight", root, "--base", "HEAD", "--targets", t],
        vec![
            "preflight",
            root,
            "--staged",
            "--base",
            "HEAD",
            "--targets",
            t,
        ],
        vec!["preflight", root, "--targets", t, "--format", "mermaid"],
        vec!["preflight", root, "--targets", t, "--format", "sarif"],
        vec!["preflight", root, "--targets", t, "--format", "dot"],
    ] {
        let out = svelo(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("unrecognized subcommand"),
            "preflight subcommand must exist for {args:?}: {stderr}"
        );
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected usage exit 2 for {args:?}, stderr: {stderr}"
        );
    }
}

#[test]
fn preflight_invalid_inputs_and_unknown_ref_fail() {
    let dir = create_project(true);
    let root = dir.path().to_str().expect("utf-8 path");
    for args in [
        vec![
            "preflight",
            root,
            "--targets",
            "../outside.ts",
            "--format",
            "json",
        ],
        vec![
            "preflight",
            root,
            "--base=--upload-pack=evil",
            "--format",
            "json",
        ],
    ] {
        let out = svelo(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("unrecognized subcommand"),
            "preflight subcommand must exist for {args:?}: {stderr}"
        );
        assert!(
            matches!(out.status.code(), Some(2 | 3)),
            "expected exit 2 or 3 for {args:?}, got {:?}, stderr: {stderr}",
            out.status.code()
        );
    }
    let missing_ref = svelo(&["preflight", root, "--base", "no-such-preflight-ref"]);
    let stderr = String::from_utf8_lossy(&missing_ref.stderr);
    assert!(
        !stderr.contains("unrecognized subcommand"),
        "preflight subcommand must exist: {stderr}"
    );
    assert_eq!(missing_ref.status.code(), Some(3), "stderr: {stderr}");
}

#[test]
fn help_dialog_and_german_po_document_preflight() {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui");
    let slint = fs::read_to_string(ui_dir.join("ui/help_dialog.slint")).expect("help_dialog.slint");
    let po_text = fs::read_to_string(ui_dir.join("lang/de/help.po")).expect("lang/de/help.po");
    let po = parse_po_entries(&po_text);

    let cli_start = slint
        .find("property <[HelpBlock]> cli:")
        .expect("cli help section");
    let mcp_start = slint
        .find("property <[HelpBlock]> mcp:")
        .expect("mcp help section");
    let cli_section = &slint[cli_start..mcp_start];
    let mcp_section = &slint[mcp_start..];

    assert_help_entry_translated(cli_section, "svelo preflight", &po);
    assert_help_entry_translated(mcp_section, "preflight", &po);
}
