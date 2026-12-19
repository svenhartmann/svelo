//! Integration tests for `svelo agent hook` (ADR 0031 T07).

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

fn svelo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
}

fn run_with_stdin(args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = svelo()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn svelo");
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_bytes);
    }
    child.wait_with_output().expect("wait svelo")
}

fn ts_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("src/app")).unwrap();
    fs::create_dir_all(dir.path().join("src/lib")).unwrap();
    fs::write(
        dir.path().join("src/app/one.ts"),
        "import { two } from '../lib/two';\nexport const one = two;\n",
    )
    .unwrap();
    fs::write(dir.path().join("src/lib/two.ts"), "export const two = 2;\n").unwrap();
    fs::write(
        dir.path().join("svelo.toml"),
        "[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\nexclude = [\"**/generated/**\"]\n[modules]\ndepth = 0\n",
    )
    .unwrap();
    dir
}

fn warm_cache(dir: &tempfile::TempDir) {
    let out = svelo()
        .args(["scan", dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{:?}", out);
}

#[test]
fn hook_rejects_oversized_and_malformed_stdin_json() {
    let dir = ts_repo();
    let root = dir.path().to_str().unwrap();

    // Malformed JSON -> exit 3
    let broken = run_with_stdin(&["agent", "hook", root, "--target", "claude"], b"{not-json");
    assert_eq!(broken.status.code(), Some(3));

    // > 1 MiB payload -> exit 3, no OOM/panic
    let mut big = Vec::with_capacity(1024 * 1024 + 64);
    big.extend_from_slice(b"{\"tool_input\":{\"file_path\":\"");
    big.resize(1024 * 1024 + 32, b'a');
    big.extend_from_slice(b"\"}}");
    let oversized = run_with_stdin(&["agent", "hook", root, "--target", "claude"], &big);
    assert_eq!(oversized.status.code(), Some(3));

    // Valid JSON without file_path (e.g. Bash tool) -> exit 0, empty stdout
    let no_file = run_with_stdin(
        &["agent", "hook", root, "--target", "claude"],
        br#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#,
    );
    assert_eq!(no_file.status.code(), Some(0));
    assert!(no_file.stdout.is_empty());
}

#[test]
fn hook_ignores_root_escape_symlinks_excluded_and_non_source_files() {
    let dir = ts_repo();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.ts");
    fs::write(&secret, "export const s = 1;\n").unwrap();
    fs::write(dir.path().join("README.md"), "# docs\n").unwrap();
    fs::write(dir.path().join("package-lock.json"), "{}\n").unwrap();
    fs::create_dir_all(dir.path().join("src/generated")).unwrap();
    fs::write(
        dir.path().join("src/generated/gen.ts"),
        "export const g = 1;\n",
    )
    .unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, dir.path().join("src/lib/escape_link.ts")).unwrap();
    }

    let root = dir.path().to_str().unwrap();
    // Note: cache is intentionally COLD; ignored/non-source/escaped paths must still
    // exit 0 with EMPTY output (never loading cache or printing cold-cache hint).
    let mut cases = vec![
        "../outside.ts".to_string(),
        secret.to_str().unwrap().to_string(),
        "README.md".to_string(),
        "package-lock.json".to_string(),
        "src/generated/gen.ts".to_string(),
        "node_modules/pkg/index.ts".to_string(),
    ];
    #[cfg(unix)]
    cases.push("src/lib/escape_link.ts".to_string());

    for path in cases {
        let payload = json!({"tool_input": {"file_path": path}}).to_string();
        let out = run_with_stdin(
            &["agent", "hook", root, "--target", "claude"],
            payload.as_bytes(),
        );
        assert_eq!(out.status.code(), Some(0), "path={path}");
        assert!(
            out.stdout.is_empty(),
            "expected empty stdout for {path}, got: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

#[test]
fn hook_reports_cold_cache_non_blocking_with_scan_hint() {
    let dir = ts_repo();
    let root = dir.path().to_str().unwrap();

    // Claude advisory & --block on cold cache -> BOTH exit 0 with hint containing `svelo scan`
    let payload = json!({"tool_input": {"file_path": "src/lib/two.ts"}}).to_string();
    for extra in [&[][..], &["--block"][..]] {
        let mut args = vec!["agent", "hook", root, "--target", "claude"];
        args.extend_from_slice(extra);
        let out = run_with_stdin(&args, payload.as_bytes());
        assert_eq!(out.status.code(), Some(0));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let ctx = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.contains("svelo scan"), "ctx={ctx}");
    }

    // Cursor cold cache -> exit 0, JSON with svelo scan hint
    let cursor_in = json!({"file_path": "src/lib/two.ts"}).to_string();
    let cursor_out = run_with_stdin(
        &["agent", "hook", root, "--target", "cursor"],
        cursor_in.as_bytes(),
    );
    assert_eq!(cursor_out.status.code(), Some(0));
    let cv: Value = serde_json::from_slice(&cursor_out.stdout).unwrap();
    assert_eq!(cv["status"], "cold_cache_skipped");
    assert!(cv["hint"].as_str().unwrap().contains("svelo scan"));
}

#[test]
fn hook_validates_svelo_toml_immediately() {
    let dir = ts_repo();
    let root = dir.path().to_str().unwrap();
    let payload = json!({"tool_input": {"file_path": "svelo.toml"}}).to_string();

    // Valid config -> exit 0, empty stdout
    let ok = run_with_stdin(
        &["agent", "hook", root, "--target", "claude"],
        payload.as_bytes(),
    );
    assert_eq!(ok.status.code(), Some(0));
    assert!(ok.stdout.is_empty());

    // Broken config -> immediate advisory (exit 0 + PostToolUse JSON) and --block (exit 2)
    fs::write(dir.path().join("svelo.toml"), "[project\nbroken = !!!\n").unwrap();
    let adv = run_with_stdin(
        &["agent", "hook", root, "--target", "claude"],
        payload.as_bytes(),
    );
    assert_eq!(adv.status.code(), Some(0));
    let av: Value = serde_json::from_slice(&adv.stdout).unwrap();
    assert_eq!(av["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    assert!(
        av["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("svelo.toml")
    );

    let blk = run_with_stdin(
        &["agent", "hook", root, "--target", "claude", "--block"],
        payload.as_bytes(),
    );
    assert_eq!(blk.status.code(), Some(2));
    let bv: Value = serde_json::from_slice(&blk.stdout).unwrap();
    assert_eq!(bv["decision"], "block");
}

#[test]
fn hook_clean_edit_and_new_cycle_advisory_and_block_across_targets() {
    let dir = ts_repo();
    warm_cache(&dir);
    let root = dir.path().to_str().unwrap();

    // Clean edit -> exit 0, empty stdout
    fs::write(
        dir.path().join("src/lib/two.ts"),
        "// harmless comment\nexport const two = 2;\n",
    )
    .unwrap();
    let clean_in = json!({"tool_input": {"file_path": "src/lib/two.ts"}}).to_string();
    let clean = run_with_stdin(
        &["agent", "hook", root, "--target", "claude"],
        clean_in.as_bytes(),
    );
    assert_eq!(clean.status.code(), Some(0));
    assert!(clean.stdout.is_empty());

    // Introduce new cycle
    fs::write(
        dir.path().join("src/lib/two.ts"),
        "import { one } from '../app/one';\nexport const two = one;\n",
    )
    .unwrap();

    // Claude advisory -> exit 0, valid PostToolUse JSON
    let claude_adv = run_with_stdin(
        &["agent", "hook", root, "--target", "claude"],
        clean_in.as_bytes(),
    );
    assert_eq!(claude_adv.status.code(), Some(0));
    let cav: Value = serde_json::from_slice(&claude_adv.stdout).unwrap();
    assert_eq!(cav["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    assert!(
        cav["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("Cycle")
    );

    // Claude --block -> exit 2, decision: "block"
    let claude_blk = run_with_stdin(
        &["agent", "hook", root, "--target", "claude", "--block"],
        clean_in.as_bytes(),
    );
    assert_eq!(claude_blk.status.code(), Some(2));
    let cbv: Value = serde_json::from_slice(&claude_blk.stdout).unwrap();
    assert_eq!(cbv["decision"], "block");

    // Cursor advisory (exit 0) and --block (exit 2)
    let cursor_in = json!({"file_path": "src/lib/two.ts"}).to_string();
    let cur_adv = run_with_stdin(
        &["agent", "hook", root, "--target", "cursor"],
        cursor_in.as_bytes(),
    );
    assert_eq!(cur_adv.status.code(), Some(0));
    let curv: Value = serde_json::from_slice(&cur_adv.stdout).unwrap();
    assert_eq!(curv["status"], "advisory");

    let cur_blk = run_with_stdin(
        &["agent", "hook", root, "--target", "cursor", "--block"],
        cursor_in.as_bytes(),
    );
    assert_eq!(cur_blk.status.code(), Some(2));
    let curbv: Value = serde_json::from_slice(&cur_blk.stdout).unwrap();
    assert_eq!(curbv["decision"], "block");

    // Generic positional CLI arg: advisory (exit 0) and --block (exit 1)
    let gen_adv = svelo()
        .args([
            "agent",
            "hook",
            root,
            "--target",
            "generic",
            "src/lib/two.ts",
        ])
        .output()
        .unwrap();
    assert_eq!(gen_adv.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&gen_adv.stdout).contains("Cycle"));

    let gen_blk = svelo()
        .args([
            "agent",
            "hook",
            root,
            "--target",
            "generic",
            "--block",
            "src/lib/two.ts",
        ])
        .output()
        .unwrap();
    assert_eq!(gen_blk.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&gen_blk.stdout).contains("Cycle"));
}

#[test]
fn hook_handles_quotes_spaces_and_special_chars_in_filename() {
    let dir = ts_repo();
    let special = "src/lib/quote's \"file\" $x (1).ts";
    fs::write(dir.path().join(special), "export const special = 1;\n").unwrap();
    fs::write(
        dir.path().join("src/app/one.ts"),
        "import { special } from '../lib/quote\\'s \"file\" $x (1)';\nexport const one = special;\n",
    )
    .unwrap();
    warm_cache(&dir);

    let root = dir.path().to_str().unwrap();
    let payload = json!({"tool_input": {"file_path": special}}).to_string();

    // Clean edit on special filename -> exit 0, empty stdout
    let clean = run_with_stdin(
        &["agent", "hook", root, "--target", "claude"],
        payload.as_bytes(),
    );
    assert_eq!(clean.status.code(), Some(0));
    assert!(clean.stdout.is_empty());

    // Introduce cycle via special filename -> detected cleanly without shell quoting issues
    fs::write(
        dir.path().join(special),
        "import { one } from '../app/one';\nexport const special = one;\n",
    )
    .unwrap();
    let cyclic = run_with_stdin(
        &["agent", "hook", root, "--target", "claude", "--block"],
        payload.as_bytes(),
    );
    assert_eq!(cyclic.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&cyclic.stdout).unwrap();
    assert_eq!(v["decision"], "block");
    assert!(
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains(special)
    );
}
