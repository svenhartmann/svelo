//! Integration tests for `svelo agent init` (ADR 0031 T08).

use std::fs;
use std::process::Command;

use serde_json::Value;

fn svelo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
}

#[test]
fn agent_init_dry_run_and_idempotency_for_all_targets() {
    for target in ["claude", "cursor", "codex", "generic"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();

        // --dry-run creates zero files/dirs and reports create actions in JSON.
        let dry = svelo()
            .args([
                "--format",
                "json",
                "agent",
                "init",
                root,
                "--target",
                target,
                "--dry-run",
            ])
            .output()
            .unwrap();
        assert_eq!(dry.status.code(), Some(0), "target={target}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let dv: Value = serde_json::from_slice(&dry.stdout).unwrap();
        assert_eq!(dv["dry_run"], true);
        let entries = dv["entries"].as_array().unwrap();
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|e| e["action"] == "create"));

        // Run 1: creates files.
        let run1 = svelo()
            .args(["agent", "init", root, "--target", target])
            .output()
            .unwrap();
        assert_eq!(run1.status.code(), Some(0), "target={target}");
        assert!(String::from_utf8_lossy(&run1.stdout).contains("create"));

        // Run 2: idempotent unchanged.
        let run2 = svelo()
            .args([
                "--format", "json", "agent", "init", root, "--target", target,
            ])
            .output()
            .unwrap();
        assert_eq!(run2.status.code(), Some(0), "target={target}");
        let v2: Value = serde_json::from_slice(&run2.stdout).unwrap();
        assert!(
            v2["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["action"] == "unchanged"),
            "target={target}, v2={v2}"
        );
    }
}

#[test]
fn agent_init_errors_exit_3_on_broken_json_markers_and_symlinks() {
    // Broken JSON -> exit 3, file preserved
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".mcp.json"), "{not-valid").unwrap();
    let out = svelo()
        .args([
            "agent",
            "init",
            dir.path().to_str().unwrap(),
            "--target",
            "claude",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        fs::read_to_string(dir.path().join(".mcp.json")).unwrap(),
        "{not-valid"
    );

    // Malformed Markdown markers -> exit 3, file preserved
    let dir2 = tempfile::tempdir().unwrap();
    let broken_md = "Intro\n<!-- svelo:agent-instructions:end -->\n";
    fs::write(dir2.path().join("AGENTS.md"), broken_md).unwrap();
    let out2 = svelo()
        .args([
            "agent",
            "init",
            dir2.path().to_str().unwrap(),
            "--target",
            "generic",
        ])
        .output()
        .unwrap();
    assert_eq!(out2.status.code(), Some(3));
    assert_eq!(
        fs::read_to_string(dir2.path().join("AGENTS.md")).unwrap(),
        broken_md
    );

    // Symlink target -> exit 3
    #[cfg(unix)]
    {
        let dir3 = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("ext.json");
        fs::write(&target, "{}\n").unwrap();
        std::os::unix::fs::symlink(&target, dir3.path().join(".mcp.json")).unwrap();
        let out3 = svelo()
            .args([
                "agent",
                "init",
                dir3.path().to_str().unwrap(),
                "--target",
                "claude",
            ])
            .output()
            .unwrap();
        assert_eq!(out3.status.code(), Some(3));
        assert_eq!(fs::read_to_string(&target).unwrap(), "{}\n");
    }
}

#[test]
fn agent_init_user_flag_uses_isolated_home_and_codex_skips_manual_entry() {
    let proj = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();

    let out = svelo()
        .env("HOME", home.path())
        .args([
            "--format",
            "json",
            "agent",
            "init",
            proj.path().to_str().unwrap(),
            "--target",
            "claude",
            "--user",
            "--no-hook",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["user_scope"], true);
    assert_eq!(fs::read_dir(proj.path()).unwrap().count(), 0);
    assert!(home.path().join(".claude/mcp.json").is_file());
    assert!(home.path().join(".claude/CLAUDE.md").is_file());
    assert!(!home.path().join(".claude/settings.json").exists());

    // Codex manual entry -> exit 0, skip with skipped_manual_entry
    let codex_proj = tempfile::tempdir().unwrap();
    fs::create_dir_all(codex_proj.path().join(".codex")).unwrap();
    fs::write(
        codex_proj.path().join(".codex/config.toml"),
        "[mcp_servers.svelo]\ncommand = \"custom\"\n",
    )
    .unwrap();
    let cout = svelo()
        .args([
            "--format",
            "json",
            "agent",
            "init",
            codex_proj.path().to_str().unwrap(),
            "--target",
            "codex",
        ])
        .output()
        .unwrap();
    assert_eq!(cout.status.code(), Some(0));
    let cv: Value = serde_json::from_slice(&cout.stdout).unwrap();
    assert_eq!(cv["entries"][0]["action"], "skip");
    assert_eq!(cv["entries"][0]["reason"], "skipped_manual_entry");
}
