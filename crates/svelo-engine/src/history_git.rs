//! Read-only Git history sampling and incremental tree materialization (ADR 0029).
//!
//! Every Git invocation runs through [`crate::git_cmd::git`] with explicit
//! option terminators (`--end-of-options` / `--`) and never mutates the
//! repository working tree, index, or `.git/worktrees/`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use svelo_core::{CanonicalPath, SveloError};

use crate::comparison::{
    MAX_TREE_BYTES, bounded_git, context_paths, git, is_dot_git, is_dot_svelo,
};
use crate::config::{DEFAULT_CONFIG_PATH, validate_review_since};

/// Maximum number of commits scanned in one history sampling pass.
pub const MAX_HISTORY_SCAN_COMMITS: usize = 20_000;
/// Default point budget for CLI/Desktop retroactive history sampling.
pub const DEFAULT_HISTORY_MAX_POINTS: usize = 24;
/// Hard point ceiling for CLI/Desktop retroactive history sampling.
pub const HARD_HISTORY_MAX_POINTS: usize = 200;
/// Maximum subject length kept in history snapshots and blame reports.
pub const MAX_SUBJECT_CHARS: usize = 200;

const FIELD_SEP: char = '\x1f';
const RECORD_SEP: char = '\x1e';

/// Sampling granularity for retroactive architecture history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryStep {
    #[default]
    Month,
    Week,
    Tag,
    Commit,
}

impl HistoryStep {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Month => "month",
            Self::Week => "week",
            Self::Tag => "tag",
            Self::Commit => "commit",
        }
    }
}

impl fmt::Display for HistoryStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HistoryStep {
    type Err = SveloError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "month" => Ok(Self::Month),
            "week" => Ok(Self::Week),
            "tag" => Ok(Self::Tag),
            "commit" => Ok(Self::Commit),
            other => Err(SveloError::Config(format!(
                "invalid history step {other:?}; expected month, week, tag, or commit"
            ))),
        }
    }
}

/// Evidence and boundaries recorded while reading Git history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHistoryEvidence {
    pub shallow: bool,
    pub scanned_commits: usize,
    pub scan_cap_hit: bool,
    pub downsampled: bool,
    pub diagnostics: Vec<String>,
}

/// Metadata of one historical commit selected for sampling or bisect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampledCommit {
    pub sha: String,
    pub short_sha: String,
    pub timestamp: u64,
    pub date: String,
    pub subject: String,
    pub author: String,
    pub email: String,
    pub parents: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

/// Result of sampling commit points along a repository history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSamplingResult {
    pub tip_commit: String,
    pub commits: Vec<SampledCommit>,
    pub evidence: GitHistoryEvidence,
}

/// Counts recorded when materializing one historical tree incrementally.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaterializeStats {
    pub blobs_written: usize,
    pub files_removed: usize,
    pub total_files: usize,
    pub total_bytes: usize,
}

/// Sample historical commits from the Git repository containing `root`.
pub fn sample_git_commits(
    root: &Path,
    tip_ref: &str,
    since: &str,
    step: HistoryStep,
    max_points: usize,
) -> Result<CommitSamplingResult, SveloError> {
    RepoContext::open(root)?.sample_commits(tip_ref, since, step, max_points)
}

/// Resolved repository paths and shallow status for read-only Git queries.
#[derive(Debug, Clone)]
pub(crate) struct RepoContext {
    pub root: PathBuf,
    pub repo: PathBuf,
    pub relative: PathBuf,
    pub shallow: bool,
}

impl RepoContext {
    pub(crate) fn open(root: &Path) -> Result<Self, SveloError> {
        let root = root.canonical()?;
        let top =
            String::from_utf8(git(&root, &["rev-parse", "--show-toplevel"])?).map_err(invalid)?;
        let repo = Path::new(top.trim_end_matches(['\n', '\r'])).canonical()?;
        let relative = root.strip_prefix(&repo).map_err(invalid)?.to_path_buf();
        let shallow = git(&repo, &["rev-parse", "--is-shallow-repository"])
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .is_some_and(|text| text.trim() == "true");
        Ok(Self {
            root,
            repo,
            relative,
            shallow,
        })
    }

