//! Backward-compatible history snapshot cache and compact replay frames (ADR 0029).
//!
//! Retroactive history snapshots live alongside manual `svelo snapshot` files
//! under `.svelo/history/hist-<commit_ts>-<short_sha>-<cfg8>.json`, while
//! visual replay frames live in `.svelo/history/frames/<sha16>-<cfg8>.json`
//! so [`crate::snapshot::read_snapshots`] ignores frames automatically.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use svelo_core::{Config, SveloError};
use svelo_flow_common::project_files::{read_repo_file, write_project_file};

use crate::cache::CACHE_DIR;
use crate::snapshot::{HISTORY_DIR, SNAPSHOT_SCHEMA_VERSION, Snapshot, read_snapshots};

/// Origin tag for manually written snapshots (`svelo snapshot`).
pub const HISTORY_ORIGIN_MANUAL: &str = "manual";
/// Origin tag for retroactive Git history snapshots (`svelo history`).
pub const HISTORY_ORIGIN_GIT: &str = "git_history";
/// Semantic coverage marker for static-only retroactive history points.
pub const SEMANTIC_STATUS_UNMEASURED: &str = "unmeasured";
/// Subdirectory inside `.svelo/history/` holding visual replay frames.
pub const FRAMES_DIR: &str = "frames";
/// Hard serialized byte ceiling per replay frame (4 MiB).
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// Format marker of [`HistoryFrame`] documents.
pub const HISTORY_FRAME_SCHEMA_VERSION: u32 = 1;

const HISTORY_EXTRACTOR_SCHEMA: u32 = 1;

/// One module node inside a compact historical replay frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryFrameNode {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

/// One aggregated module edge inside a compact historical replay frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryFrameEdge {
    pub from: String,
    pub to: String,
    pub weight: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cyclic: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub layer_violation: bool,
}

/// Compact per-commit graph snapshot for Desktop time-lapse playback (≤ 4 MiB).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryFrame {
    pub schema_version: u32,
    pub commit_sha: String,
    pub short_sha: String,
    pub timestamp: u64,
    pub date: String,
    pub config_hash: String,
    pub semantic_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_score: Option<f64>,
    pub sccs: u32,
    pub layer_violations: u32,
    pub nodes: Vec<HistoryFrameNode>,
    pub edges: Vec<HistoryFrameEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cycle_hashes: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// Stable SHA-256 hex digest binding effective policy, extractor schema, and `include_services`.
pub fn history_config_hash(config: &Config, include_services: bool) -> String {
    let payload = serde_json::json!({
        "history_schema": HISTORY_EXTRACTOR_SCHEMA,
        "snapshot_schema": SNAPSHOT_SCHEMA_VERSION,
        "project": &config.project,
        "modules": &config.modules,
        "derive_layers": config.derive_layers,
        "layers": &config.layers,
        "rules": &config.rules,
        "dependency_rules": &config.dependency_rules,
        "health_weights": &config.review.health_weights,
        "include_services": include_services,
    });
    let bytes = serde_json::to_vec(&payload).expect("history config hash payload serializes");
    format!("{:x}", Sha256::digest(&bytes))
}

/// Deterministic filename for one retroactive history snapshot inside `.svelo/history/`.
pub fn history_snapshot_filename(commit_ts: u64, short_sha: &str, config_hash: &str) -> String {
    let sha = sanitize_token(short_sha, 12, "unknown");
    let cfg = sanitize_token(config_hash, 8, "00000000");
    format!("hist-{commit_ts}-{sha}-{cfg}.json")
}

/// Deterministic filename for one replay frame inside `.svelo/history/frames/`.
pub fn history_frame_filename(commit_sha: &str, config_hash: &str) -> String {
    let sha = sanitize_token(commit_sha, 16, "unknown");
    let cfg = sanitize_token(config_hash, 8, "00000000");
    format!("{sha}-{cfg}.json")
}

/// Atomically persist one retroactive [`Snapshot`] under `.svelo/history/`
/// without following symlinks and without creating duplicates on re-runs.
pub fn write_history_snapshot(root: &Path, snapshot: &Snapshot) -> Result<PathBuf, SveloError> {
    let cfg = snapshot.config_hash.as_deref().ok_or_else(|| {
        SveloError::Config("retroactive history snapshot requires config_hash".into())
    })?;
    let short = snapshot
        .commit_sha
        .as_deref()
        .map(|s| &s[..s.len().min(7)])
        .unwrap_or(&snapshot.git_sha);
    let filename = history_snapshot_filename(snapshot.timestamp, short, cfg);
    let json = serde_json::to_string_pretty(snapshot)
        .map_err(|err| SveloError::Analysis(format!("history snapshot serialize: {err}")))?;
    let relative = Path::new(HISTORY_DIR).join(&filename);
    write_project_file(root, &relative, format!("{json}\n").as_bytes(), true)?;
    Ok(root.join(CACHE_DIR).join(relative))
}

