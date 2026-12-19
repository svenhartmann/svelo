//! Architecture bisect (`blame_finding` / `blame_cycle`, ADR 0029).
//!
//! Locates the commit introducing a structural finding (cyclic SCC, cycle edge,
//! layer violation, or shared table) via read-only Git object materialization,
//! reusing `.svelo/history/` caches as free probes, checking endpoints first,
//! detecting oscillation, drilling into merge commits, and attributing exact
//! introducing import edges.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use svelo_core::{Config, SveloError};

pub use crate::blame_eval::{BlameEdgeEvidence, BlameTarget, CycleMatchMode, PredecessorCycle};
use crate::blame_eval::{
    attribute_commit_edges, evaluate_materialized, evaluate_on_snapshot, find_predecessor_cycle,
    probe_from_cache, resolve_target_at_to,
};
use crate::comparison::{MAX_SNAPSHOT_BYTES, MAX_SNAPSHOT_FILES};
use crate::config::LoadedConfig;
use crate::history::{StaticSnapshot, extract_static_snapshot, resolve_static_effective_config};
use crate::history_cache::{
    HistoryFrame, SEMANTIC_STATUS_UNMEASURED, history_config_hash, load_history_snapshot_index,
    read_history_frames,
};
use crate::history_git::{GitHistoryEvidence, RepoContext, SampledCommit, TreeMaterializer};
use crate::snapshot::{SNAPSHOT_SCHEMA_VERSION, Snapshot};

/// Maximum first-parent commits considered in one bisect window.
pub const MAX_BISECT_COMMITS: usize = 5_000;
/// Default probe budget for CLI/Desktop architecture bisect.
pub const DEFAULT_BLAME_MAX_PROBES: usize = 30;
/// Hard probe ceiling for CLI/Desktop architecture bisect.
pub const HARD_BLAME_MAX_PROBES: usize = 100;
/// Hard probe ceiling for MCP architecture bisect.
pub const MCP_BLAME_MAX_PROBES: usize = 25;

const MAX_SIDE_BRANCH_COMMITS: usize = 500;

/// Search strategy for architecture bisect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlameMode {
    #[default]
    Binary,
    Linear,
}

impl BlameMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Linear => "linear",
        }
    }
}

impl fmt::Display for BlameMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BlameMode {
    type Err = SveloError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "binary" => Ok(Self::Binary),
            "linear" => Ok(Self::Linear),
            other => Err(SveloError::Config(format!(
                "invalid blame mode {other:?}; expected binary or linear"
            ))),
        }
    }
}

/// Options controlling [`blame_finding`] and [`blame_cycle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameOptions {
    pub from_ref: Option<String>,
    pub since: Option<String>,
    pub to_ref: String,
    pub mode: BlameMode,
    pub max_probes: usize,
}

impl Default for BlameOptions {
    fn default() -> Self {
        Self {
            from_ref: None,
            since: Some("12.months".into()),
            to_ref: "HEAD".into(),
            mode: BlameMode::Binary,
            max_probes: DEFAULT_BLAME_MAX_PROBES,
        }
    }
}

/// High-level outcome of an architecture bisect run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlameStatus {
    Found,
    UncommittedOrAbsentAtHead,
    PreExisting,
    Uncertain,
}

/// Epistemic confidence of the reported culprit commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlameConfidence {
    ExactTransition,
    BoundedRange,
    NotApplicable,
}

/// Whether monotonicity was assumed, verified linearly, or disproved by oscillation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlameMonotonicity {
    AssumedMonotonic,
    MonotonicVerified,
    NonMonotonicOscillating,
}

/// How the culprit commit introduced the finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntroductionKind {
    DirectCommit,
    MergeInteraction,
    MergedBranchCommit,
    SccExpanded,
}

/// Direction of one transition observed in linear or cached history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Introduced,
    Resolved,
    Reintroduced,
}

/// One state transition (`introduced`, `resolved`, or `reintroduced`) along history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlameTransition {
    pub kind: TransitionKind,
    pub commit_sha: String,
    pub short_sha: String,
    pub date: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_sha: Option<String>,
}

/// Metadata and touched files of a blamed commit or merge commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlameCommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub email: String,
    pub timestamp: u64,
    pub date: String,
    pub subject: String,
    pub is_merge: bool,
    pub parents: Vec<String>,
    pub changed_files: Vec<String>,
}