    pub(crate) fn resolve_commit(&self, reference: &str) -> Result<String, SveloError> {
        validate_git_ref(reference)?;
        let spec = format!("{reference}^{{commit}}");
        let output = git(
            &self.repo,
            &["rev-parse", "--verify", "--end-of-options", &spec],
        )?;
        let sha = String::from_utf8(output)
            .map_err(invalid)?
            .trim()
            .to_string();
        if !is_valid_oid(&sha) {
            return Err(invalid("Git returned an invalid commit id"));
        }
        Ok(sha)
    }

    pub(crate) fn sample_commits(
        &self,
        tip_ref: &str,
        since: &str,
        step: HistoryStep,
        max_points: usize,
    ) -> Result<CommitSamplingResult, SveloError> {
        validate_review_since(since)?;
        if max_points == 0 {
            return Err(SveloError::Config("max_points must be at least 1".into()));
        }
        let tip_commit = self.resolve_commit(tip_ref)?;
        let mut evidence = self.base_evidence();
        let selected = match step {
            HistoryStep::Tag => self.sample_tags(&tip_commit, since, &mut evidence)?,
            HistoryStep::Month | HistoryStep::Week | HistoryStep::Commit => {
                let commits = self.scan_first_parent_since(&tip_commit, since, &mut evidence)?;
                bucket_commits(commits, step)
            }
        };
        let commits = downsample_commits(selected, max_points, &mut evidence);
        Ok(CommitSamplingResult {
            tip_commit,
            commits,
            evidence,
        })
    }

    pub(crate) fn list_first_parent(
        &self,
        from_ref: Option<&str>,
        since: Option<&str>,
        to_ref: &str,
        max_commits: usize,
    ) -> Result<(Vec<SampledCommit>, GitHistoryEvidence), SveloError> {
        let to_sha = self.resolve_commit(to_ref)?;
        let mut evidence = self.base_evidence();
        let limit = max_commits.saturating_add(1);
        let mut args = log_base_args(true, limit);
        if let Some(from) = from_ref {
            let from_sha = self.resolve_commit(from)?;
            if git(
                &self.repo,
                &[
                    "merge-base",
                    "--is-ancestor",
                    "--end-of-options",
                    &from_sha,
                    &to_sha,
                ],
            )
            .is_err()
            {
                return Err(invalid(format!(
                    "commit {from:?} is not an ancestor of {to_ref:?}"
                )));
            }
            let range = format!("{from_sha}^..{to_sha}");
            if git(
                &self.repo,
                &["rev-parse", "--verify", &format!("{from_sha}^")],
            )
            .is_ok()
            {
                args.push("--end-of-options".into());
                args.push(range.into());
            } else {
                args.push("--end-of-options".into());
                args.push(to_sha.into());
            }
        } else {
            if let Some(window) = since {
                validate_review_since(window)?;
                args.push(Self::git_since_arg(window));
            }
            args.push("--end-of-options".into());
            args.push(to_sha.into());
        }
        args.push("--".into());
        let mut commits = self.log_commits(&args)?;
        if commits.len() > max_commits {
            commits.truncate(max_commits);
            evidence.scan_cap_hit = true;
            evidence.diagnostics.push(format!(
                "commit scan capped at {max_commits} first-parent commits"
            ));
        }
        commits.reverse();
        evidence.scanned_commits = commits.len();
        Ok((commits, evidence))
    }

    pub(crate) fn list_side_branch(
        &self,
        first_parent: &str,
        second_parent: &str,
        max_commits: usize,
    ) -> Result<Vec<SampledCommit>, SveloError> {
        if !is_valid_oid(first_parent) || !is_valid_oid(second_parent) {
            return Err(invalid("invalid parent commit id"));
        }
        let mut args = log_base_args(false, max_commits);
        args.push("--end-of-options".into());
        args.push(format!("{first_parent}..{second_parent}").into());
        args.push("--".into());
        let mut commits = self.log_commits(&args)?;
        commits.reverse();
        Ok(commits)
    }

