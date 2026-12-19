//! Idempotent, lossless setup of coding-agent integrations (`svelo agent init`,
//! ADR 0031 T08).
//!
//! Writes or merges MCP server entries, managed instruction blocks and native
//! post-edit hooks for `claude`, `cursor`, `codex` and `generic` targets.
//! Without `--user`, every write stays strictly inside the project root,
//! rejects symlinks on every path component, and commits via atomic temp+rename.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use svelo_core::SveloError;
use tempfile::NamedTempFile;

const MD_START_PREFIX: &str = "<!-- svelo:agent-instructions:start";
const MD_START_LINE: &str = "<!-- svelo:agent-instructions:start v1 -->";
const MD_END_LINE: &str = "<!-- svelo:agent-instructions:end -->";

const TOML_START_PREFIX: &str = "# svelo:mcp:start";
const TOML_START_LINE: &str = "# svelo:mcp:start v1";
const TOML_END_LINE: &str = "# svelo:mcp:end";

const MAX_EXISTING_BYTES: u64 = 4 * 1024 * 1024;

const CURSOR_MDC_FRONTMATTER: &str = "\
---
description: Svelo architecture analysis and verification workflow
alwaysApply: true
---
";

/// Supported coding-agent integration targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTarget {
    Claude,
    Cursor,
    Codex,
    Generic,
}

/// MCP profile configured for the generated `svelo mcp` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMcpProfile {
    Compact,
    Full,
}

impl AgentMcpProfile {
    fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Full => "full",
        }
    }
}

/// Action taken (or planned in `--dry-run`) for one target file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Create,
    Update,
    Unchanged,
    Skip,
}

/// Options controlling `init_agent`.
#[derive(Debug, Clone)]
pub struct AgentInitOptions {
    pub target: AgentTarget,
    pub mcp_profile: AgentMcpProfile,
    pub install_hook: bool,
    pub block: bool,
    pub dry_run: bool,
    /// When `Some(home)`, configure user-level directories under `home` instead
    /// of project-local files under `root`.
    pub user_home: Option<PathBuf>,
}

/// Per-file outcome of `init_agent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInitEntry {
    pub path: String,
    pub action: FileChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Summary report returned by `init_agent`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInitReport {
    pub target: AgentTarget,
    pub mcp_profile: AgentMcpProfile,
    pub dry_run: bool,
    pub user_scope: bool,
    pub base_dir: String,
    pub entries: Vec<AgentInitEntry>,
}

enum MergeSpec {
    McpJson(AgentMcpProfile),
    Markdown {
        frontmatter: Option<&'static str>,
        block: String,
    },
    ClaudeHook(String),
    CursorHook(String),
    CodexToml(AgentMcpProfile),
}

