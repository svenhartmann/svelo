//! Fail-first CLI integration tests for `svelo adr` (F3) and its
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

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent dir")).expect("mkdir");
    fs::write(path, content).expect("write file");
}

fn create_adr_project(with_drift: bool) -> TempDir {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let config = concat!(
        "derive_layers = false\n",
        "[project]\n",
        "source_roots = [\"src\"]\n",
        "languages = [\"ts\"]\n",
        "[modules]\n",
        "depth = 2\n",
        "[[layers]]\n",
        "name = \"app\"\n",
        "contains = [\"app/**\"]\n",
        "may_depend_on = [\"domain\"]\n",
        "[[layers]]\n",
        "name = \"domain\"\n",
        "contains = [\"domain/**\"]\n",
        "may_depend_on = []\n",
        "[[layers]]\n",
        "name = \"infra\"\n",
        "contains = [\"infra/**\"]\n",
        "may_depend_on = [\"domain\"]\n",
        "[[dependency_rules]]\n",
        "name = \"no-app-to-infra\"\n",
        "from = [\"app/**\"]\n",
        "to = [\"infra/**\"]\n",
        "severity = \"error\"\n",
        "message = \"app must not import infra directly\"\n",
        "[architecture]\n",
        "adr_dir = \"docs/adr\"\n",
        "[[architecture.decisions]]\n",
        "id = \"ADR-0001\"\n",
        "title = \"Domain stays pure\"\n",
        "status = \"accepted\"\n",
        "guards = [\"layer:domain\"]\n",
    );
    write_file(root, "svelo.toml", config);
    let invoice_ts = if with_drift {
        concat!(
            "import { money } from '../../domain/money/money';\n",
            "import { query } from '../../infra/db/repo';\n",
            "export const invoice = () => money() + query();\n",
        )
    } else {
        concat!(
            "import { money } from '../../domain/money/money';\n",
            "export const invoice = () => money() + 1;\n",
        )
    };
    write_file(root, "src/app/billing/invoice.ts", invoice_ts);
    write_file(
        root,
        "src/domain/money/money.ts",
        "export const money = () => 42;\n",
    );
    write_file(
        root,
        "src/infra/db/repo.ts",
        "export const query = () => 1;\n",
    );
    write_file(
        root,
        "docs/adr/0002-app-isolates-infra.md",
        "# ADR 0002: App isolates infra\n\n- **Status:** accepted\n- **Guards:** `dep:no-app-to-infra`\n",
    );
    write_file(
        root,
        "docs/adr/0003-paper-convention.md",
        "# ADR 0003: Manual naming convention\n\n- **Status:** accepted\n",
    );
    write_file(
        root,
        "docs/adr/0004-legacy-store.md",
        "# ADR 0004: Legacy store\n\n- **Status:** superseded\n",
    );
    svelo_engine::load_config(None, root).expect("adr fixture svelo.toml must parse");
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
fn adr_args_and_main_wiring_respect_box_contract() {
    let help = svelo(&["adr", "--help"]);
    assert_eq!(
        help.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&help.stderr)
    );
    let stdout = String::from_utf8_lossy(&help.stdout);
    for flag in ["--format", "--fail-on-drift"] {
        assert!(stdout.contains(flag), "missing {flag} in --help:\n{stdout}");
    }
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let args_rs = fs::read_to_string(manifest_dir.join("src/args.rs")).expect("read args.rs");
    assert!(
        args_rs.contains("Adr(Box<AdrArgs>)"),
        "Command::Adr must box AdrArgs against debug stack overflow"
    );
    let main_rs = fs::read_to_string(manifest_dir.join("src/main.rs")).expect("read main.rs");
    assert!(
        main_rs.contains("adr_cmd::run"),
        "main.rs must delegate Command::Adr to adr_cmd::run"
    );
}

#[test]
fn adr_json_reports_enforced_drifted_paper_and_superseded() {
    let dir = create_adr_project(true);
    let root = dir.path().to_str().expect("utf-8 path");
    let first = svelo(&["adr", root, "--format", "json"]);
    let second = svelo(&["adr", root, "--format", "json"]);
    assert_eq!(
        first.status.code(),
        Some(0),
        "without --fail-on-drift exit code must be 0, stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        first.stdout, second.stdout,
        "JSON output must be deterministic"
    );

    let cwd_out = svelo_in(dir.path(), &["adr", "--format", "json"]);
    assert_eq!(cwd_out.status.code(), Some(0));
    assert_eq!(
        cwd_out.stdout, first.stdout,
        "default cwd path must match explicit path"
    );

    let report: Value = serde_json::from_slice(&first.stdout).expect("valid AdrDriftReport JSON");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["summary"]["total"], 4);
    assert_eq!(report["summary"]["enforced"], 1);
    assert_eq!(report["summary"]["drifted"], 1);
    assert_eq!(report["summary"]["paper_adr"], 1);
    assert_eq!(report["summary"]["unmeasured"], 0);
    assert_eq!(report["summary"]["superseded"], 1);

    let decisions = report["decisions"].as_array().expect("decisions array");
    assert_eq!(decisions.len(), 4);
    assert_eq!(decisions[0]["id"], "ADR-0001");
    assert_eq!(decisions[0]["status"], "enforced");
    assert_eq!(decisions[0]["guards"][0]["guard"], "layer:domain");
    assert_eq!(decisions[0]["guards"][0]["status"], "enforced");

    assert_eq!(decisions[1]["id"], "ADR-0002");
    assert_eq!(decisions[1]["status"], "drifted");
    assert_eq!(decisions[1]["guards"][0]["guard"], "dep:no-app-to-infra");
    assert_eq!(decisions[1]["guards"][0]["status"], "violated");
    assert!(
        !decisions[1]["guards"][0]["finding_ids"]
            .as_array()
            .expect("finding_ids")
            .is_empty(),
        "violated guard must include finding_ids: {}",
        decisions[1]
    );

    assert_eq!(decisions[2]["id"], "ADR-0003");
    assert_eq!(decisions[2]["status"], "paper_adr");
    assert_eq!(decisions[3]["id"], "ADR-0004");
    assert_eq!(decisions[3]["status"], "superseded");
}