    pub(crate) fn diff_tree_files(
        &self,
        parent: Option<&str>,
        commit: &str,
    ) -> Result<Vec<String>, SveloError> {
        if !is_valid_oid(commit) || parent.is_some_and(|p| !is_valid_oid(p)) {
            return Err(invalid("invalid commit id for diff-tree"));
        }
        let mut args: Vec<OsString> = [
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-z",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        match parent {
            Some(base) => {
                args.push(base.into());
                args.push(commit.into());
            }
            None => {
                args.push("--root".into());
                args.push(commit.into());
            }
        }
        args.push("--".into());
        let bytes = bounded_git(&self.repo, &args, MAX_TREE_BYTES)?;
        let mut files: Vec<String> = bytes
            .split(|b| *b == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| String::from_utf8_lossy(entry).into_owned())
            .collect();
        files.sort();
        files.dedup();
        Ok(files)
    }

    fn base_evidence(&self) -> GitHistoryEvidence {
        let mut evidence = GitHistoryEvidence {
            shallow: self.shallow,
            ..Default::default()
        };
        if self.shallow {
            evidence.diagnostics.push(
                "repository is a shallow clone; commits before the shallow boundary are unavailable"
                    .into(),
            );
        }
        evidence
    }

    fn git_since_arg(since: &str) -> OsString {
        if since.len() == 10 && since.as_bytes()[4] == b'-' && since.as_bytes()[7] == b'-' {
            format!("--since={since}T00:00:00Z").into()
        } else {
            format!("--since={since}").into()
        }
    }

    fn scan_first_parent_since(
        &self,
        tip_sha: &str,
        since: &str,
        evidence: &mut GitHistoryEvidence,
    ) -> Result<Vec<SampledCommit>, SveloError> {
        let mut args = log_base_args(true, MAX_HISTORY_SCAN_COMMITS + 1);
        args.push(Self::git_since_arg(since));
        args.push("--end-of-options".into());
        args.push(tip_sha.into());
        args.push("--".into());
        let mut commits = self.log_commits(&args)?;
        if commits.len() > MAX_HISTORY_SCAN_COMMITS {
            commits.truncate(MAX_HISTORY_SCAN_COMMITS);
            evidence.scan_cap_hit = true;
            evidence.diagnostics.push(format!(
                "commit scan reached the {MAX_HISTORY_SCAN_COMMITS}-commit limit"
            ));
        }
        commits.reverse();
        evidence.scanned_commits = commits.len();
        Ok(commits)
    }

    fn sample_tags(
        &self,
        tip_sha: &str,
        since: &str,
        evidence: &mut GitHistoryEvidence,
    ) -> Result<Vec<SampledCommit>, SveloError> {
        let cutoff = since_cutoff_unix(since, unix_now())?;
        let bytes = bounded_git(
            &self.repo,
            &[
                "for-each-ref".into(),
                format!("--merged={tip_sha}").into(),
                "--format=%(refname:short)%00%(objecttype)%00%(*objectname)%00%(objectname)".into(),
                "refs/tags/".into(),
            ],
            MAX_TREE_BYTES,
        )?;
        let tag_map = parse_tag_map(&bytes)?;
        let mut commits = Vec::new();
        for (sha, tag) in &tag_map {
            let mut commit = self.tip_commit(sha)?;
            if commit.timestamp >= cutoff {
                commit.tag = Some(tag.clone());
                commits.push(commit);
            }
        }
        commits.sort_by(|a, b| {
            a.timestamp
                .cmp(&b.timestamp)
                .then_with(|| a.sha.cmp(&b.sha))
        });
        let tip = self.tip_commit(tip_sha)?;
        let include_tip = commits
            .last()
            .is_none_or(|last| last.sha != tip.sha && tip.timestamp >= last.timestamp);
        if include_tip {
            commits.push(tip);
        }
        evidence.scanned_commits = commits.len();
        Ok(commits)
    }