/// Full report returned by [`blame_finding`] and [`blame_cycle`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlameReport {
    pub schema_version: u32,
    pub definition: String,
    pub status: BlameStatus,
    pub confidence: BlameConfidence,
    pub monotonicity: BlameMonotonicity,
    pub mode: BlameMode,
    pub target: BlameTarget,
    pub semantic_status: String,
    pub to_ref: String,
    pub to_commit: String,
    pub commits_in_range: usize,
    pub probes_used: usize,
    pub cache_hits: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub introduction_kind: Option<IntroductionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub culprit: Option<BlameCommitInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit: Option<BlameCommitInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub introducing_edges: Vec<BlameEdgeEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predecessor_cycle: Option<PredecessorCycle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<BlameTransition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncertain_commits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<String>,
    #[serde(rename = "git")]
    pub evidence: GitHistoryEvidence,
    pub limitations: Vec<String>,
}

/// Convenience entry point for blaming a cycle finding ID (`scc-1`) or `cycle_hash`.
pub fn blame_cycle(
    root: &Path,
    loaded: &LoadedConfig,
    cycle_or_id: &str,
    match_mode: CycleMatchMode,
    options: &BlameOptions,
) -> Result<BlameReport, SveloError> {
    let target = BlameTarget::Cycle {
        cycle_hash: cycle_or_id.to_string(),
        nodes: Vec::new(),
        match_mode,
    };
    blame_finding(root, loaded, &target, options)
}

/// Locate the commit that introduced `target` via read-only Git bisect.
pub fn blame_finding(
    root: &Path,
    loaded: &LoadedConfig,
    target: &BlameTarget,
    options: &BlameOptions,
) -> Result<BlameReport, SveloError> {
    let cancel = AtomicBool::new(false);
    blame_finding_cancellable(root, loaded, target, options, &cancel)
}

/// Cancellable variant of [`blame_finding`].
pub fn blame_finding_cancellable(
    root: &Path,
    loaded: &LoadedConfig,
    target: &BlameTarget,
    options: &BlameOptions,
    cancel: &AtomicBool,
) -> Result<BlameReport, SveloError> {
    blame_with_limits(
        root,
        loaded,
        target,
        options,
        (MAX_SNAPSHOT_FILES, MAX_SNAPSHOT_BYTES),
        cancel,
    )
}

pub(crate) fn blame_with_limits(
    root: &Path,
    loaded: &LoadedConfig,
    target: &BlameTarget,
    options: &BlameOptions,
    limits: (usize, usize),
    cancel: &AtomicBool,
) -> Result<BlameReport, SveloError> {
    if options.max_probes == 0 || options.max_probes > HARD_BLAME_MAX_PROBES {
        return Err(SveloError::Config(format!(
            "max_probes must be between 1 and {HARD_BLAME_MAX_PROBES}"
        )));
    }
    let repo = RepoContext::open(root)?;
    let config = resolve_static_effective_config(&repo.root, loaded)?;
    let cfg_hash = history_config_hash(&config, target.needs_services());
    let (commits, evidence) = repo.list_first_parent(
        options.from_ref.as_deref(),
        options.since.as_deref(),
        &options.to_ref,
        MAX_BISECT_COMMITS,
    )?;
    if commits.is_empty() {
        return Err(SveloError::Config(
            "no commits found in the requested blame range".into(),
        ));
    }
    let snapshots = load_history_snapshot_index(&repo.root, &cfg_hash);
    let frames: BTreeMap<String, HistoryFrame> = read_history_frames(&repo.root, &cfg_hash)
        .into_iter()
        .map(|f| (f.commit_sha.clone(), f))
        .collect();
    let mut runner = BlameRunner {
        repo: &repo,
        config: &config,
        options,
        target: target.clone(),
        snapshots,
        frames,
        memo: BTreeMap::new(),
        materializer: TreeMaterializer::new_with_limits(&repo, limits.0, limits.1)?,
        probes_used: 0,
        cache_hits: 0,
        uncertain_commits: Vec::new(),
        gaps: Vec::new(),
        evidence,
        cancel,
    };
    runner.execute(&commits)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeState {
    Present,
    Absent,
    Uncertain,
    Stopped,
}

struct BisectOutcome {
    lo: usize,
    hi: usize,
    confidence: BlameConfidence,
    monotonicity: BlameMonotonicity,
    transitions: Vec<BlameTransition>,
}

struct BlameRunner<'a> {
    repo: &'a RepoContext,
    config: &'a Config,
    options: &'a BlameOptions,
    target: BlameTarget,
    snapshots: BTreeMap<String, Snapshot>,
    frames: BTreeMap<String, HistoryFrame>,
    memo: BTreeMap<String, ProbeState>,
    materializer: TreeMaterializer,
    probes_used: usize,
    cache_hits: usize,
    uncertain_commits: Vec<String>,
    gaps: Vec<String>,
    evidence: GitHistoryEvidence,
    cancel: &'a AtomicBool,
}

