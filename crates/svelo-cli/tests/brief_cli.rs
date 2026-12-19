//! End-to-end CLI tests for `simulate --brief`, `suggest --plans --brief`,
//! `verify-brief`, and `mcp --profile` (ADR 0031 T01 & T03).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Output, Stdio};

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir");
    for entry in fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy file");
        }
    }
}

fn copy_ts_cyclic() -> TempDir {
    let dir = tempdir().expect("tempdir");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-cyclic");
    copy_dir_recursive(&fixture, dir.path());
    dir
}

fn svelo(args: &[&str]) -> Output {
    Command::cargo_bin("svelo")
        .expect("svelo binary")
        .args(args)
        .output()
        .expect("run svelo")
}

#[test]
fn simulate_brief_and_verify_brief_e2e_lifecycle() {
    let dir = copy_ts_cyclic();
    let root = dir.path().to_str().unwrap();
    let brief_path = dir.path().join("brief.json");
    let brief_arg = brief_path.to_str().unwrap();

    // 1. Default simulate without --brief stays unchanged (SimDelta text).
    let delta = svelo(&["simulate", root, "--cut", "b/beta.ts,a/alpha.ts"]);
    assert_eq!(
        delta.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&delta.stderr)
    );
    let delta_text = String::from_utf8_lossy(&delta.stdout);
    assert!(delta_text.contains("SCCs: 2 -> 1"), "{delta_text}");

    // 2. simulate --brief defaults to Markdown (and accepts --format md).
    let md = svelo(&["simulate", root, "--cut", "b/beta.ts,a/alpha.ts", "--brief"]);
    assert_eq!(
        md.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&md.stderr)
    );
    let md_text = String::from_utf8_lossy(&md.stdout);
    assert!(md_text.contains("# Refactoring Brief:"), "{md_text}");
    assert!(md_text.contains("svelo verify-brief"), "{md_text}");

    let md_alias = svelo(&[
        "simulate",
        root,
        "--cut",
        "b/beta.ts,a/alpha.ts",
        "--brief",
        "--format",
        "md",
    ]);
    assert_eq!(md_alias.status.code(), Some(0));
    assert_eq!(md_alias.stdout, md.stdout);

    // 3. Invalid --format with --brief -> exit 2.
    let bad_fmt = svelo(&[
        "simulate",
        root,
        "--cut",
        "b/beta.ts,a/alpha.ts",
        "--brief",
        "--format",
        "text",
    ]);
    assert_eq!(bad_fmt.status.code(), Some(2));

    // 4. simulate --brief --format json --out brief.json
    let json_out = svelo(&[
        "simulate",
        root,
        "--cut",
        "b/beta.ts,a/alpha.ts",
        "--brief",
        "--format",
        "json",
        "--out",
        brief_arg,
    ]);
    assert_eq!(
        json_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let brief_val: Value = serde_json::from_str(&fs::read_to_string(&brief_path).unwrap()).unwrap();
    assert_eq!(brief_val["schema_version"], 1);
    assert_eq!(
        brief_val["target_invariants"]["resolved_cycles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 5. verify-brief before fix -> exit 1 with file:line evidence.
    let before = svelo(&["verify-brief", brief_arg, root]);
    assert_eq!(
        before.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&before.stdout)
    );
    let before_out = String::from_utf8_lossy(&before.stdout);
    assert!(before_out.contains("FAIL:"), "{before_out}");
    assert!(before_out.contains("beta.ts:1:"), "{before_out}");

    // 6. Remove cyclic import in src/b/beta.ts -> verify-brief exits 0.
    fs::write(
        dir.path().join("src/b/beta.ts"),
        "export function beta(input: string): string { return input; }\n",
    )
    .unwrap();
    let after = svelo(&["verify-brief", brief_arg, root, "--format", "json"]);
    assert_eq!(
        after.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&after.stdout)
    );
    let after_val: Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(after_val["status"], "pass");

    // 7. Introduce a new cycle (g/eta.ts -> f/zeta.ts) -> verify-brief exits 1.
    fs::write(
        dir.path().join("src/g/eta.ts"),
        "import { zeta } from \"../f/zeta\";\nexport function eta(item: string): string { return zeta([item])[0] ?? item; }\n",
    )
    .unwrap();
    let regressed = svelo(&["verify-brief", brief_arg, root]);
    assert_eq!(regressed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&regressed.stdout).contains("no_new_cycles"));
}