    fn tip_commit(&self, sha: &str) -> Result<SampledCommit, SveloError> {
        let mut args = log_base_args(false, 1);
        args.push("--end-of-options".into());
        args.push(sha.into());
        args.push("--".into());
        self.log_commits(&args)?
            .into_iter()
            .next()
            .ok_or_else(|| invalid(format!("commit {sha} not found")))
    }

    fn log_commits(&self, args: &[OsString]) -> Result<Vec<SampledCommit>, SveloError> {
        let bytes = bounded_git(&self.repo, args, MAX_TREE_BYTES)?;
        parse_commit_records(&bytes)
    }
}

/// Persistent `git cat-file --batch` reader cleaned up on drop.
struct CatFileBatch {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl CatFileBatch {
    fn spawn(repo: &Path) -> Result<Self, SveloError> {
        let mut child = crate::git_cmd::git(repo)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| invalid("missing Git cat-file stdin"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| invalid("missing Git cat-file stdout"))?,
        );
        Ok(Self {
            child,
            stdin,
            stdout,
        })
    }

    fn read_blob(&mut self, oid: &str, max_size: usize) -> Result<Vec<u8>, SveloError> {
        writeln!(self.stdin, "{oid}")?;
        self.stdin.flush()?;
        let mut header = String::new();
        self.stdout.read_line(&mut header)?;
        let fields: Vec<_> = header.split_whitespace().collect();
        if fields.len() != 3 || fields[0] != oid || fields[1] != "blob" {
            return Err(invalid(format!("Git blob {oid} is unavailable")));
        }
        let size: usize = fields[2].parse().map_err(invalid)?;
        if size > max_size {
            return Err(invalid("snapshot exceeds 256 MiB"));
        }
        let mut content = vec![0; size];
        self.stdout.read_exact(&mut content)?;
        let mut newline = [0];
        self.stdout.read_exact(&mut newline)?;
        if &newline != b"\n" {
            return Err(invalid("invalid Git batch record delimiter"));
        }
        Ok(content)
    }
}

impl Drop for CatFileBatch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MaterializedEntry {
    mode: String,
    oid: String,
    size: usize,
}

/// Reuses one private temporary directory and one persistent `cat-file --batch`
/// process to materialize historical commits incrementally by blob diff.
pub(crate) struct TreeMaterializer {
    repo: PathBuf,
    relative: PathBuf,
    context: BTreeSet<PathBuf>,
    tempdir: tempfile::TempDir,
    batch: Option<CatFileBatch>,
    current: BTreeMap<PathBuf, MaterializedEntry>,
    total_bytes: usize,
    max_files: usize,
    max_bytes: usize,
}

impl TreeMaterializer {
    #[cfg(test)]
    pub(crate) fn new(repo: &RepoContext) -> Result<Self, SveloError> {
        Self::new_with_limits(
            repo,
            crate::comparison::MAX_SNAPSHOT_FILES,
            crate::comparison::MAX_SNAPSHOT_BYTES,
        )
    }

    pub(crate) fn new_with_limits(
        repo: &RepoContext,
        max_files: usize,
        max_bytes: usize,
    ) -> Result<Self, SveloError> {
        let tempdir = tempfile::tempdir()?;
        git(tempdir.path(), &["init", "--quiet", "--template=", "."])?;
        std::fs::create_dir_all(tempdir.path().join(&repo.relative))?;
        let batch = CatFileBatch::spawn(&repo.repo)?;
        Ok(Self {
            repo: repo.repo.clone(),
            relative: repo.relative.clone(),
            context: context_paths(&repo.relative),
            tempdir,
            batch: Some(batch),
            current: BTreeMap::new(),
            total_bytes: 0,
            max_files,
            max_bytes,
        })
    }

    pub(crate) fn work_root(&self) -> PathBuf {
        self.tempdir.path().join(&self.relative)
    }