impl BlameRunner<'_> {
    fn execute(&mut self, commits: &[SampledCommit]) -> Result<BlameReport, SveloError> {
        let last = commits.last().expect("non-empty commits");
        let to_present = self.evaluate_head_endpoint(&last.sha)?;
        if !to_present {
            self.gaps.push(
                "finding is absent at the target commit; it may exist only in uncommitted changes or via compiler-resolved semantic edges".into(),
            );
            return Ok(self.terminal_report(
                commits,
                BlameStatus::UncommittedOrAbsentAtHead,
                BlameMonotonicity::AssumedMonotonic,
            ));
        }
        if commits.len() == 1 || self.probe(&commits[0].sha) == ProbeState::Present {
            if self.repo.shallow {
                self.gaps.push(
                    "finding already existed at the earliest reachable commit in a shallow clone"
                        .into(),
                );
            }
            return Ok(self.terminal_report(
                commits,
                BlameStatus::PreExisting,
                BlameMonotonicity::AssumedMonotonic,
            ));
        }
        match self.options.mode {
            BlameMode::Linear => self.run_linear(commits),
            BlameMode::Binary => self.run_binary(commits),
        }
    }

    fn evaluate_head_endpoint(&mut self, to_sha: &str) -> Result<bool, SveloError> {
        self.probes_used += 1;
        self.materializer.checkout(to_sha)?;
        let work_root = self.materializer.work_root();
        let present = if self.target.needs_services() {
            evaluate_materialized(&work_root, self.config, &self.target)?.0
        } else {
            let snap = extract_static_snapshot(&work_root, self.config)?;
            self.target = resolve_target_at_to(&self.target, &snap);
            evaluate_on_snapshot(&snap, self.config, &self.target)?
        };
        let state = if present {
            ProbeState::Present
        } else {
            ProbeState::Absent
        };
        self.memo.insert(to_sha.to_string(), state);
        Ok(present)
    }

    fn probe(&mut self, sha: &str) -> ProbeState {
        if let Some(&cached) = self.memo.get(sha) {
            return cached;
        }
        if let Some(present) =
            probe_from_cache(&self.target, self.snapshots.get(sha), self.frames.get(sha))
        {
            self.cache_hits += 1;
            let state = if present {
                ProbeState::Present
            } else {
                ProbeState::Absent
            };
            self.memo.insert(sha.to_string(), state);
            return state;
        }
        if self.cancel.load(Ordering::Relaxed) || self.probes_used >= self.options.max_probes {
            return ProbeState::Stopped;
        }
        self.probes_used += 1;
        let state = match self.materializer.checkout(sha).and_then(|_| {
            evaluate_materialized(&self.materializer.work_root(), self.config, &self.target)
        }) {
            Ok((true, _)) => ProbeState::Present,
            Ok((false, _)) => ProbeState::Absent,
            Err(err) => {
                self.uncertain_commits.push(sha.to_string());
                self.gaps.push(format!(
                    "commit {} unreadable during bisect: {err}",
                    &sha[..sha.len().min(7)]
                ));
                ProbeState::Uncertain
            }
        };
        self.memo.insert(sha.to_string(), state);
        state
    }

    fn run_binary(&mut self, commits: &[SampledCommit]) -> Result<BlameReport, SveloError> {
        let (oscillating, cached_transitions) = self.scan_cache_oscillation(commits);
        let (lo, hi, stopped) = self.binary_search(commits, 0, commits.len() - 1);
        let monotonicity = if oscillating {
            BlameMonotonicity::NonMonotonicOscillating
        } else {
            BlameMonotonicity::AssumedMonotonic
        };
        if stopped && hi - lo > 1 {
            self.gaps.push(format!(
                "probe budget ({}) or cancellation stopped bisect with {} commits remaining",
                self.options.max_probes,
                hi - lo
            ));
        }
        let confidence = if hi - lo == 1 && self.uncertain_commits.is_empty() {
            BlameConfidence::ExactTransition
        } else {
            BlameConfidence::BoundedRange
        };
        let outcome = BisectOutcome {
            lo,
            hi,
            confidence,
            monotonicity,
            transitions: cached_transitions,
        };
        self.build_found_report(commits, outcome)
    }

    fn binary_search(
        &mut self,
        commits: &[SampledCommit],
        mut lo: usize,
        mut hi: usize,
    ) -> (usize, usize, bool) {
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            let Some((idx, state)) = self.probe_around(commits, lo, hi, mid) else {
                return (lo, hi, false);
            };
            match state {
                ProbeState::Present => hi = idx,
                ProbeState::Absent => lo = idx,
                ProbeState::Stopped => return (lo, hi, true),
                ProbeState::Uncertain => return (lo, hi, false),
            }
        }
        (lo, hi, false)
    }

    fn probe_around(
        &mut self,
        commits: &[SampledCommit],
        lo: usize,
        hi: usize,
        mid: usize,
    ) -> Option<(usize, ProbeState)> {
        let mut offset = 0usize;
        loop {
            let mut tried = false;
            for candidate in [mid.checked_add(offset), mid.checked_sub(offset)] {
                let Some(idx) = candidate.filter(|&i| i > lo && i < hi) else {
                    continue;
                };
                if offset > 0 && candidate == mid.checked_sub(offset) && idx == mid + offset {
                    continue;
                }
                tried = true;
                let state = self.probe(&commits[idx].sha);
                if state != ProbeState::Uncertain {
                    return Some((idx, state));
                }
            }
            if !tried {
                return None;
            }
            offset += 1;
        }
    }

    fn run_linear(&mut self, commits: &[SampledCommit]) -> Result<BlameReport, SveloError> {
        let indices = linear_indices(commits.len(), self.options.max_probes);
        let sampled = indices.len() < commits.len();
        if sampled {
            self.gaps.push(format!(
                "linear mode sampled {} of {} commits to stay within max_probes={}",
                indices.len(),
                commits.len(),
                self.options.max_probes
            ));
        }
        let mut transitions = Vec::new();
        let mut prev_state = ProbeState::Absent;
        let mut prev_idx = 0usize;
        let mut seen_present = false;
        let mut last_intro = (0usize, commits.len() - 1);
        for &idx in &indices {
            let state = self.probe(&commits[idx].sha);
            if matches!(state, ProbeState::Stopped | ProbeState::Uncertain) {
                continue;
            }
            if state != prev_state {
                let present = state == ProbeState::Present;
                if present {
                    last_intro = (prev_idx, idx);
                }
                let kind = next_transition_kind(present, &mut seen_present);
                transitions.push(make_transition(
                    kind,
                    &commits[idx],
                    Some(&commits[prev_idx].sha),
                ));
            }
            prev_state = state;
            prev_idx = idx;
        }
        let monotonicity = if transitions.len() > 1 {
            BlameMonotonicity::NonMonotonicOscillating
        } else {
            BlameMonotonicity::MonotonicVerified
        };
        let exact =
            !sampled && last_intro.1 - last_intro.0 == 1 && self.uncertain_commits.is_empty();
        let confidence = if exact {
            BlameConfidence::ExactTransition
        } else {
            BlameConfidence::BoundedRange
        };
        let outcome = BisectOutcome {
            lo: last_intro.0,
            hi: last_intro.1,
            confidence,
            monotonicity,
            transitions,
        };
        self.build_found_report(commits, outcome)
    }

    fn scan_cache_oscillation(
        &mut self,
        commits: &[SampledCommit],
    ) -> (bool, Vec<BlameTransition>) {
        let mut transitions = Vec::new();
        let mut prev = (0usize, false);
        let mut seen_present = false;
        for (idx, commit) in commits.iter().enumerate() {
            let Some(present) = probe_from_cache(
                &self.target,
                self.snapshots.get(&commit.sha),
                self.frames.get(&commit.sha),
            ) else {
                continue;
            };
            self.cache_hits += 1;
            self.memo.insert(
                commit.sha.clone(),
                if present {
                    ProbeState::Present
                } else {
                    ProbeState::Absent
                },
            );
            if prev.1 != present {
                let kind = next_transition_kind(present, &mut seen_present);
                transitions.push(make_transition(kind, commit, Some(&commits[prev.0].sha)));
            }
            prev = (idx, present);
        }
        let oscillating = transitions
            .iter()
            .any(|t| t.kind == TransitionKind::Resolved);
        (oscillating, transitions)
    }

    fn build_found_report(
        &mut self,
        commits: &[SampledCommit],
        mut outcome: BisectOutcome,
    ) -> Result<BlameReport, SveloError> {
        let mut culprit_commit = commits[outcome.hi].clone();
        let mut parent_sha = Some(commits[outcome.lo].sha.clone());
        let mut merge_commit = None;
        let mut intro_kind = IntroductionKind::DirectCommit;

        if culprit_commit.parents.len() >= 2 {
            merge_commit = Some(self.commit_info(&culprit_commit, parent_sha.as_deref()));
            let (resolved_kind, side_culprit, side_parent) =
                self.drill_into_merge(&culprit_commit, parent_sha.as_deref())?;
            intro_kind = resolved_kind;
            if let Some(side) = side_culprit {
                culprit_commit = side;
                parent_sha = side_parent;
            }
        }
        let (introducing_edges, predecessor_cycle) =
            self.attribute_culprit(&culprit_commit.sha, parent_sha.as_deref())?;
        if intro_kind == IntroductionKind::DirectCommit && predecessor_cycle.is_some() {
            intro_kind = IntroductionKind::SccExpanded;
        }
        if outcome.transitions.is_empty() {
            outcome.transitions.push(make_transition(
                TransitionKind::Introduced,
                &culprit_commit,
                parent_sha.as_deref(),
            ));
        }
        let culprit_info = self.commit_info(&culprit_commit, parent_sha.as_deref());
        let last = commits.last().expect("non-empty");
        Ok(BlameReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            definition: "architecture-blame/v1".into(),
            status: BlameStatus::Found,
            confidence: outcome.confidence,
            monotonicity: outcome.monotonicity,
            mode: self.options.mode,
            target: self.target.clone(),
            semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
            to_ref: self.options.to_ref.clone(),
            to_commit: last.sha.clone(),
            commits_in_range: commits.len(),
            probes_used: self.probes_used,
            cache_hits: self.cache_hits,
            introduction_kind: Some(intro_kind),
            culprit: Some(culprit_info),
            merge_commit,
            parent_commit: parent_sha,
            introducing_edges,
            predecessor_cycle,
            transitions: outcome.transitions,
            uncertain_commits: self.uncertain_commits.clone(),
            gaps: self.gaps.clone(),
            evidence: self.evidence.clone(),
            limitations: blame_limitations(self.options.mode),
        })
    }

    fn drill_into_merge(
        &mut self,
        merge: &SampledCommit,
        first_parent: Option<&str>,
    ) -> Result<(IntroductionKind, Option<SampledCommit>, Option<String>), SveloError> {
        let p1 = first_parent.unwrap_or(&merge.parents[0]);
        let mut present_side: Option<String> = None;
        let mut all_parents_absent = self.probe(p1) == ProbeState::Absent;
        for parent in merge.parents.iter().skip(1) {
            match self.probe(parent) {
                ProbeState::Present => {
                    all_parents_absent = false;
                    if present_side.is_none() {
                        present_side = Some(parent.clone());
                    }
                }
                ProbeState::Absent => {}
                ProbeState::Uncertain | ProbeState::Stopped => all_parents_absent = false,
            }
        }
        if all_parents_absent {
            return Ok((IntroductionKind::MergeInteraction, None, None));
        }
        let Some(p2) = present_side else {
            return Ok((IntroductionKind::DirectCommit, None, None));
        };
        let side = self
            .repo
            .list_side_branch(p1, &p2, MAX_SIDE_BRANCH_COMMITS)?;
        if side.is_empty() {
            return Ok((IntroductionKind::MergedBranchCommit, None, None));
        }
        let chosen = if self.probe(&side[0].sha) == ProbeState::Present {
            (side[0].clone(), side[0].parents.first().cloned())
        } else {
            let (_, hi, _) = self.binary_search(&side, 0, side.len() - 1);
            let parent = (hi > 0).then(|| side[hi - 1].sha.clone());
            (side[hi].clone(), parent)
        };
        Ok((
            IntroductionKind::MergedBranchCommit,
            Some(chosen.0),
            chosen.1,
        ))
    }

    fn attribute_culprit(
        &mut self,
        culprit_sha: &str,
        parent_sha: Option<&str>,
    ) -> Result<(Vec<BlameEdgeEvidence>, Option<PredecessorCycle>), SveloError> {
        if self.target.needs_services() {
            return Ok((Vec::new(), None));
        }
        let parent_snap = match parent_sha {
            Some(sha) => self.snapshot_of(sha).ok(),
            None => None,
        };
        let Ok(culprit_snap) = self.snapshot_of(culprit_sha) else {
            return Ok((Vec::new(), None));
        };
        let predecessor = parent_snap
            .as_ref()
            .and_then(|p| find_predecessor_cycle(p, &self.target));
        let (edges, mut edge_gaps) =
            attribute_commit_edges(parent_snap.as_ref(), &culprit_snap, &self.target);
        self.gaps.append(&mut edge_gaps);
        Ok((edges, predecessor))
    }

    fn snapshot_of(&mut self, sha: &str) -> Result<StaticSnapshot, SveloError> {
        self.materializer.checkout(sha)?;
        extract_static_snapshot(&self.materializer.work_root(), self.config)
    }

    fn commit_info(&self, commit: &SampledCommit, parent: Option<&str>) -> BlameCommitInfo {
        let changed_files = self
            .repo
            .diff_tree_files(parent, &commit.sha)
            .unwrap_or_default();
        BlameCommitInfo {
            sha: commit.sha.clone(),
            short_sha: commit.short_sha.clone(),
            author: commit.author.clone(),
            email: commit.email.clone(),
            timestamp: commit.timestamp,
            date: commit.date.clone(),
            subject: commit.subject.clone(),
            is_merge: commit.parents.len() >= 2,
            parents: commit.parents.clone(),
            changed_files,
        }
    }

    fn terminal_report(
        &self,
        commits: &[SampledCommit],
        status: BlameStatus,
        monotonicity: BlameMonotonicity,
    ) -> BlameReport {
        let last = commits.last().expect("non-empty");
        BlameReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            definition: "architecture-blame/v1".into(),
            status,
            confidence: BlameConfidence::NotApplicable,
            monotonicity,
            mode: self.options.mode,
            target: self.target.clone(),
            semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
            to_ref: self.options.to_ref.clone(),
            to_commit: last.sha.clone(),
            commits_in_range: commits.len(),
            probes_used: self.probes_used,
            cache_hits: self.cache_hits,
            introduction_kind: None,
            culprit: None,
            merge_commit: None,
            parent_commit: None,
            introducing_edges: Vec::new(),
            predecessor_cycle: None,
            transitions: Vec::new(),
            uncertain_commits: self.uncertain_commits.clone(),
            gaps: self.gaps.clone(),
            evidence: self.evidence.clone(),
            limitations: blame_limitations(self.options.mode),
        }
    }
}