#[test]
fn suggest_plans_brief_and_error_exit_codes() {
    let dir = copy_ts_cyclic();
    let root = dir.path().to_str().unwrap();
    let out_file = dir.path().join("plan-brief.json");

    // Valid suggest --cycle scc-1 --plans --brief --format json --out
    let ok = svelo(&[
        "suggest",
        root,
        "--cycle",
        "scc-1",
        "--plans",
        "--brief",
        "--plan",
        "1",
        "--format",
        "json",
        "--out",
        out_file.to_str().unwrap(),
    ]);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let val: Value = serde_json::from_str(&fs::read_to_string(&out_file).unwrap()).unwrap();
    assert_eq!(val["created_from"]["source"], "repair_plan");
    assert_eq!(val["created_from"]["cycle_id"], "scc-1");

    // --brief without --plans or without --cycle -> exit 2.
    assert_eq!(
        svelo(&["suggest", root, "--cycle", "scc-1", "--brief"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        svelo(&["suggest", root, "--plans", "--brief"])
            .status
            .code(),
        Some(2)
    );
    // Out-of-range --plan -> exit 2.
    assert_eq!(
        svelo(&[
            "suggest", root, "--cycle", "scc-1", "--plans", "--brief", "--plan", "9"
        ])
        .status
        .code(),
        Some(2)
    );

    // verify-brief invalid format -> exit 2; missing/corrupt/bad schema -> exit 3.
    assert_eq!(
        svelo(&[
            "verify-brief",
            out_file.to_str().unwrap(),
            root,
            "--format",
            "dot"
        ])
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        svelo(&[
            "verify-brief",
            dir.path().join("nope.json").to_str().unwrap(),
            root
        ])
        .status
        .code(),
        Some(3)
    );
    let corrupt = dir.path().join("corrupt.json");
    fs::write(&corrupt, "{bad").unwrap();
    assert_eq!(
        svelo(&["verify-brief", corrupt.to_str().unwrap(), root])
            .status
            .code(),
        Some(3)
    );
    let mut bad_schema = val;
    bad_schema["schema_version"] = serde_json::json!(99);
    let bad_path = dir.path().join("bad-ver.json");
    fs::write(&bad_path, serde_json::to_string(&bad_schema).unwrap()).unwrap();
    assert_eq!(
        svelo(&["verify-brief", bad_path.to_str().unwrap(), root])
            .status
            .code(),
        Some(3)
    );

    // Invalid mcp --profile -> exit 2.
    assert_eq!(
        svelo(&["mcp", "--root", root, "--profile", "bogus"])
            .status
            .code(),
        Some(2)
    );
}

fn mcp_probe(args: &[&str]) -> (Value, Value) {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn svelo mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |msg: Value| {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
    };
    let mut read = || {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap_or_else(|e| panic!("bad json {line:?}: {e}"))
    };
    send(json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "cli-test", "version": "1"}}
    }));
    let init = read();
    assert!(init.get("result").is_some(), "{init}");
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}));
    let tools_reply = read();
    send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "development_guide", "arguments": {}}
    }));
    let guide_reply = read();
    drop(send);
    let _ = child.kill();
    let _ = child.wait();
    (tools_reply, guide_reply)
}

fn guide_payload(reply: &Value) -> Value {
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("expected text content: {reply}"));
    serde_json::from_str(text).unwrap_or_else(|e| panic!("bad guide json {text}: {e}"))
}

#[test]
fn mcp_defaults_to_compact_profile_and_honors_format_flags() {
    let dir = copy_ts_cyclic();
    let root = dir.path().to_str().unwrap();

    // Default: compact profile (10 tools, <= 7168 B) and compact wire (no record_scope).
    let (default_list, default_guide) = mcp_probe(&["mcp", "--root", root]);
    let default_tools = default_list["result"]["tools"].as_array().unwrap();
    assert_eq!(default_tools.len(), 10, "{default_list}");
    let list_bytes = serde_json::to_vec(&default_list["result"]).unwrap().len();
    assert!(
        list_bytes <= 7 * 1024,
        "compact tools/list must be <= 7168 B, got {list_bytes}"
    );
    let default_payload = guide_payload(&default_guide);
    assert!(
        default_payload.get("record_scope").is_none(),
        "compact wire should omit record_scope: {default_payload}"
    );

    // Compact profile with --format json: 10 tools, full JSON wire (includes record_scope).
    let (json_list, json_guide) = mcp_probe(&["mcp", "--root", root, "--format", "json"]);
    assert_eq!(json_list["result"]["tools"].as_array().unwrap().len(), 10);
    let json_payload = guide_payload(&json_guide);
    assert!(
        json_payload.get("record_scope").is_some(),
        "json wire should include record_scope: {json_payload}"
    );

    // Full profile: > 50 tools, full JSON wire (includes record_scope).
    let (full_list, full_guide) = mcp_probe(&["mcp", "--root", root, "--profile", "full"]);
    assert!(
        full_list["result"]["tools"].as_array().unwrap().len() > 50,
        "{full_list}"
    );
    let full_payload = guide_payload(&full_guide);
    assert!(
        full_payload.get("record_scope").is_some(),
        "full profile should include record_scope: {full_payload}"
    );

    // Foreign format on mcp and compact format on non-mcp -> exit 2.
    assert_eq!(
        svelo(&["mcp", "--root", root, "--format", "sarif"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        svelo(&["check", root, "--format", "compact"]).status.code(),
        Some(2)
    );
}
