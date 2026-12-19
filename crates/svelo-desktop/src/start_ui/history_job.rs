//! Worker-thread Git history builder and cycle bisect for the Start tab (ADR 0029).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::ComponentHandle;
use svelo_engine::core::{Config, ConfigSource, FindingKind};
use svelo_engine::{
    BlameConfidence, BlameOptions, BlameReport, BlameStatus, BlameTarget, CycleMatchMode,
    HistoryOptions, HistoryStep, LoadedConfig, blame_finding_cancellable,
    sample_architecture_history_cancellable, self_trace,
};

use super::kpis;
use super::state::{BlameUiState, StartState};
use super::view;
use crate::busy;
use crate::documents::{self, DocId};
use crate::ui::AppWindow;

/// Cancellation and staleness token for one background job bound to a document.
#[derive(Clone)]
pub(super) struct JobToken {
    pub doc: DocId,
    pub generation: u64,
    pub cancel: Arc<AtomicBool>,
}

impl JobToken {
    fn new(doc: DocId, generation: u64) -> Self {
        Self {
            doc,
            generation,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn should_apply(&self, active_doc: Option<DocId>, current_gen: u64) -> bool {
        !self.cancel.load(Ordering::Relaxed)
            && active_doc == Some(self.doc)
            && current_gen == self.generation
    }
}

thread_local! {
    static HISTORY_JOB: RefCell<Option<JobToken>> = const { RefCell::new(None) };
    static BLAME_JOB: RefCell<Option<JobToken>> = const { RefCell::new(None) };
}

/// Cancel running history/blame jobs when switching to a different document.
pub(super) fn on_document_switch(active: Option<DocId>) {
    cancel_if_different(&HISTORY_JOB, active);
    cancel_if_different(&BLAME_JOB, active);
}

fn cancel_if_different(
    slot: &'static std::thread::LocalKey<RefCell<Option<JobToken>>>,
    active: Option<DocId>,
) {
    slot.with_borrow_mut(|current| {
        if let Some(tok) = current.as_ref()
            && Some(tok.doc) != active
        {
            tok.cancel.store(true, Ordering::Relaxed);
            *current = None;
        }
    });
}

/// Start building retroactive Git history for the active document on a worker thread.
pub(super) fn start_history(ui: &AppWindow, preset: usize) {
    let Some(doc) = documents::active_id() else {
        return;
    };
    let generation = documents::generation(doc);
    let info = documents::with_active_state(|s: &mut StartState| {
        s.glance.history_running = true;
        s.glance.history_preset = preset;
        s.glance.history_status = "Building history from Git…".into();
        (
            PathBuf::from(&s.root),
            s.config.clone(),
            s.config_hash.clone(),
        )
    });
    let Some((root, config, cfg_hash)) = info else {
        return;
    };
    documents::with_active_state(|s: &mut StartState| view::push(ui, s));

    let token = replace_token(&HISTORY_JOB, doc, generation);
    let cancel = token.cancel.clone();
    let weak = ui.as_weak();
    let options = history_preset_options(preset);
    let loaded = frozen_loaded_config(config.clone());

    std::thread::spawn(move || {
        let _busy = busy::start();
        let result = sample_architecture_history_cancellable(
            &root,
            &loaded,
            &options,
            &cancel,
            &mut |progress| {
                let ym = &progress.date[..progress.date.len().min(7)];
                self_trace::progress::set_custom(format!(
                    "History {}/{} · {ym}",
                    progress.current, progress.total
                ));
            },
        );
        self_trace::progress::clear_custom();
        let snapshots = kpis::snapshots_for_config(&root, &config);
        let status = format_history_status(&result);
        let _ = slint::invoke_from_event_loop(move || {
            let active = documents::active_id();
            let current_gen = documents::generation(token.doc);
            clear_if_same(&HISTORY_JOB, &token);
            if active != Some(token.doc) || current_gen != token.generation {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                documents::with_active_state(|s: &mut StartState| {
                    s.glance.history = kpis::history_points(&snapshots);
                    s.glance.history_running = false;
                    s.glance.history_status = status;
                    view::push(&ui, s);
                });
                super::timelapse_ui::reload_frames(&ui, &root, &cfg_hash);
            }
        });
    });
}

/// Cancel an in-progress history build for the active document.
pub(super) fn cancel_history(ui: &AppWindow) {
    HISTORY_JOB.with_borrow(|slot| {
        if let Some(tok) = slot.as_ref() {
            tok.cancel.store(true, Ordering::Relaxed);
        }
    });
    documents::with_active_state(|s: &mut StartState| {
        if s.glance.history_running {
            s.glance.history_status = "Cancelling…".into();
            view::push(ui, s);
        }
    });
}

/// Start bisecting the selected cyclic area on a worker thread.
pub(super) fn start_blame(ui: &AppWindow) {
    let Some(doc) = documents::active_id() else {
        return;
    };
    let generation = documents::generation(doc);
    let prepared = documents::with_active_state(|s: &mut StartState| {
        let (area_name, target) = selected_cycle_target(s)?;
        s.blame = BlameUiState {
            running: true,
            area: area_name.clone(),
            summary: String::new(),
            edge: String::new(),
            notes: String::new(),
        };
        Some((PathBuf::from(&s.root), s.config.clone(), area_name, target))
    })
    .flatten();
    let Some((root, config, area_name, target)) = prepared else {
        return;
    };
    documents::with_active_state(|s: &mut StartState| view::push(ui, s));

    let token = replace_token(&BLAME_JOB, doc, generation);
    let cancel = token.cancel.clone();
    let weak = ui.as_weak();
    let loaded = frozen_loaded_config(config);
    let options = BlameOptions::default();

    std::thread::spawn(move || {
        let _busy = busy::start();
        self_trace::progress::set_custom("Bisecting cycle…");
        let result = blame_finding_cancellable(&root, &loaded, &target, &options, &cancel);
        self_trace::progress::clear_custom();
        let formatted = format_blame_ui(&area_name, &result);
        let _ = slint::invoke_from_event_loop(move || {
            let active = documents::active_id();
            let current_gen = documents::generation(token.doc);
            clear_if_same(&BLAME_JOB, &token);
            if !token.should_apply(active, current_gen) {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                documents::with_active_state(|s: &mut StartState| {
                    s.blame = formatted;
                    view::push(&ui, s);
                });
            }
        });
    });
}

fn selected_cycle_target(s: &StartState) -> Option<(String, BlameTarget)> {
    let sel = s.selection.as_ref()?;
    let area = s.scope.areas.get(sel.area)?;
    if !area.cyclic {
        return None;
    }
    if let Some(finding) = s.ev.findings.iter().find(|f| {
        f.kind == FindingKind::Cycle
            && f.nodes
                .iter()
                .any(|n| n == &area.name || n.starts_with(&format!("{}/", area.name)))
    }) {
        return Some((
            area.name.clone(),
            BlameTarget::Cycle {
                cycle_hash: finding.id.clone(),
                nodes: finding.nodes.clone(),
                match_mode: CycleMatchMode::Exact,
            },
        ));
    }
    let edge = s
        .scope
        .connections
        .iter()
        .find(|c| c.cyclic && (c.from == sel.area || c.to == sel.area))?;
    Some((
        area.name.clone(),
        BlameTarget::CycleEdge {
            from: s.scope.areas[edge.from].name.clone(),
            to: s.scope.areas[edge.to].name.clone(),
        },
    ))
}

pub(super) fn history_preset_options(preset: usize) -> HistoryOptions {
    match preset {
        1 => HistoryOptions {
            since: "6.months".into(),
            step: HistoryStep::Week,
            max_points: 26,
            ..Default::default()
        },
        _ => HistoryOptions {
            since: "12.months".into(),
            step: HistoryStep::Month,
            max_points: 24,
            ..Default::default()
        },
    }
}

fn frozen_loaded_config(config: Config) -> LoadedConfig {
    let mut sources = BTreeMap::new();
    for key in ["project", "modules", "layers"] {
        sources.insert(key.to_string(), ConfigSource::Declared);
    }
    LoadedConfig { config, sources }
}

fn format_history_status(
    result: &Result<svelo_engine::ArchitectureHistoryReport, svelo_engine::core::SveloError>,
) -> String {
    match result {
        Ok(report) if report.cancelled => format!(
            "Cancelled after {} points ({} cached, {} computed).",
            report.points.len(),
            report.cached_points,
            report.computed_points
        ),
        Ok(report) => format!(
            "{} points ({} cached, {} computed, {} skipped) · static imports only.",
            report.points.len(),
            report.cached_points,
            report.computed_points,
            report.skipped_points
        ),
        Err(err) => format!("History unavailable: {err}"),
    }
}

pub(super) fn format_blame_ui(
    area: &str,
    result: &Result<BlameReport, svelo_engine::core::SveloError>,
) -> BlameUiState {
    let report = match result {
        Ok(report) => report,
        Err(err) => {
            return BlameUiState {
                running: false,
                area: area.to_string(),
                summary: format!("Blame failed: {err}"),
                edge: String::new(),
                notes: String::new(),
            };
        }
    };
    let summary = match (report.status, &report.culprit) {
        (BlameStatus::Found, Some(c)) => format!(
            "{} · {} · {} · {} ({})",
            c.short_sha,
            c.date,
            c.author,
            c.subject,
            confidence_text(report.confidence)
        ),
        (BlameStatus::PreExisting, _) => {
            "Pre-existing: cycle already present at start of window.".into()
        }
        (BlameStatus::UncommittedOrAbsentAtHead, _) => {
            "Absent at HEAD (uncommitted change or compiler-only edge).".into()
        }
        _ => "Inconclusive within probe budget.".into(),
    };
    let edge = report
        .introducing_edges
        .first()
        .map(|e| format!("{} → {} ({}:{})", e.from, e.to, e.file, e.line))
        .unwrap_or_default();
    let mut notes: Vec<String> = Vec::new();
    if let Some(pred) = &report.predecessor_cycle {
        notes.push(format!(
            "Expanded from [{}] (+{}).",
            pred.nodes.join(", "),
            pred.added_nodes.join(", ")
        ));
    }
    if let Some(gap) = report.gaps.first() {
        notes.push(gap.clone());
    }
    notes.push("Static imports only (semantic unmeasured).".into());
    BlameUiState {
        running: false,
        area: area.to_string(),
        summary,
        edge,
        notes: notes.join(" · "),
    }
}

fn confidence_text(c: BlameConfidence) -> &'static str {
    match c {
        BlameConfidence::ExactTransition => "exact transition",
        BlameConfidence::BoundedRange => "bounded range",
        BlameConfidence::NotApplicable => "n/a",
    }
}

fn replace_token(
    slot: &'static std::thread::LocalKey<RefCell<Option<JobToken>>>,
    doc: DocId,
    generation: u64,
) -> JobToken {
    let token = JobToken::new(doc, generation);
    slot.with_borrow_mut(|current| {
        if let Some(prev) = current.replace(token.clone()) {
            prev.cancel.store(true, Ordering::Relaxed);
        }
    });
    token
}

fn clear_if_same(
    slot: &'static std::thread::LocalKey<RefCell<Option<JobToken>>>,
    token: &JobToken,
) {
    slot.with_borrow_mut(|current| {
        if current
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(&c.cancel, &token.cancel))
        {
            *current = None;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{HealthIndex, ReviewKpis};
    use svelo_engine::{
        BlameCommitInfo, BlameEdgeEvidence, BlameMode, BlameMonotonicity, GitHistoryEvidence,
        HISTORY_ORIGIN_GIT, Snapshot, history_config_hash, write_history_snapshot,
    };

    #[test]
    fn sparkline_deduplicates_and_filters_by_active_config_hash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_a = Config::default();
        let mut cfg_b = Config::default();
        cfg_b.modules.depth += 1;
        let hash_a = history_config_hash(&cfg_a, false);
        let hash_b = history_config_hash(&cfg_b, false);

        let snap = |ts: u64, sha: &str, hash: &str, score: f64| Snapshot {
            schema_version: 1,
            timestamp: ts,
            git_sha: sha[..7].to_string(),
            origin: Some(HISTORY_ORIGIN_GIT.into()),
            commit_sha: Some(sha.to_string()),
            config_hash: Some(hash.to_string()),
            review_kpis: Some(ReviewKpis {
                health: Some(HealthIndex {
                    score: Some(score),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let sha1 = "1".repeat(40);
        let sha2 = "2".repeat(40);
        write_history_snapshot(dir.path(), &snap(100, &sha1, &hash_a, 70.0)).unwrap();
        write_history_snapshot(dir.path(), &snap(200, &sha2, &hash_b, 99.0)).unwrap();
        let snaps = kpis::snapshots_for_config(dir.path(), &cfg_a);
        let pts = kpis::history_points(&snaps);
        assert_eq!(pts.len(), 1);
        assert_eq!(pts[0].score, 70.0);
    }

    #[test]
    fn stale_document_and_cancel_tokens_block_late_worker_results() {
        let tok = JobToken::new(7, 2);
        assert!(tok.should_apply(Some(7), 2));
        assert!(!tok.should_apply(Some(8), 2), "switched document must drop");
        assert!(
            !tok.should_apply(Some(7), 3),
            "newer analysis gen must drop"
        );
        tok.cancel.store(true, Ordering::Relaxed);
        assert!(!tok.should_apply(Some(7), 2), "cancelled job must drop");
    }

    #[test]
    fn formats_blame_report_with_commit_edge_confidence_and_gaps() {
        let report = BlameReport {
            schema_version: 1,
            definition: "architecture-blame/v1".into(),
            status: BlameStatus::Found,
            confidence: BlameConfidence::ExactTransition,
            monotonicity: BlameMonotonicity::AssumedMonotonic,
            mode: BlameMode::Binary,
            target: BlameTarget::CycleEdge {
                from: "b".into(),
                to: "a".into(),
            },
            semantic_status: "unmeasured".into(),
            to_ref: "HEAD".into(),
            to_commit: "a".repeat(40),
            commits_in_range: 5,
            probes_used: 3,
            cache_hits: 0,
            introduction_kind: None,
            culprit: Some(BlameCommitInfo {
                sha: "b".repeat(40),
                short_sha: "bbbbbbb".into(),
                author: "Alice".into(),
                email: "a@example.invalid".into(),
                timestamp: 1_700_000_000,
                date: "2026-02-01".into(),
                subject: "close cycle".into(),
                is_merge: false,
                parents: vec![],
                changed_files: vec!["src/b.ts".into()],
            }),
            merge_commit: None,
            parent_commit: None,
            introducing_edges: vec![BlameEdgeEvidence {
                from: "b".into(),
                to: "a".into(),
                file: "b.ts".into(),
                line: 3,
                raw: "import './a';".into(),
            }],
            predecessor_cycle: None,
            transitions: vec![],
            uncertain_commits: vec![],
            gaps: vec!["note gap".into()],
            evidence: GitHistoryEvidence::default(),
            limitations: vec![],
        };
        let ui = format_blame_ui("b", &Ok(report));
        assert!(ui.summary.contains("bbbbbbb") && ui.summary.contains("Alice"));
        assert!(ui.summary.contains("exact transition"));
        assert_eq!(ui.edge, "b → a (b.ts:3)");
        assert!(ui.notes.contains("note gap"));
    }
}
