//! `svelo agent` subcommands: idempotent agent setup (`init`) and
//! fast native post-edit hook runner (`hook`) (ADR 0031 T07–T08).

use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use svelo_engine::core::{CanonicalPath, Excludes, Finding, Severity};
use svelo_engine::{
    AgentInitOptions, AgentInitReport, FileChangeKind, IncrementalCheckOptions, IncrementalStatus,
    check_changed_files, init_agent, load_config,
};

use crate::args::{AgentAction, AgentHookTargetArg, Cli, Format};
use crate::output::{EXIT_FOUND, EXIT_OK, EXIT_USAGE, analysis_error, emit, usage};

/// Hard upper bound for stdin hook payloads (1 MiB) to prevent OOM/DoS.
const MAX_HOOK_STDIN_BYTES: u64 = 1024 * 1024;

/// Built-in repository metadata and dependency directories skipped immediately.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".svelo",
    ".archguard",
    "node_modules",
    "target",
    "vendor",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
    ".claude",
    ".cursor",
    ".codex",
];

enum InputErr {
    Usage(String),
    Io(String),
}

enum HookOutcome<'a> {
    SkipHint {
        status: &'a str,
        message: &'a str,
    },
    Violation {
        message: &'a str,
        findings: &'a [&'a Finding],
    },
}

pub(crate) fn run(cli: &Cli, root: &Path, action: &AgentAction) -> i32 {
    match action {
        AgentAction::Init { .. } => run_init(cli, root, action),
        AgentAction::Hook {
            paths,
            target,
            block,
            budget_ms,
            files,
        } => run_hook(cli, root, *target, *block, *budget_ms, (paths, files)),
    }
}

fn run_init(cli: &Cli, root: &Path, action: &AgentAction) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': agent init supports text and json",
            cli.format_name()
        ));
    }
    let AgentAction::Init {
        target,
        mcp_profile,
        no_hook,
        block,
        dry_run,
        user,
        ..
    } = action
    else {
        unreachable!("run_init only handles AgentAction::Init");
    };
    let user_home = if *user {
        match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            Some(home) if !home.is_empty() => Some(PathBuf::from(home)),
            _ => return analysis_error("cannot determine home directory for --user"),
        }
    } else {
        None
    };
    let opts = AgentInitOptions {
        target: target.to_engine(),
        mcp_profile: mcp_profile.to_agent_profile(),
        install_hook: !*no_hook,
        block: *block,
        dry_run: *dry_run,
        user_home,
    };
    let report = match init_agent(root, &opts) {
        Ok(r) => r,
        Err(err) => return analysis_error(err),
    };
    if !cli.quiet {
        let out = match cli.format {
            Format::Json => format!(
                "{}\n",
                serde_json::to_string_pretty(&report).expect("agent init report serializes")
            ),
            _ => format_init_text(&report),
        };
        emit(&out);
    }
    EXIT_OK
}

fn format_init_text(report: &AgentInitReport) -> String {
    let mode = if report.dry_run { " (dry-run)" } else { "" };
    let scope = if report.user_scope { "user" } else { "project" };
    let mut out = format!(
        "svelo agent init [{:?}, {scope} scope]{mode}:\n",
        report.target
    );
    for entry in &report.entries {
        let label = match entry.action {
            FileChangeKind::Create => "create",
            FileChangeKind::Update => "update",
            FileChangeKind::Unchanged => "unchanged",
            FileChangeKind::Skip => "skip",
        };
        let reason = entry
            .reason
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        out.push_str(&format!("  {label:9} {}{reason}\n", entry.path));
    }
    out
}

