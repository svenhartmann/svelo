//! Unit tests for `svelo_engine::agent_init` (ADR 0031 T08).

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::agent_init::{
    AgentInitOptions, AgentMcpProfile, AgentTarget, FileChangeKind, init_agent,
};

fn default_opts(target: AgentTarget) -> AgentInitOptions {
    AgentInitOptions {
        target,
        mcp_profile: AgentMcpProfile::Compact,
        install_hook: true,
        block: false,
        dry_run: false,
        user_home: None,
    }
}

fn read_bytes(root: &Path, rel: &str) -> Vec<u8> {
    fs::read(root.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

#[test]
fn idempotent_across_all_four_targets() {
    let cases = [
        (
            AgentTarget::Claude,
            vec![".mcp.json", "CLAUDE.md", ".claude/settings.json"],
        ),
        (
            AgentTarget::Cursor,
            vec![
                ".cursor/mcp.json",
                ".cursor/rules/svelo.mdc",
                ".cursor/hooks.json",
            ],
        ),
        (AgentTarget::Codex, vec![".codex/config.toml", "AGENTS.md"]),
        (
            AgentTarget::Generic,
            vec![".svelo/agent-mcp.json", "AGENTS.md"],
        ),
    ];

    for (target, expected_paths) in cases {
        let dir = tempfile::tempdir().unwrap();
        let opts = default_opts(target);
        let first = init_agent(dir.path(), &opts).unwrap();
        let got_paths: Vec<&str> = first.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(got_paths, expected_paths, "target={target:?}");
        assert!(
            first
                .entries
                .iter()
                .all(|e| e.action == FileChangeKind::Create)
        );
        let snap: Vec<Vec<u8>> = expected_paths
            .iter()
            .map(|p| read_bytes(dir.path(), p))
            .collect();

        // Second run must be 100% unchanged and byte-identical.
        let second = init_agent(dir.path(), &opts).unwrap();
        assert!(
            second
                .entries
                .iter()
                .all(|e| e.action == FileChangeKind::Unchanged),
            "second run for {target:?}: {:?}",
            second.entries
        );
        for (p, before) in expected_paths.iter().zip(&snap) {
            assert_eq!(&read_bytes(dir.path(), p), before, "diff on {p}");
        }
    }
}

#[test]
fn preserves_foreign_json_markdown_and_toml_entries() {
    // Claude: preserve other MCP server, other settings keys, other PostToolUse hook, and CLAUDE.md prose
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".mcp.json"),
        r#"{"customFlag":true,"mcpServers":{"other":{"command":"other-mcp","args":[]}}}"#,
    )
    .unwrap();
    fs::create_dir_all(dir.path().join(".claude")).unwrap();
    fs::write(
        dir.path().join(".claude/settings.json"),
        r#"{"permissions":{"allow":["Read"]},"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[]}],"PostToolUse":[{"matcher":"Write","hooks":[{"type":"command","command":"echo hi"}]}]}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("CLAUDE.md"),
        "# Project Notes\n\nKeep this intro.\n",
    )
    .unwrap();

    let report = init_agent(dir.path(), &default_opts(AgentTarget::Claude)).unwrap();
    assert!(
        report
            .entries
            .iter()
            .all(|e| e.action == FileChangeKind::Update)
    );

    let mcp: Value = serde_json::from_slice(&read_bytes(dir.path(), ".mcp.json")).unwrap();
    assert_eq!(mcp["customFlag"], true);
    assert_eq!(mcp["mcpServers"]["other"]["command"], "other-mcp");
    assert_eq!(
        mcp["mcpServers"]["svelo"]["args"],
        serde_json::json!(["mcp", "--root", ".", "--profile", "compact"])
    );

    let settings: Value =
        serde_json::from_slice(&read_bytes(dir.path(), ".claude/settings.json")).unwrap();
    assert_eq!(settings["permissions"]["allow"][0], "Read");
    assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "Bash");
    let post = settings["hooks"]["PostToolUse"].as_array().unwrap();
    assert_eq!(post.len(), 2);
    assert_eq!(post[0]["hooks"][0]["command"], "echo hi");
    assert_eq!(
        post[1]["hooks"][0]["command"],
        "svelo agent hook --target claude"
    );

    // Updating with --block updates existing svelo hook in place without duplicating.
    let mut block_opts = default_opts(AgentTarget::Claude);
    block_opts.block = true;
    init_agent(dir.path(), &block_opts).unwrap();
    let settings2: Value =
        serde_json::from_slice(&read_bytes(dir.path(), ".claude/settings.json")).unwrap();
    let post2 = settings2["hooks"]["PostToolUse"].as_array().unwrap();
    assert_eq!(post2.len(), 2);
    assert_eq!(
        post2[1]["hooks"][0]["command"],
        "svelo agent hook --target claude --block"
    );

    let claude_md = String::from_utf8(read_bytes(dir.path(), "CLAUDE.md")).unwrap();
    assert!(claude_md.starts_with("# Project Notes\n\nKeep this intro."));
    assert!(claude_md.contains("<!-- svelo:agent-instructions:start v1 -->"));
    assert!(claude_md.contains("<!-- svelo:agent-instructions:end -->"));
}