    pub(crate) fn checkout(&mut self, commit: &str) -> Result<MaterializeStats, SveloError> {
        if !is_valid_oid(commit) {
            return Err(invalid("commit must be a validated hex object id"));
        }
        let desired = self.list_tree(commit)?;
        let files_removed = self.remove_stale(&desired)?;
        let mut blobs_written = 0usize;
        for (path, (mode, oid)) in desired {
            let unchanged = self
                .current
                .get(&path)
                .is_some_and(|entry| entry.oid == oid && entry.mode == mode);
            if unchanged {
                continue;
            }
            self.write_blob(&path, &mode, &oid)?;
            blobs_written += 1;
        }
        std::fs::create_dir_all(self.work_root())?;
        Ok(MaterializeStats {
            blobs_written,
            files_removed,
            total_files: self.current.len(),
            total_bytes: self.total_bytes,
        })
    }

    fn list_tree(&self, commit: &str) -> Result<BTreeMap<PathBuf, (String, String)>, SveloError> {
        let mut args: Vec<OsString> = [
            "--literal-pathspecs",
            "ls-tree",
            "-r",
            "-z",
            "--full-tree",
            commit,
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        if !self.relative.as_os_str().is_empty() {
            args.push("--".into());
            args.push(self.relative.as_os_str().into());
            args.extend(self.context.iter().map(|path| path.as_os_str().into()));
        }
        let tree = bounded_git(&self.repo, &args, MAX_TREE_BYTES)?;
        self.parse_tree(&tree)
    }

    fn parse_tree(&self, tree: &[u8]) -> Result<BTreeMap<PathBuf, (String, String)>, SveloError> {
        let mut desired = BTreeMap::new();
        for record in tree.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let Some((path, mode, oid)) = self.parse_tree_record(record)? else {
                continue;
            };
            desired.insert(path, (mode, oid));
            if desired.len() > self.max_files {
                return Err(invalid(format!(
                    "snapshot exceeds {} files",
                    self.max_files
                )));
            }
        }
        Ok(desired)
    }

    fn parse_tree_record(
        &self,
        record: &[u8],
    ) -> Result<Option<(PathBuf, String, String)>, SveloError> {
        let record = std::str::from_utf8(record).map_err(invalid)?;
        let (metadata, raw_path) = record
            .split_once('\t')
            .ok_or_else(|| invalid("invalid Git tree record"))?;
        let path = Path::new(raw_path);
        validate_tree_path(path)?;
        if path != self.relative.join(DEFAULT_CONFIG_PATH)
            && path.components().any(|c| is_dot_svelo(c.as_os_str()))
        {
            return Ok(None);
        }
        if !self.relative.as_os_str().is_empty()
            && !path.starts_with(&self.relative)
            && !self.context.contains(path)
        {
            return Ok(None);
        }
        let mut fields = metadata.split_whitespace();
        let mode = fields.next().unwrap_or("");
        let kind = fields.next().unwrap_or("");
        let oid = fields.next().unwrap_or("");
        if kind != "blob" || !matches!(mode, "100644" | "100755") {
            return Ok(None);
        }
        if !is_valid_oid(oid) {
            return Err(invalid("invalid Git object id"));
        }
        Ok(Some((
            path.to_path_buf(),
            mode.to_string(),
            oid.to_string(),
        )))
    }