enum MergeOutcome {
    Write(String),
    Skip(&'static str),
}

struct PlannedWrite {
    rel: &'static str,
    action: FileChangeKind,
    reason: Option<String>,
    content: Option<String>,
}

/// Plan and (unless `options.dry_run`) atomically apply agent configuration
/// files for `options.target`. Validates all paths, symlinks, JSON, TOML and
/// markers before writing any file.
pub fn init_agent(root: &Path, options: &AgentInitOptions) -> Result<AgentInitReport, SveloError> {
    let base = options.user_home.as_deref().unwrap_or(root);
    if !base.is_dir() {
        return Err(SveloError::Config(format!(
            "target base directory does not exist: {}",
            base.display()
        )));
    }
    let mut planned = Vec::new();
    for (rel, spec) in plan_target_files(options) {
        let existing = read_existing_safe(base, rel)?;
        let merged = merge_spec(existing.as_deref(), &spec, rel)?;
        planned.push(classify_write(rel, existing.as_deref(), merged));
    }
    if !options.dry_run {
        for item in &planned {
            if let Some(content) = &item.content {
                write_atomic_safe(base, item.rel, content)?;
            }
        }
    }
    let entries = planned
        .into_iter()
        .map(|p| AgentInitEntry {
            path: p.rel.to_string(),
            action: p.action,
            reason: p.reason,
        })
        .collect();
    Ok(AgentInitReport {
        target: options.target,
        mcp_profile: options.mcp_profile,
        dry_run: options.dry_run,
        user_scope: options.user_home.is_some(),
        base_dir: base.display().to_string(),
        entries,
    })
}

fn classify_write(rel: &'static str, existing: Option<&str>, merged: MergeOutcome) -> PlannedWrite {
    match merged {
        MergeOutcome::Skip(reason) => PlannedWrite {
            rel,
            action: FileChangeKind::Skip,
            reason: Some(reason.into()),
            content: None,
        },
        MergeOutcome::Write(next) if existing == Some(next.as_str()) => PlannedWrite {
            rel,
            action: FileChangeKind::Unchanged,
            reason: None,
            content: None,
        },
        MergeOutcome::Write(next) => PlannedWrite {
            rel,
            action: if existing.is_some() {
                FileChangeKind::Update
            } else {
                FileChangeKind::Create
            },
            reason: None,
            content: Some(next),
        },
    }
}

fn plan_target_files(options: &AgentInitOptions) -> Vec<(&'static str, MergeSpec)> {
    let user = options.user_home.is_some();
    let pick = |u: &'static str, p: &'static str| if user { u } else { p };
    let md = |fm: Option<&'static str>| MergeSpec::Markdown {
        frontmatter: fm,
        block: instructions_block(options.target, options.mcp_profile, options.install_hook),
    };
    let mcp = MergeSpec::McpJson(options.mcp_profile);
    match options.target {
        AgentTarget::Claude => {
            let mut out = vec![
                (pick(".claude/mcp.json", ".mcp.json"), mcp),
                (pick(".claude/CLAUDE.md", "CLAUDE.md"), md(None)),
            ];
            if options.install_hook {
                let cmd = hook_command("claude", options.block);
                out.push((".claude/settings.json", MergeSpec::ClaudeHook(cmd)));
            }
            out
        }
        AgentTarget::Cursor => {
            let mut out = vec![
                (".cursor/mcp.json", mcp),
                (".cursor/rules/svelo.mdc", md(Some(CURSOR_MDC_FRONTMATTER))),
            ];
            if options.install_hook {
                let cmd = hook_command("cursor", options.block);
                out.push((".cursor/hooks.json", MergeSpec::CursorHook(cmd)));
            }
            out
        }
        AgentTarget::Codex => vec![
            (
                ".codex/config.toml",
                MergeSpec::CodexToml(options.mcp_profile),
            ),
            (pick(".codex/AGENTS.md", "AGENTS.md"), md(None)),
        ],
        AgentTarget::Generic => vec![
            (
                pick(".config/svelo/agent-mcp.json", ".svelo/agent-mcp.json"),
                mcp,
            ),
            (pick(".config/svelo/AGENTS.md", "AGENTS.md"), md(None)),
        ],
    }
}

fn hook_command(target: &str, block: bool) -> String {
    if block {
        format!("svelo agent hook --target {target} --block")
    } else {
        format!("svelo agent hook --target {target}")
    }
}

fn instructions_block(target: AgentTarget, profile: AgentMcpProfile, install_hook: bool) -> String {
    let manual_check = matches!(target, AgentTarget::Codex | AgentTarget::Generic) || !install_hook;
    let check_line = if manual_check {
        "- After editing source files, run `svelo check --changed <FILE>` (or MCP `check` with `changed`) for fast incremental feedback, and `svelo check` / `compare` before finishing."
    } else {
        "- A post-edit Svelo hook checks modified source files incrementally (`scope: incremental_imports_only`); run full `svelo check` or MCP `compare` before finishing."
    };
    let profile_note = match profile {
        AgentMcpProfile::Compact => {
            "- Svelo MCP uses the `compact` 10-tool profile (`development_guide`, `architecture_atlas`, `preflight`, `change_context`, `inspect`, `validate_plan`, `simulate`, `check`, `compare`, `verify_brief`)."
        }
        AgentMcpProfile::Full => {
            "- Svelo MCP uses the `full` tool profile; start with `development_guide`, `change_context` or `validate_plan`."
        }
    };
    format!(
        "{MD_START_LINE}\n\
## Svelo Architecture Workflow\n\n\
- Before editing code, call MCP `change_context` on the target files or symbols to inspect callers, dependencies, layers and active rules.\n\
- Before creating new files, modules or dependencies, call MCP `validate_plan` (or `svelo validate-plan`) with planned `add_node`/`add_edge`/`cut_edge`/`move_node`/`merge` ops to check layers, cycles, dependency rules and review KPIs.\n\
- Use `architecture_atlas` and `inspect` for structural drill-down instead of broad grepping.\n\
- For cycle or layer refactorings, generate an executable brief with `simulate` (`brief: true`) and verify afterwards with `verify_brief`.\n\
{check_line}\n\
{profile_note}\n\
{MD_END_LINE}"
    )
}