#[test]
fn cursor_frontmatter_and_no_hook_and_codex_manual_skip() {
    let cursor_dir = tempfile::tempdir().unwrap();
    let mut opts = default_opts(AgentTarget::Cursor);
    opts.install_hook = false;
    opts.mcp_profile = AgentMcpProfile::Full;
    let rep = init_agent(cursor_dir.path(), &opts).unwrap();
    assert_eq!(rep.entries.len(), 2);
    assert!(!cursor_dir.path().join(".cursor/hooks.json").exists());
    let mdc = String::from_utf8(read_bytes(cursor_dir.path(), ".cursor/rules/svelo.mdc")).unwrap();
    assert!(mdc.contains("alwaysApply: true"));
    let mcp: Value =
        serde_json::from_slice(&read_bytes(cursor_dir.path(), ".cursor/mcp.json")).unwrap();
    assert_eq!(
        mcp["mcpServers"]["svelo"]["args"],
        serde_json::json!(["mcp", "--root", ".", "--profile", "full"])
    );

    // Codex with hand-written [mcp_servers.svelo] -> skipped_manual_entry, untouched
    let codex_dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(codex_dir.path().join(".codex")).unwrap();
    let manual = "[mcp_servers.svelo]\ncommand = \"custom-ag\"\nargs = [\"mcp\"]\n";
    fs::write(codex_dir.path().join(".codex/config.toml"), manual).unwrap();
    let codex_rep = init_agent(codex_dir.path(), &default_opts(AgentTarget::Codex)).unwrap();
    assert_eq!(codex_rep.entries[0].path, ".codex/config.toml");
    assert_eq!(codex_rep.entries[0].action, FileChangeKind::Skip);
    assert_eq!(
        codex_rep.entries[0].reason.as_deref(),
        Some("skipped_manual_entry")
    );
    assert_eq!(
        fs::read_to_string(codex_dir.path().join(".codex/config.toml")).unwrap(),
        manual
    );
}

#[test]
fn rejects_broken_json_malformed_markers_and_symlinks_without_overwriting() {
    // Broken JSON
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".mcp.json"), "{broken json").unwrap();
    assert!(init_agent(dir.path(), &default_opts(AgentTarget::Claude)).is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join(".mcp.json")).unwrap(),
        "{broken json"
    );
    assert!(!dir.path().join("CLAUDE.md").exists());

    // Malformed Markdown markers
    let dir2 = tempfile::tempdir().unwrap();
    let bad_md = "# Hello\n<!-- svelo:agent-instructions:start v1 -->\nno end marker\n";
    fs::write(dir2.path().join("CLAUDE.md"), bad_md).unwrap();
    assert!(init_agent(dir2.path(), &default_opts(AgentTarget::Claude)).is_err());
    assert_eq!(
        fs::read_to_string(dir2.path().join("CLAUDE.md")).unwrap(),
        bad_md
    );

    // Symlink target or parent dir rejected
    #[cfg(unix)]
    {
        let dir3 = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join("sentinel.json");
        fs::write(&sentinel, "original").unwrap();
        std::os::unix::fs::symlink(&sentinel, dir3.path().join(".mcp.json")).unwrap();
        assert!(init_agent(dir3.path(), &default_opts(AgentTarget::Claude)).is_err());
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "original");

        let dir4 = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir4.path().join(".claude")).unwrap();
        assert!(init_agent(dir4.path(), &default_opts(AgentTarget::Claude)).is_err());
        assert!(!outside.path().join("settings.json").exists());
    }
}

#[test]
fn dry_run_makes_zero_fs_changes_and_user_scope_writes_to_isolated_home() {
    let dir = tempfile::tempdir().unwrap();
    let mut dry = default_opts(AgentTarget::Claude);
    dry.dry_run = true;
    let rep = init_agent(dir.path(), &dry).unwrap();
    assert!(rep.dry_run);
    assert_eq!(rep.entries.len(), 3);
    assert!(
        rep.entries
            .iter()
            .all(|e| e.action == FileChangeKind::Create)
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    // --user scope writes only to isolated temp home, not project root
    let proj = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut user_opts = default_opts(AgentTarget::Codex);
    user_opts.user_home = Some(home.path().to_path_buf());
    let urep = init_agent(proj.path(), &user_opts).unwrap();
    assert!(urep.user_scope);
    assert_eq!(fs::read_dir(proj.path()).unwrap().count(), 0);
    assert!(home.path().join(".codex/config.toml").is_file());
    assert!(home.path().join(".codex/AGENTS.md").is_file());
}

#[test]
fn instructions_block_documents_validate_plan_and_ten_tool_compact_profile() {
    let compact_dir = tempfile::tempdir().unwrap();
    init_agent(compact_dir.path(), &default_opts(AgentTarget::Claude)).unwrap();
    let claude_md = String::from_utf8(read_bytes(compact_dir.path(), "CLAUDE.md")).unwrap();
    assert!(
        claude_md.contains("10-tool profile"),
        "expected 10-tool compact profile note in CLAUDE.md:\n{claude_md}"
    );
    assert!(
        claude_md.contains("`validate_plan`"),
        "expected validate_plan workflow step in CLAUDE.md:\n{claude_md}"
    );
    for tool in [
        "development_guide",
        "architecture_atlas",
        "preflight",
        "change_context",
        "inspect",
        "validate_plan",
        "simulate",
        "check",
        "compare",
        "verify_brief",
    ] {
        assert!(
            claude_md.contains(&format!("`{tool}`")),
            "compact instructions missing `{tool}`:\n{claude_md}"
        );
    }

    let full_dir = tempfile::tempdir().unwrap();
    let mut full_opts = default_opts(AgentTarget::Codex);
    full_opts.mcp_profile = AgentMcpProfile::Full;
    init_agent(full_dir.path(), &full_opts).unwrap();
    let agents_md = String::from_utf8(read_bytes(full_dir.path(), "AGENTS.md")).unwrap();
    assert!(
        agents_md.contains("`validate_plan`"),
        "expected validate_plan workflow step in full AGENTS.md:\n{agents_md}"
    );
}