    fn remove_stale(
        &mut self,
        desired: &BTreeMap<PathBuf, (String, String)>,
    ) -> Result<usize, SveloError> {
        let stale: Vec<PathBuf> = self
            .current
            .keys()
            .filter(|path| !desired.contains_key(*path))
            .cloned()
            .collect();
        for path in &stale {
            let full = self.tempdir.path().join(path);
            if full.exists() {
                std::fs::remove_file(&full)?;
                prune_empty_parents(&full, self.tempdir.path());
            }
            if let Some(entry) = self.current.remove(path) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.size);
            }
        }
        Ok(stale.len())
    }

    fn write_blob(&mut self, path: &Path, mode: &str, oid: &str) -> Result<(), SveloError> {
        let existing_size = self.current.get(path).map_or(0, |e| e.size);
        let base_bytes = self.total_bytes.saturating_sub(existing_size);
        let remaining = self.max_bytes.saturating_sub(base_bytes);
        let content = match self.ensure_batch()?.read_blob(oid, remaining) {
            Ok(bytes) => bytes,
            Err(err) => {
                // Drop batch stream so a size-limit abort cannot desync later commits.
                self.batch = None;
                return Err(err);
            }
        };
        let target = self.tempdir.path().join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, &content)?;
        let size = content.len();
        self.total_bytes = base_bytes.saturating_add(size);
        self.current.insert(
            path.to_path_buf(),
            MaterializedEntry {
                mode: mode.to_string(),
                oid: oid.to_string(),
                size,
            },
        );
        Ok(())
    }

    fn ensure_batch(&mut self) -> Result<&mut CatFileBatch, SveloError> {
        if self.batch.is_none() {
            self.batch = Some(CatFileBatch::spawn(&self.repo)?);
        }
        Ok(self.batch.as_mut().expect("batch initialized"))
    }
}

/// Reject flag-like or control-character Git refs before calling `git rev-parse`.
pub(crate) fn validate_git_ref(reference: &str) -> Result<(), SveloError> {
    if reference.is_empty()
        || reference.len() > 256
        || reference.starts_with('-')
        || reference.contains("..")
        || reference
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(SveloError::Config(format!("invalid Git ref {reference:?}")));
    }
    Ok(())
}

pub(crate) fn is_valid_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn sanitize_subject(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_SUBJECT_CHARS)
        .collect()
}

pub(crate) fn validate_tree_path(path: &Path) -> Result<(), SveloError> {
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(invalid("unsafe path in Git tree"));
    }
    if path
        .components()
        .any(|component| is_dot_git(component.as_os_str()))
    {
        return Err(invalid(
            "Git metadata is not allowed in a historical snapshot",
        ));
    }
    Ok(())
}

fn log_base_args(first_parent: bool, limit: usize) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "log".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        "--no-show-signature".into(),
        format!("-n{limit}").into(),
        "--format=%H%x1f%ct%x1f%P%x1f%an%x1f%ae%x1f%s%x1e".into(),
    ];
    if first_parent {
        args.insert(1, "--first-parent".into());
    }
    args
}

fn parse_commit_records(bytes: &[u8]) -> Result<Vec<SampledCommit>, SveloError> {
    let text = String::from_utf8_lossy(bytes);
    let mut commits = Vec::new();
    for raw in text.split(RECORD_SEP) {
        let trimmed = raw.trim_matches(['\n', '\r']);
        if trimmed.is_empty() {
            continue;
        }
        commits.push(parse_single_record(trimmed)?);
    }
    Ok(commits)
}

fn parse_single_record(record: &str) -> Result<SampledCommit, SveloError> {
    let fields: Vec<&str> = record.split(FIELD_SEP).collect();
    if fields.len() < 6 {
        return Err(invalid("malformed Git log record"));
    }
    let sha = fields[0].trim();
    if !is_valid_oid(sha) {
        return Err(invalid("invalid commit SHA in Git log"));
    }
    let timestamp: u64 = fields[1].trim().parse().map_err(invalid)?;
    let parents: Vec<String> = fields[2]
        .split_whitespace()
        .filter(|p| is_valid_oid(p))
        .map(str::to_string)
        .collect();
    let short_sha = sha.chars().take(7).collect();
    let date = crate::review_register::iso_from_unix(timestamp)
        .chars()
        .take(10)
        .collect();
    Ok(SampledCommit {
        sha: sha.to_string(),
        short_sha,
        timestamp,
        date,
        subject: sanitize_subject(fields[5]),
        author: sanitize_subject(fields[3]),
        email: sanitize_subject(fields[4]),
        parents,
        tag: None,
    })
}