fn next_transition_kind(present: bool, seen_present: &mut bool) -> TransitionKind {
    if !present {
        return TransitionKind::Resolved;
    }
    if *seen_present {
        TransitionKind::Reintroduced
    } else {
        *seen_present = true;
        TransitionKind::Introduced
    }
}

fn make_transition(
    kind: TransitionKind,
    commit: &SampledCommit,
    parent_sha: Option<&str>,
) -> BlameTransition {
    BlameTransition {
        kind,
        commit_sha: commit.sha.clone(),
        short_sha: commit.short_sha.clone(),
        date: commit.date.clone(),
        subject: commit.subject.clone(),
        parent_sha: parent_sha.map(str::to_string),
    }
}

fn linear_indices(len: usize, max_probes: usize) -> Vec<usize> {
    if len <= max_probes {
        return (0..len).collect();
    }
    if max_probes <= 1 {
        return vec![len - 1];
    }
    let mut out = Vec::with_capacity(max_probes);
    for i in 0..max_probes {
        let idx = i * (len - 1) / (max_probes - 1);
        if out.last().copied() != Some(idx) {
            out.push(idx);
        }
    }
    out
}

fn blame_limitations(mode: BlameMode) -> Vec<String> {
    let mut notes = vec![
        "Bisect probes run static import/syntax extraction only (semantic_status = unmeasured); compiler-resolved calls and supertypes are excluded.".into(),
        "All probes apply the current effective policy (modules.depth and declared/derived layers).".into(),
    ];
    if mode == BlameMode::Binary {
        notes.push(
            "Binary bisect assumes monotonicity (once introduced, the finding stays present); use --mode linear to inspect oscillating introduce/resolve/reintroduce history.".into(),
        );
    }
    notes
}