#[test]
fn adr_text_and_quiet_are_deterministic() {
    let dir = create_adr_project(true);
    let root = dir.path().to_str().expect("utf-8 path");
    let first = svelo(&["adr", root, "--format", "text"]);
    let second = svelo(&["adr", root, "--format", "text"]);
    let default = svelo(&["adr", root]);
    assert_eq!(
        first.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        first.stdout, second.stdout,
        "text output must be deterministic"
    );
    assert_eq!(
        first.stdout, default.stdout,
        "default format must match --format text"
    );

    let stdout = String::from_utf8(first.stdout).expect("utf-8 text");
    let lower = stdout.to_ascii_lowercase();
    assert!(
        !stdout.trim_start().starts_with('{'),
        "text must not emit JSON"
    );
    for needle in [
        "ADR-0001",
        "ADR-0002",
        "ADR-0003",
        "ADR-0004",
        "layer:domain",
        "dep:no-app-to-infra",
    ] {
        assert!(
            stdout.contains(needle),
            "missing `{needle}` in text:\n{stdout}"
        );
    }
    for status in ["enforced", "drifted", "violated"] {
        assert!(
            lower.contains(status),
            "missing `{status}` in text:\n{stdout}"
        );
    }
    assert!(
        lower.contains("paper_adr") || lower.contains("paper-adr") || lower.contains("paper adr"),
        "missing paper ADR status in text:\n{stdout}"
    );

    let quiet = svelo(&["adr", root, "--quiet"]);
    assert_eq!(quiet.status.code(), Some(0));
    assert!(quiet.stdout.is_empty(), "--quiet must suppress stdout");
}

#[test]
fn adr_fail_on_drift_exits_1_only_when_drifted_positive() {
    let drifted_dir = create_adr_project(true);
    let drifted_root = drifted_dir.path().to_str().expect("utf-8 path");
    let fail_json = svelo(&["adr", drifted_root, "--fail-on-drift", "--format", "json"]);
    assert_eq!(
        fail_json.status.code(),
        Some(1),
        "expected exit 1 with drifted > 0, stderr: {}",
        String::from_utf8_lossy(&fail_json.stderr)
    );
    let fail_report: Value = serde_json::from_slice(&fail_json.stdout).expect("valid JSON");
    assert_eq!(fail_report["summary"]["drifted"], 1);

    let fail_text = svelo(&["adr", drifted_root, "--fail-on-drift", "--format", "text"]);
    assert_eq!(fail_text.status.code(), Some(1));
    assert!(!fail_text.stdout.is_empty());

    let fail_quiet = svelo(&["adr", drifted_root, "--fail-on-drift", "--quiet"]);
    assert_eq!(fail_quiet.status.code(), Some(1));
    assert!(fail_quiet.stdout.is_empty());

    let clean_dir = create_adr_project(false);
    let clean_root = clean_dir.path().to_str().expect("utf-8 path");
    let pass_json = svelo(&["adr", clean_root, "--fail-on-drift", "--format", "json"]);
    assert_eq!(
        pass_json.status.code(),
        Some(0),
        "expected exit 0 when drifted == 0 (even with PaperAdr/Enforced), stderr: {}",
        String::from_utf8_lossy(&pass_json.stderr)
    );
    let pass_report: Value = serde_json::from_slice(&pass_json.stdout).expect("valid JSON");
    assert_eq!(pass_report["summary"]["drifted"], 0);
    assert_eq!(pass_report["summary"]["enforced"], 2);
    assert_eq!(pass_report["summary"]["paper_adr"], 1);
    assert_eq!(pass_report["summary"]["superseded"], 1);

    let pass_text = svelo(&["adr", clean_root, "--fail-on-drift", "--format", "text"]);
    assert_eq!(pass_text.status.code(), Some(0));
}

#[test]
fn adr_usage_errors_exit_2() {
    let dir = create_adr_project(false);
    let root = dir.path().to_str().expect("utf-8 path");
    for format in ["mermaid", "sarif", "dot"] {
        let out = svelo(&["adr", root, "--format", format]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("unrecognized subcommand"),
            "adr subcommand must exist for --format {format}: {stderr}"
        );
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected usage exit 2 for --format {format}, stderr: {stderr}"
        );
    }
}

#[test]
fn help_dialog_and_german_po_document_adr_cli_only() {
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

    assert_help_entry_translated(cli_section, "svelo adr", &po);
    assert!(
        !mcp_section.contains("{ title: \"adr\""),
        "MCP help tab must not add a nonexistent `adr` MCP tool"
    );
}