/// Read manual snapshots plus `git_history` snapshots matching `config_hash`,
/// deduplicating `git_history` entries by `commit_sha` in ascending timestamp order.
pub fn read_snapshots_for_config(root: &Path, config_hash: &str) -> Vec<Snapshot> {
    let all = read_snapshots(root);
    let mut kept = Vec::with_capacity(all.len());
    let mut seen_commits = BTreeSet::new();
    for snapshot in all {
        if snapshot.origin.as_deref() == Some(HISTORY_ORIGIN_GIT) {
            if snapshot.config_hash.as_deref() != Some(config_hash) {
                continue;
            }
            if let Some(sha) = snapshot.commit_sha.as_deref()
                && !seen_commits.insert(sha.to_string())
            {
                continue;
            }
        }
        kept.push(snapshot);
    }
    kept
}

/// Index cached retroactive snapshots by full `commit_sha` for O(1) cache hits.
pub fn load_history_snapshot_index(root: &Path, config_hash: &str) -> BTreeMap<String, Snapshot> {
    let mut index = BTreeMap::new();
    for snapshot in read_snapshots_for_config(root, config_hash) {
        if snapshot.origin.as_deref() == Some(HISTORY_ORIGIN_GIT)
            && let Some(sha) = snapshot.commit_sha.clone()
        {
            index.insert(sha, snapshot);
        }
    }
    index
}

/// Atomically persist one compact [`HistoryFrame`] (≤ 4 MiB) under `.svelo/history/frames/`.
pub fn write_history_frame(root: &Path, frame: &HistoryFrame) -> Result<PathBuf, SveloError> {
    let bytes = serde_json::to_vec(frame)
        .map_err(|err| SveloError::Analysis(format!("history frame serialize: {err}")))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(SveloError::Analysis(format!(
            "history frame for {} exceeds {MAX_FRAME_BYTES} byte limit ({} bytes)",
            frame.short_sha,
            bytes.len()
        )));
    }
    let filename = history_frame_filename(&frame.commit_sha, &frame.config_hash);
    let relative = Path::new(HISTORY_DIR).join(FRAMES_DIR).join(&filename);
    write_project_file(root, &relative, &bytes, true)?;
    Ok(root.join(CACHE_DIR).join(relative))
}

/// Read one cached [`HistoryFrame`] for `(commit_sha, config_hash)`, skipping symlinks/corrupt files.
pub fn read_history_frame(
    root: &Path,
    commit_sha: &str,
    config_hash: &str,
) -> Option<HistoryFrame> {
    let filename = history_frame_filename(commit_sha, config_hash);
    let relative = Path::new(CACHE_DIR)
        .join(HISTORY_DIR)
        .join(FRAMES_DIR)
        .join(&filename);
    let bytes = read_repo_file(root, &relative, MAX_FRAME_BYTES as u64).ok()?;
    let frame: HistoryFrame = serde_json::from_slice(&bytes).ok()?;
    (frame.schema_version == HISTORY_FRAME_SCHEMA_VERSION
        && frame.commit_sha == commit_sha
        && frame.config_hash == config_hash)
        .then_some(frame)
}

/// Read all valid cached [`HistoryFrame`] documents for `config_hash`, oldest first.
pub fn read_history_frames(root: &Path, config_hash: &str) -> Vec<HistoryFrame> {
    let dir = root.join(CACHE_DIR).join(HISTORY_DIR).join(FRAMES_DIR);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut frames: Vec<HistoryFrame> = entries
        .flatten()
        .filter_map(|entry| parse_frame_entry(root, &entry.path(), config_hash))
        .collect();
    frames.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| a.commit_sha.cmp(&b.commit_sha))
    });
    frames
}

fn parse_frame_entry(root: &Path, path: &Path, config_hash: &str) -> Option<HistoryFrame> {
    if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    let relative = Path::new(CACHE_DIR)
        .join(HISTORY_DIR)
        .join(FRAMES_DIR)
        .join(name);
    let bytes = read_repo_file(root, &relative, MAX_FRAME_BYTES as u64).ok()?;
    let frame: HistoryFrame = serde_json::from_slice(&bytes).ok()?;
    (frame.schema_version == HISTORY_FRAME_SCHEMA_VERSION && frame.config_hash == config_hash)
        .then_some(frame)
}

fn sanitize_token(value: &str, max_len: usize, fallback: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(max_len)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned.to_ascii_lowercase()
    }
}