fn parse_tag_map(bytes: &[u8]) -> Result<BTreeMap<String, String>, SveloError> {
    let text = String::from_utf8_lossy(bytes);
    let mut by_sha = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('\0').collect();
        if parts.len() != 4 {
            continue;
        }
        let (name, obj_type, peeled, direct) = (parts[0], parts[1], parts[2], parts[3]);
        let sha = if !peeled.is_empty() {
            peeled
        } else if obj_type == "commit" {
            direct
        } else {
            continue;
        };
        if is_valid_oid(sha) {
            by_sha
                .entry(sha.to_string())
                .or_insert_with(|| name.to_string());
        }
    }
    Ok(by_sha)
}

fn bucket_commits(commits: Vec<SampledCommit>, step: HistoryStep) -> Vec<SampledCommit> {
    if step == HistoryStep::Commit || commits.is_empty() {
        return commits;
    }
    let mut buckets: Vec<(String, SampledCommit)> = Vec::new();
    for commit in commits {
        let key = match step {
            HistoryStep::Month => commit.date.chars().take(7).collect(),
            HistoryStep::Week => iso_week_key(commit.timestamp),
            HistoryStep::Tag | HistoryStep::Commit => commit.sha.clone(),
        };
        if let Some(last) = buckets.last_mut()
            && last.0 == key
        {
            last.1 = commit;
        } else {
            buckets.push((key, commit));
        }
    }
    buckets.into_iter().map(|(_, c)| c).collect()
}

fn downsample_commits(
    commits: Vec<SampledCommit>,
    max_points: usize,
    evidence: &mut GitHistoryEvidence,
) -> Vec<SampledCommit> {
    let len = commits.len();
    if len <= max_points {
        return commits;
    }
    evidence.downsampled = true;
    evidence.diagnostics.push(format!(
        "downsampled {len} candidate commits to {max_points} points (keeping first and last)"
    ));
    if max_points == 1 {
        return vec![commits.into_iter().last().expect("non-empty")];
    }
    let mut out = Vec::with_capacity(max_points);
    for i in 0..max_points {
        let idx = i * (len - 1) / (max_points - 1);
        out.push(commits[idx].clone());
    }
    out
}

pub(crate) fn iso_week_key(ts: u64) -> String {
    let days = (ts / 86_400) as i64;
    let weekday = (days + 3).rem_euclid(7);
    let thu_days = days + (3 - weekday);
    let (year, _, _) = civil_from_days(thu_days);
    let jan1 = days_from_civil(year, 1, 1);
    let week = (thu_days - jan1) / 7 + 1;
    format!("{year:04}-W{week:02}")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn since_cutoff_unix(since: &str, now_secs: u64) -> Result<u64, SveloError> {
    if let [y, m, d] = since.split('-').collect::<Vec<_>>().as_slice() {
        let year: i64 = y.parse().map_err(invalid)?;
        let month: u32 = m.parse().map_err(invalid)?;
        let day: u32 = d.parse().map_err(invalid)?;
        return Ok(days_from_civil(year, month, day).max(0) as u64 * 86_400);
    }
    let relative = since.strip_suffix(".ago").unwrap_or(since);
    let (count_str, unit) = relative
        .split_once('.')
        .ok_or_else(|| invalid("invalid relative since window"))?;
    let count: u64 = count_str.parse().map_err(invalid)?;
    let seconds = match unit {
        "day" | "days" => count.saturating_mul(86_400),
        "week" | "weeks" => count.saturating_mul(7 * 86_400),
        "month" | "months" => count.saturating_mul(31 * 86_400),
        "year" | "years" => count.saturating_mul(366 * 86_400),
        _ => return Err(invalid("invalid since unit")),
    };
    Ok(now_secs.saturating_sub(seconds))
}

fn prune_empty_parents(path: &Path, stop_at: &Path) {
    let mut current = path.parent();
    while let Some(dir) = current {
        if dir == stop_at {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn invalid(error: impl fmt::Display) -> SveloError {
    SveloError::Config(format!("architecture history: {error}"))
}