fn check_path_safe(base: &Path, rel: &str) -> Result<PathBuf, SveloError> {
    let rel_path = Path::new(rel);
    if rel.is_empty()
        || rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(SveloError::Config(format!(
            "invalid relative path {rel:?}: must stay inside target root"
        )));
    }
    let parts: Vec<_> = rel_path.components().collect();
    let mut cur = base.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(SveloError::Config(format!(
                        "refusing to follow symlink at {}",
                        cur.display()
                    )));
                }
                let is_last = idx + 1 == parts.len();
                if !is_last && !meta.is_dir() {
                    return Err(SveloError::Config(format!(
                        "expected directory at {}",
                        cur.display()
                    )));
                }
                if is_last && !meta.is_file() {
                    return Err(SveloError::Config(format!(
                        "expected regular file at {}",
                        cur.display()
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(SveloError::Io(err)),
        }
    }
    Ok(cur)
}

fn read_existing_safe(base: &Path, rel: &str) -> Result<Option<String>, SveloError> {
    let path = check_path_safe(base, rel)?;
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(SveloError::Io(err)),
        Ok(meta) => {
            if meta.len() > MAX_EXISTING_BYTES {
                return Err(SveloError::Config(format!(
                    "{rel}: file exceeds 4 MiB safety limit"
                )));
            }
        }
    }
    let text = fs::read_to_string(&path)
        .map_err(|err| SveloError::Config(format!("{rel}: could not read as UTF-8 text: {err}")))?;
    Ok(Some(text))
}

fn merge_spec(
    existing: Option<&str>,
    spec: &MergeSpec,
    rel: &str,
) -> Result<MergeOutcome, SveloError> {
    match spec {
        MergeSpec::McpJson(profile) => {
            merge_mcp_json(existing, *profile, rel).map(MergeOutcome::Write)
        }
        MergeSpec::Markdown { frontmatter, block } => {
            merge_markdown(existing, *frontmatter, block, rel).map(MergeOutcome::Write)
        }
        MergeSpec::ClaudeHook(cmd) => {
            merge_claude_hook_json(existing, cmd, rel).map(MergeOutcome::Write)
        }
        MergeSpec::CursorHook(cmd) => {
            merge_cursor_hook_json(existing, cmd, rel).map(MergeOutcome::Write)
        }
        MergeSpec::CodexToml(profile) => merge_codex_toml(existing, *profile, rel),
    }
}

fn parse_json_object(existing: Option<&str>, rel: &str) -> Result<Map<String, Value>, SveloError> {
    let Some(raw) = existing else {
        return Ok(Map::new());
    };
    let val: Value = serde_json::from_str(raw)
        .map_err(|err| SveloError::Config(format!("{rel}: invalid JSON: {err}")))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(SveloError::Config(format!(
            "{rel}: expected a top-level JSON object"
        ))),
    }
}

fn ensure_json_object<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
    rel: &str,
) -> Result<&'a mut Map<String, Value>, SveloError> {
    let entry = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    entry
        .as_object_mut()
        .ok_or_else(|| SveloError::Config(format!("{rel}: expected JSON object for `{key}`")))
}

fn ensure_json_array<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
    rel: &str,
) -> Result<&'a mut Vec<Value>, SveloError> {
    let entry = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    entry
        .as_array_mut()
        .ok_or_else(|| SveloError::Config(format!("{rel}: expected JSON array for `{key}`")))
}

fn merge_mcp_json(
    existing: Option<&str>,
    profile: AgentMcpProfile,
    rel: &str,
) -> Result<String, SveloError> {
    let mut root = parse_json_object(existing, rel)?;
    let servers = ensure_json_object(&mut root, "mcpServers", rel)?;
    servers.insert(
        "svelo".into(),
        json!({
            "command": "svelo",
            "args": ["mcp", "--root", ".", "--profile", profile.as_str()],
        }),
    );
    let rendered = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| SveloError::Analysis(e.to_string()))?;
    Ok(format!("{rendered}\n"))
}

fn merge_claude_hook_json(
    existing: Option<&str>,
    command: &str,
    rel: &str,
) -> Result<String, SveloError> {
    let mut root = parse_json_object(existing, rel)?;
    let hooks = ensure_json_object(&mut root, "hooks", rel)?;
    let post = ensure_json_array(hooks, "PostToolUse", rel)?;
    let entry = json!({
        "matcher": "Edit|MultiEdit|Write",
        "hooks": [
            {
                "type": "command",
                "command": command,
            }
        ]
    });
    if let Some(slot) = post.iter_mut().find(|item| is_claude_svelo_hook(item)) {
        *slot = entry;
    } else {
        post.push(entry);
    }
    let rendered = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| SveloError::Analysis(e.to_string()))?;
    Ok(format!("{rendered}\n"))
}

fn is_claude_svelo_hook(item: &Value) -> bool {
    item.get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|h| {
                h.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.starts_with("svelo agent hook "))
            })
        })
}