fn run_hook(
    cli: &Cli,
    root: &Path,
    target: AgentHookTargetArg,
    block: bool,
    budget_ms: u64,
    inputs: (&[PathBuf], &[PathBuf]),
) -> i32 {
    let raw_paths = match collect_hook_paths(target, inputs.0, inputs.1) {
        Ok(paths) => paths,
        Err(InputErr::Usage(msg)) => return usage(msg),
        Err(InputErr::Io(msg)) => return analysis_error(msg),
    };
    let inside: Vec<String> = raw_paths
        .iter()
        .filter_map(|p| resolve_inside_root(root, p))
        .collect();
    if inside.is_empty() {
        return EXIT_OK;
    }
    if let Some(code) = check_config_edits(cli, root, &inside, target, block) {
        return code;
    }
    let candidates: Vec<String> = inside
        .into_iter()
        .filter(|p| {
            p != "svelo.toml"
                && p != ".svelo/svelo.toml"
                && is_source_extension(p)
                && !p.split('/').any(|seg| IGNORED_DIRS.contains(&seg))
        })
        .collect();
    if candidates.is_empty() {
        return EXIT_OK;
    }
    run_incremental_hook(cli, root, target, block, budget_ms, candidates)
}

fn run_incremental_hook(
    cli: &Cli,
    root: &Path,
    target: AgentHookTargetArg,
    block: bool,
    budget_ms: u64,
    candidates: Vec<String>,
) -> i32 {
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let excludes = match Excludes::new(&loaded.config.project.exclude) {
        Ok(ex) => ex,
        Err(err) => return analysis_error(err),
    };
    let checked: Vec<PathBuf> = candidates
        .into_iter()
        .filter(|rel| !is_excluded_path(rel, &excludes))
        .map(PathBuf::from)
        .collect();
    if checked.is_empty() {
        return EXIT_OK;
    }
    let opts = IncrementalCheckOptions {
        budget_ms: Some(budget_ms),
        allow_full_fallback: false,
    };
    let result = match check_changed_files(root, &loaded, &checked, &opts) {
        Ok(r) => r,
        Err(err) => return analysis_error(err),
    };
    handle_hook_result(cli, target, block, &result)
}

fn handle_hook_result(
    cli: &Cli,
    target: AgentHookTargetArg,
    block: bool,
    result: &svelo_engine::IncrementalCheckResult,
) -> i32 {
    match result.status {
        IncrementalStatus::ColdCacheSkipped | IncrementalStatus::BudgetExceeded => {
            let status = if result.status == IncrementalStatus::ColdCacheSkipped {
                "cold_cache_skipped"
            } else {
                "budget_exceeded"
            };
            let hint = result
                .hint
                .as_deref()
                .unwrap_or("Run `svelo scan` to warm the Svelo graph cache.");
            emit_hook_outcome(
                cli,
                target,
                false,
                HookOutcome::SkipHint {
                    status,
                    message: hint,
                },
            )
        }
        _ => {
            let new_errors: Vec<&Finding> = result
                .new_findings
                .iter()
                .filter(|f| f.severity == Severity::Error)
                .collect();
            if new_errors.is_empty() {
                return EXIT_OK;
            }
            let summary = format_findings_summary(&result.changed_files, &new_errors);
            emit_hook_outcome(
                cli,
                target,
                block,
                HookOutcome::Violation {
                    message: &summary,
                    findings: &new_errors,
                },
            )
        }
    }
}

fn collect_hook_paths(
    target: AgentHookTargetArg,
    paths: &[PathBuf],
    files: &[PathBuf],
) -> Result<Vec<PathBuf>, InputErr> {
    match target {
        AgentHookTargetArg::Claude | AgentHookTargetArg::Cursor => {
            if paths.len() > 1 || !files.is_empty() {
                return Err(InputErr::Usage(
                    "claude and cursor targets read file paths from stdin JSON (at most one project PFAD argument)".into(),
                ));
            }
            let payload = read_stdin_json().map_err(InputErr::Io)?;
            Ok(extract_json_paths(&payload, target))
        }
        AgentHookTargetArg::Generic => {
            let mut out = files.to_vec();
            let rest = match paths.first() {
                Some(first) if first.is_dir() => &paths[1..],
                _ => paths,
            };
            out.extend_from_slice(rest);
            if out.is_empty() {
                let payload = read_stdin_json().map_err(InputErr::Io)?;
                out = extract_json_paths(&payload, target);
            }
            Ok(out)
        }
    }
}