fn merge_cursor_hook_json(
    existing: Option<&str>,
    command: &str,
    rel: &str,
) -> Result<String, SveloError> {
    let mut root = parse_json_object(existing, rel)?;
    root.entry("version".to_string())
        .or_insert_with(|| json!(1));
    let hooks = ensure_json_object(&mut root, "hooks", rel)?;
    let after = ensure_json_array(hooks, "afterFileEdit", rel)?;
    let entry = json!({ "command": command });
    let existing_slot = after.iter_mut().find(|item| {
        item.get("command")
            .and_then(Value::as_str)
            .is_some_and(|c| c.starts_with("svelo agent hook "))
    });
    if let Some(slot) = existing_slot {
        *slot = entry;
    } else {
        after.push(entry);
    }
    let rendered = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| SveloError::Analysis(e.to_string()))?;
    Ok(format!("{rendered}\n"))
}

fn merge_markdown(
    existing: Option<&str>,
    frontmatter: Option<&str>,
    block: &str,
    rel: &str,
) -> Result<String, SveloError> {
    let Some(text) = existing else {
        return Ok(match frontmatter {
            Some(fm) => format!("{fm}\n{block}\n"),
            None => format!("{block}\n"),
        });
    };
    merge_marked_block(text, MD_START_PREFIX, MD_END_LINE, block, rel)
}

fn merge_codex_toml(
    existing: Option<&str>,
    profile: AgentMcpProfile,
    rel: &str,
) -> Result<MergeOutcome, SveloError> {
    let block = format!(
        "{TOML_START_LINE}\n\
[mcp_servers.svelo]\n\
command = \"svelo\"\n\
args = [\"mcp\", \"--root\", \".\", \"--profile\", \"{}\"]\n\
{TOML_END_LINE}",
        profile.as_str()
    );
    let Some(text) = existing else {
        return Ok(MergeOutcome::Write(format!("{block}\n")));
    };
    let table: toml::Table = text
        .parse()
        .map_err(|err| SveloError::Config(format!("{rel}: invalid TOML: {err}")))?;
    let has_markers = text.lines().any(|l| {
        let t = l.trim();
        t.starts_with(TOML_START_PREFIX) || t == TOML_END_LINE
    });
    let has_manual = !has_markers
        && table
            .get("mcp_servers")
            .and_then(toml::Value::as_table)
            .is_some_and(|m| m.contains_key("svelo"));
    if has_manual {
        return Ok(MergeOutcome::Skip("skipped_manual_entry"));
    }
    merge_marked_block(text, TOML_START_PREFIX, TOML_END_LINE, &block, rel).map(MergeOutcome::Write)
}

fn merge_marked_block(
    text: &str,
    start_prefix: &str,
    end_marker: &str,
    block: &str,
    rel: &str,
) -> Result<String, SveloError> {
    let lines: Vec<&str> = text.lines().collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim().starts_with(start_prefix))
        .map(|(i, _)| i)
        .collect();
    let ends: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim() == end_marker)
        .map(|(i, _)| i)
        .collect();
    if starts.is_empty() && ends.is_empty() {
        let trimmed = text.trim_end_matches('\n');
        return Ok(if trimmed.is_empty() {
            format!("{block}\n")
        } else {
            format!("{trimmed}\n\n{block}\n")
        });
    }
    let valid_html = !start_prefix.starts_with("<!--")
        || starts
            .first()
            .is_some_and(|&i| lines[i].trim().ends_with("-->"));
    if starts.len() != 1 || ends.len() != 1 || starts[0] >= ends[0] || !valid_html {
        return Err(SveloError::Config(format!(
            "{rel}: malformed svelo marker block (refusing to overwrite)"
        )));
    }
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    out.extend_from_slice(&lines[..starts[0]]);
    out.push(block);
    out.extend_from_slice(&lines[ends[0] + 1..]);
    Ok(format!("{}\n", out.join("\n")))
}

fn ensure_safe_parents(base: &Path, rel: &str) -> Result<(), SveloError> {
    let Some(parent_rel) = Path::new(rel).parent() else {
        return Ok(());
    };
    let mut cur = base.to_path_buf();
    for comp in parent_rel.components() {
        cur.push(comp);
        if let Err(err) = fs::create_dir(&cur)
            && err.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(SveloError::Io(err));
        }
        let meta = fs::symlink_metadata(&cur)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(SveloError::Config(format!(
                "refusing non-directory or symlink parent {}",
                cur.display()
            )));
        }
    }
    Ok(())
}

fn write_atomic_safe(base: &Path, rel: &str, content: &str) -> Result<(), SveloError> {
    let target = check_path_safe(base, rel)?;
    ensure_safe_parents(base, rel)?;
    let parent = target
        .parent()
        .ok_or_else(|| SveloError::Config(format!("{rel}: missing parent directory")))?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(content.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(&target).map_err(|e| SveloError::Io(e.error))?;
    Ok(())
}