fn read_stdin_json() -> Result<Value, String> {
    let mut buf = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_HOOK_STDIN_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|err| format!("reading hook stdin: {err}"))?;
    if buf.len() as u64 > MAX_HOOK_STDIN_BYTES {
        return Err("hook stdin payload exceeds 1 MiB limit".into());
    }
    let val: Value =
        serde_json::from_slice(&buf).map_err(|err| format!("invalid hook JSON on stdin: {err}"))?;
    if !val.is_object() {
        return Err("hook stdin JSON must be an object".into());
    }
    Ok(val)
}

fn extract_json_paths(payload: &Value, target: AgentHookTargetArg) -> Vec<PathBuf> {
    let mut out = Vec::new();
    match target {
        AgentHookTargetArg::Claude => {
            if let Some(p) = payload
                .get("tool_input")
                .and_then(|v| v.get("file_path"))
                .and_then(Value::as_str)
            {
                out.push(PathBuf::from(p));
            }
        }
        AgentHookTargetArg::Cursor => {
            if let Some(p) = payload.get("file_path").and_then(Value::as_str) {
                out.push(PathBuf::from(p));
            }
        }
        AgentHookTargetArg::Generic => {
            if let Some(p) = payload
                .get("file_path")
                .and_then(Value::as_str)
                .or_else(|| {
                    payload
                        .get("tool_input")
                        .and_then(|v| v.get("file_path"))
                        .and_then(Value::as_str)
                })
            {
                out.push(PathBuf::from(p));
            }
            if let Some(arr) = payload.get("files").and_then(Value::as_array) {
                for item in arr.iter().filter_map(Value::as_str) {
                    out.push(PathBuf::from(item));
                }
            }
        }
    }
    out
}

/// Resolve `raw` strictly inside canonical `root`. Rejects `..` escapes and
/// symlinks pointing outside `root`, while still accepting deleted files whose
/// nearest existing ancestor lies inside `root`.
fn resolve_inside_root(root: &Path, raw: &Path) -> Option<String> {
    let s = raw.to_str()?;
    if s.trim().is_empty() || s.contains('\0') {
        return None;
    }
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    let resolved = if let Ok(canon) = candidate.canonical() {
        canon
    } else {
        if fs::symlink_metadata(&candidate).is_ok() {
            return None;
        }
        resolve_deleted_inside(&candidate)?
    };
    let rel = resolved.strip_prefix(root).ok()?;
    let norm = rel.to_string_lossy().replace('\\', "/");
    (!norm.is_empty()).then_some(norm)
}

fn resolve_deleted_inside(candidate: &Path) -> Option<PathBuf> {
    let mut tail = Vec::new();
    let mut cur = candidate;
    loop {
        let name = cur.file_name()?;
        tail.push(name.to_os_string());
        cur = cur.parent()?;
        if cur.exists() {
            if tail.iter().any(|c| {
                Path::new(c)
                    .components()
                    .any(|p| !matches!(p, Component::Normal(_)))
            }) {
                return None;
            }
            let mut base = cur.canonical().ok()?;
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return Some(base);
        }
    }
}

fn check_config_edits(
    cli: &Cli,
    root: &Path,
    inside: &[String],
    target: AgentHookTargetArg,
    block: bool,
) -> Option<i32> {
    let configs: Vec<&String> = inside
        .iter()
        .filter(|p| *p == "svelo.toml" || *p == ".svelo/svelo.toml")
        .collect();
    if configs.is_empty() {
        return None;
    }
    for rel in &configs {
        let abs = root.join(rel.as_str());
        if abs.exists()
            && let Err(err) = load_config(Some(&abs), root)
        {
            let msg = format!("Svelo config error in {rel}: {err}");
            return Some(emit_hook_outcome(
                cli,
                target,
                block,
                HookOutcome::Violation {
                    message: &msg,
                    findings: &[],
                },
            ));
        }
    }
    (configs.len() == inside.len()).then_some(EXIT_OK)
}

fn is_excluded_path(rel: &str, excludes: &Excludes) -> bool {
    if excludes.is_match(rel, false) {
        return true;
    }
    let mut prefix = String::new();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        if excludes.is_match(&prefix, true) {
            return true;
        }
    }
    false
}

fn is_source_extension(rel: &str) -> bool {
    let Some(ext) = Path::new(rel).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext,
        "rs" | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "java"
            | "cs"
            | "php"
            | "go"
            | "kt"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hh"
            | "hxx"
            | "swift"
            | "rb"
            | "scala"
    )
}

fn format_findings_summary(changed: &[String], findings: &[&Finding]) -> String {
    let mut lines = vec![format!(
        "Svelo detected {} new architecture violation(s) after editing {} (scope: incremental_imports_only):",
        findings.len(),
        changed.join(", ")
    )];
    for f in findings.iter().take(5) {
        let detail = f
            .message
            .as_deref()
            .map(|m| format!(" — {m}"))
            .unwrap_or_default();
        lines.push(format!(
            "- [{}] {:?}: {}{detail}",
            f.id,
            f.kind,
            f.nodes.join(" -> ")
        ));
    }
    if findings.len() > 5 {
        lines.push(format!("- …and {} more finding(s)", findings.len() - 5));
    }
    lines.join("\n")
}

fn compact_findings(findings: &[&Finding]) -> Vec<Value> {
    findings
        .iter()
        .map(|f| json!({"id": f.id, "kind": f.kind, "nodes": f.nodes}))
        .collect()
}

fn emit_hook_outcome(
    cli: &Cli,
    target: AgentHookTargetArg,
    block: bool,
    outcome: HookOutcome<'_>,
) -> i32 {
    let is_violation = matches!(outcome, HookOutcome::Violation { .. });
    let should_block = is_violation && block;
    let out = match target {
        AgentHookTargetArg::Claude => format_claude_payload(&outcome, should_block),
        AgentHookTargetArg::Cursor => format_cursor_payload(&outcome, should_block),
        AgentHookTargetArg::Generic => format_generic_output(cli.format, &outcome, should_block),
    };
    emit(&out);
    if !should_block {
        EXIT_OK
    } else if target == AgentHookTargetArg::Generic {
        EXIT_FOUND
    } else {
        EXIT_USAGE
    }
}

fn format_claude_payload(outcome: &HookOutcome<'_>, should_block: bool) -> String {
    let msg = match outcome {
        HookOutcome::SkipHint { message, .. } | HookOutcome::Violation { message, .. } => *message,
    };
    let payload = if should_block {
        json!({
            "decision": "block",
            "reason": msg,
            "hookSpecificOutput": {
                "hookEventName": "PostToolUse",
                "additionalContext": msg,
            }
        })
    } else {
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PostToolUse",
                "additionalContext": msg,
            }
        })
    };
    serde_json::to_string(&payload).expect("hook JSON serializes")
}

fn format_cursor_payload(outcome: &HookOutcome<'_>, should_block: bool) -> String {
    let payload = match outcome {
        HookOutcome::SkipHint { status, message } => json!({"status": status, "hint": message}),
        HookOutcome::Violation { message, findings } => {
            let compact = compact_findings(findings);
            if should_block {
                json!({"decision": "block", "reason": message, "new_findings": compact})
            } else {
                json!({"status": "advisory", "message": message, "new_findings": compact})
            }
        }
    };
    serde_json::to_string(&payload).expect("hook JSON serializes")
}

fn format_generic_output(format: Format, outcome: &HookOutcome<'_>, should_block: bool) -> String {
    match (format, outcome) {
        (Format::Json, HookOutcome::SkipHint { status, message }) => {
            serde_json::to_string(&json!({"status": status, "hint": message}))
                .expect("hook JSON serializes")
        }
        (Format::Json, HookOutcome::Violation { message, findings }) => {
            serde_json::to_string(&json!({
                "status": if should_block { "block" } else { "advisory" },
                "message": message,
                "new_findings": compact_findings(findings),
            }))
            .expect("hook JSON serializes")
        }
        (_, HookOutcome::SkipHint { status, message }) => {
            format!("svelo ({status}): {message}")
        }
        (_, HookOutcome::Violation { message, .. }) => (*message).to_string(),
    }
}
