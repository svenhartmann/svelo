//! Decision register (R19).
//!
//! The register is the project-owned record of how the team handled
//! findings: `.svelo/reviews.json`, a serde document of
//! [`svelo_core::ReviewDecision`] entries. `review-decision`, the MCP
//! `review_decisions` tool and `svelo review --decisions` all read and
//! write this one file. Writes are atomic (tmp file in the same directory +
//! rename) so a crash never leaves a half-written register, and a corrupt
//! file surfaces as an error with a hint — svelo never overwrites a
//! register it cannot read.
//!
//! Older versions kept review-session decisions in
//! `.svelo/review-decisions.json`. While that file exists, reads merge
//! its entries (register entries with the same id win); the next register
//! write stores them in `reviews.json` and deletes the old file. Read-only
//! paths never write.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use svelo_core::{DecisionKind, ReviewDecision, ReviewRegister, SveloError};
use svelo_flow_common::project_files::read_repo_file;

/// Register location relative to the project root.
pub const REGISTER_REL_PATH: &str = ".svelo/reviews.json";

/// Former location of review-session decisions; migrated on the next write.
pub const LEGACY_DECISIONS_REL_PATH: &str = ".svelo/review-decisions.json";

/// Absolute path of the register file for `root`.
pub fn register_path(root: &Path) -> PathBuf {
    root.join(REGISTER_REL_PATH)
}

fn error(message: impl std::fmt::Display) -> SveloError {
    SveloError::Analysis(format!("review register: {message}"))
}

fn corrupt(path: &Path, message: impl std::fmt::Display) -> SveloError {
    error(format!(
        "{}: {message} — repair or move the file aside, svelo never overwrites a corrupt register",
        path.display()
    ))
}

/// The document `review-decisions.json` held (schema version 1).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyDocument {
    schema_version: u32,
    #[allow(dead_code)]
    review_revision: String,
    #[allow(dead_code)]
    #[serde(default)]
    decision_revision: Option<String>,
    decisions: Vec<LegacyDecision>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyDecision {
    finding_id: String,
    finding_fingerprint: String,
    status: String,
    owner: String,
    reason: String,
    expires_on: Option<String>,
    #[serde(default)]
    links: Vec<String>,
}

/// The text of a register file, `None` when absent. Symlinks and files above
/// [`MAX_BYTES`] are errors. No walk session reaches the register, so the
/// cached read is never older than the last write.
fn read_register_file(root: &Path, relative: &str) -> Result<Option<String>, SveloError> {
    let failed = |e: &dyn std::fmt::Display| {
        error(format!("reading {}: {e}", root.join(relative).display()))
    };
    match read_repo_file(root, Path::new(relative), MAX_BYTES) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|e| failed(&e)),
        Err(io) if io.kind() == ErrorKind::NotFound => Ok(None),
        Err(io) => Err(failed(&io)),
    }
}

/// Decisions of a not yet migrated `review-decisions.json`; none when absent.
/// `open` becomes `defer`, `planned` becomes `fix`, `accepted_risk` becomes
/// `accept-risk`; the old file recorded no timestamp, so `ts` stays empty.
fn legacy_decisions(root: &Path) -> Result<Vec<ReviewDecision>, SveloError> {
    let path = root.join(LEGACY_DECISIONS_REL_PATH);
    let Some(text) = read_register_file(root, LEGACY_DECISIONS_REL_PATH)? else {
        return Ok(Vec::new());
    };
    let document: LegacyDocument = serde_json::from_str(&text).map_err(|e| corrupt(&path, e))?;
    if document.schema_version != 1 {
        return Err(corrupt(&path, "unsupported schema_version"));
    }
    document
        .decisions
        .into_iter()
        .map(|d| {
            let decision = match d.status.as_str() {
                "open" => DecisionKind::Defer,
                "planned" => DecisionKind::Fix,
                "accepted_risk" => DecisionKind::AcceptRisk,
                other => return Err(corrupt(&path, format!("unknown status {other:?}"))),
            };
            Ok(ReviewDecision {
                id: d.finding_id.clone(),
                finding_ref: d.finding_id,
                decision,
                adr_link: None,
                note: d.reason,
                author: d.owner,
                ts: String::new(),
                finding_fingerprint: Some(d.finding_fingerprint),
                expires_on: d.expires_on,
                links: d.links,
            })
        })
        .collect()
}

/// Read `.svelo/reviews.json` plus a not yet migrated
/// `review-decisions.json`; a missing file means an empty register,
/// corrupt content is an error (never silently replaced).
pub fn load_register(root: &Path) -> Result<ReviewRegister, SveloError> {
    let path = register_path(root);
    let mut register: ReviewRegister = match read_register_file(root, REGISTER_REL_PATH)? {
        Some(text) => serde_json::from_str(&text).map_err(|e| corrupt(&path, e))?,
        None => ReviewRegister::default(),
    };
    for decision in legacy_decisions(root)? {
        if !register.decisions.iter().any(|d| d.id == decision.id) {
            register.decisions.push(decision);
        }
    }
    Ok(register)
}

/// Write the register atomically below `.svelo` (no symlinked
/// directories) and retire a migrated `review-decisions.json`.
pub fn save_register(root: &Path, register: &ReviewRegister) -> Result<(), SveloError> {
    let text = serde_json::to_string_pretty(register)
        .map_err(|e| error(format!("serializing register: {e}")))?;
    let relative = Path::new(REGISTER_REL_PATH)
        .strip_prefix(".svelo")
        .expect("register lives in .svelo");
    svelo_flow_common::project_files::write_project_file(
        root,
        relative,
        format!("{text}\n").as_bytes(),
        true,
    )
    .map_err(|e| error(format!("writing {}: {e}", register_path(root).display())))?;
    match std::fs::remove_file(root.join(LEGACY_DECISIONS_REL_PATH)) {
        Ok(()) => Ok(()),
        Err(io) if io.kind() == ErrorKind::NotFound => Ok(()),
        Err(io) => Err(error(format!(
            "removing migrated {LEGACY_DECISIONS_REL_PATH}: {io}"
        ))),
    }
}

/// Unix seconds to `YYYY-MM-DDTHH:MM:SSZ` (proleptic Gregorian, UTC) —
/// the civil-from-days conversion, no date crate needed.
pub fn iso_from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem / 60) % 60,
        rem % 60
    )
}

/// Lock file that serializes load-modify-save of the register.
const LOCK_REL_PATH: &str = ".svelo/reviews.lock";

/// Take the exclusive register lock; it is released when the returned
/// file drops. Like `write_project_file`, the lock file is opened below
/// `.svelo` without following repository-controlled symlinks.
fn lock_register(root: &Path) -> Result<std::fs::File, SveloError> {
    let file = open_lock_file(root).map_err(|e| {
        error(format!(
            "opening {}: {e}",
            root.join(LOCK_REL_PATH).display()
        ))
    })?;
    file.lock()
        .map_err(|e| error(format!("locking {LOCK_REL_PATH}: {e}")))?;
    Ok(file)
}

#[cfg(unix)]
fn open_lock_file(root: &Path) -> std::io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, openat};
    let dir = svelo_flow_common::project_files::safe::open_project_directory(root)?;
    let name = Path::new(LOCK_REL_PATH)
        .file_name()
        .expect("lock path has a file name");
    // macOS was seen to answer a concurrent O_CREAT of the same name
    // with a transient ENOENT while the file exists; retry briefly.
    let mut attempt = 0;
    let fd = loop {
        match openat(
            &dir,
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::from_bits_retain(0o644),
        ) {
            Ok(fd) => break fd,
            Err(rustix::io::Errno::NOENT) if attempt < 3 => attempt += 1,
            Err(e) => return Err(e.into()),
        }
    };
    Ok(std::fs::File::from(fd))
}

#[cfg(not(unix))]
fn open_lock_file(root: &Path) -> std::io::Result<std::fs::File> {
    let dir = root.join(svelo_flow_common::project_files::PROJECT_DIR);
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let path = root.join(LOCK_REL_PATH);
    for checked in [&dir, &path] {
        match std::fs::symlink_metadata(checked) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::other("lock path is a symlink"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// True iff `date` is a strict proleptic Gregorian calendar date `YYYY-MM-DD`.
pub(crate) fn is_valid_iso_date(date: &str) -> bool {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |slice: &[u8]| slice.iter().all(u8::is_ascii_digit);
    if !digits(&b[0..4]) || !digits(&b[5..7]) || !digits(&b[8..10]) {
        return false;
    }
    let year: u32 = date[0..4].parse().unwrap_or(0);
    let month: u32 = date[5..7].parse().unwrap_or(0);
    let day: u32 = date[8..10].parse().unwrap_or(0);
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

/// True iff `link` is a non-empty ADR reference free of control, line-break,
/// zero-width, and bidi-override characters.
pub(crate) fn is_valid_adr_link(link: &str) -> bool {
    if link.trim().is_empty() {
        return false;
    }
    !link.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
            )
    })
}

/// `[review] adr_required_on_accept_risk` (R30): with the gate on, an
/// accepted risk without an ADR link is refused. The one rule for every
/// way a decision is recorded: CLI, MCP, the import and the desktop.
pub fn check_adr_gate(root: &Path, decisions: &[ReviewDecision]) -> Result<(), SveloError> {
    let invalid_expiry = decisions.iter().any(|d| {
        d.decision == DecisionKind::AcceptRisk
            && d.expires_on
                .as_deref()
                .is_some_and(|date| !is_valid_iso_date(date))
    });
    if invalid_expiry {
        return Err(SveloError::Analysis(
            "accept-risk expires_on must be a valid ISO calendar date (YYYY-MM-DD)".into(),
        ));
    }
    let fitness_missing = decisions.iter().any(|d| {
        d.decision == DecisionKind::AcceptRisk
            && d.finding_ref.starts_with("fitness:")
            && d.adr_link
                .as_deref()
                .is_none_or(|link| !is_valid_adr_link(link))
    });
    if fitness_missing {
        return Err(SveloError::Analysis(
            "accept-risk on a fitness rule finding (fitness:*) requires a valid non-empty adr_link (ADR 0032)".into(),
        ));
    }
    let goal_missing = decisions.iter().any(|d| {
        d.decision == DecisionKind::AcceptRisk
            && d.finding_ref.starts_with("goal:")
            && d.adr_link
                .as_deref()
                .is_none_or(|link| !is_valid_adr_link(link))
    });
    if goal_missing {
        return Err(SveloError::Analysis(
            "accept-risk on a quality goal finding (goal:*) requires a valid non-empty adr_link (ADR 0003)".into(),
        ));
    }
    let missing = decisions.iter().any(|d| {
        d.decision == DecisionKind::AcceptRisk
            && d.adr_link
                .as_deref()
                .is_none_or(|link| !is_valid_adr_link(link))
    });
    if missing
        && crate::config::load_config(None, root)?
            .config
            .review
            .adr_required_on_accept_risk
    {
        return Err(SveloError::Analysis(
            "[review] adr_required_on_accept_risk is set: an accept-risk decision needs a valid ADR link"
                .into(),
        ));
    }
    Ok(())
}

/// Load, upsert the decision by id and persist; returns the register
/// as stored. An exclusive lock on `.svelo/reviews.lock` keeps two
/// concurrent writers (e.g. two MCP sessions) from losing an entry.
pub fn upsert_decision(
    root: &Path,
    decision: ReviewDecision,
) -> Result<ReviewRegister, SveloError> {
    check_adr_gate(root, std::slice::from_ref(&decision))?;
    let _lock = lock_register(root)?;
    let mut register = load_register(root)?;
    register.upsert(decision);
    save_register(root, &register)?;
    Ok(register)
}

/// Errors of the review import carry the review prefix, as before.
fn review_error(message: impl std::fmt::Display) -> SveloError {
    SveloError::Analysis(format!("architecture review: {message}"))
}
/// The decision import document (`svelo review --decisions`).
pub(crate) const IMPORT_SCHEMA: u32 = 2;
/// Bound for decision-state reads; matches the review session.
const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// The document `svelo review --decisions` imports: register entries bound to findings of one review revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewDecisionImport {
    pub schema_version: u32,
    pub review_revision: String,
    #[serde(default)]
    pub decision_revision: Option<String>,
    pub decisions: Vec<ReviewDecision>,
}
impl ReviewDecisionImport {
    /// The document belongs to this review and to its decision state.
    pub(crate) fn check(
        &self,
        revision: &str,
        decision_fingerprint: &str,
    ) -> Result<(), SveloError> {
        if self.schema_version != IMPORT_SCHEMA
            || !crate::evidence_import::valid_hash(&self.review_revision)
        {
            return Err(review_error(
                "invalid decision document version or review revision; export again from the current review",
            ));
        }
        if self.review_revision != revision {
            return Err(review_error(
                "decision document belongs to a different review revision; regenerate and review the current evidence",
            ));
        }
        if self.decision_revision.as_deref() != Some(decision_fingerprint)
            && (decision_fingerprint != NO_DECISION_FILE || self.decision_revision.is_some())
        {
            return Err(review_error(
                "decision export is based on an older decision revision; export again from the current review",
            ));
        }
        Ok(())
    }
}
/// Identity of the decision state: the register plus a not yet migrated
/// `review-decisions.json` (see `review_register`).
pub(crate) fn decisions_fingerprint(root: &Path) -> String {
    let register = crate::evidence_import::file_fingerprint(root, REGISTER_REL_PATH, MAX_BYTES);
    let legacy =
        crate::evidence_import::file_fingerprint(root, LEGACY_DECISIONS_REL_PATH, MAX_BYTES);
    if legacy == NO_DECISION_FILE {
        register
    } else {
        format!("{register}+{legacy}")
    }
}
pub(crate) const NO_DECISION_FILE: &str = "unavailable:NotFound";
/// The review disposition a decision kind stands for.
pub(crate) fn review_disposition(kind: DecisionKind) -> &'static str {
    match kind {
        DecisionKind::Fix => "planned",
        DecisionKind::Defer => "deferred",
        DecisionKind::AcceptRisk => "accepted_risk",
    }
}
/// The import replaces the review-bound entries; decisions recorded with
/// `review-decision` or MCP stay in the register. The decision state must
/// still match `expected_fingerprint` once the lock is held, so nothing
/// recorded since review generation is overwritten.
pub(crate) fn replace_review_decisions(
    root: &Path,
    decisions: &[ReviewDecision],
    expected_fingerprint: &str,
) -> Result<(), SveloError> {
    let _lock = lock_register(root)?;
    if decisions_fingerprint(root) != expected_fingerprint {
        return Err(review_error(
            "decisions changed since review generation; reload before importing",
        ));
    }
    let mut register = load_register(root)?;
    register
        .decisions
        .retain(|d| d.finding_fingerprint.is_none());
    for d in decisions {
        register.upsert(d.clone());
    }
    save_register(root, &register)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_civil_from_unix_is_exact() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(951_868_800), "2000-03-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_767_225_600), "2026-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(42_611), "1970-01-01T11:50:11Z");
    }

    #[test]
    fn register_path_points_into_svelo_dir() {
        assert_eq!(
            register_path(Path::new("/proj")),
            PathBuf::from("/proj/.svelo/reviews.json")
        );
    }

    #[test]
    fn signature_is_stable() {
        let _: fn(&Path) -> Result<ReviewRegister, SveloError> = load_register;
        let _: fn(&Path, &ReviewRegister) -> Result<(), SveloError> = save_register;
        let _: fn(&Path, ReviewDecision) -> Result<ReviewRegister, SveloError> = upsert_decision;
    }

    fn decision(id: &str, finding: &str) -> ReviewDecision {
        ReviewDecision {
            id: id.to_string(),
            finding_ref: finding.to_string(),
            decision: svelo_core::DecisionKind::Defer,
            adr_link: None,
            note: "later".to_string(),
            author: "sven".to_string(),
            ts: "2026-10-30T09:00:00Z".to_string(),
            ..Default::default()
        }
    }

    /// Two MCP sessions recording different decisions at once: without
    /// a lock both load the same register and the later save drops the
    /// other session's entry.
    #[test]
    fn concurrent_upserts_keep_every_decision() {
        const PER_THREAD: usize = 40;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let workers: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|prefix| {
                let root = root.clone();
                std::thread::spawn(move || {
                    for i in 0..PER_THREAD {
                        let id = format!("{prefix}-{i}");
                        upsert_decision(&root, decision(&id, &id)).expect("upsert");
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("worker");
        }
        let register = load_register(&root).expect("load");
        assert_eq!(register.decisions.len(), 2 * PER_THREAD);
    }

    /// A decision recorded (e.g. via MCP) after the review fingerprint was
    /// taken must make the import refuse instead of deleting it.
    #[test]
    fn import_refuses_when_register_changed_after_generation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let generated = decisions_fingerprint(dir.path());
        let late = ReviewDecision {
            finding_fingerprint: Some("fp".into()),
            ..decision("late", "scc-1")
        };
        upsert_decision(dir.path(), late).expect("record between generation and import");
        let err = replace_review_decisions(dir.path(), &[], &generated)
            .expect_err("stale import must refuse");
        assert!(
            err.to_string()
                .contains("decisions changed since review generation")
        );
        let register = load_register(dir.path()).expect("load");
        assert!(register.decisions.iter().any(|d| d.id == "late"));
    }

    #[test]
    fn missing_file_reads_as_empty_register() {
        let dir = tempfile::tempdir().expect("tempdir");
        let register = load_register(dir.path()).expect("missing is empty, not an error");
        assert_eq!(register, ReviewRegister::default());
    }

    #[test]
    fn save_and_load_round_trip_in_tempdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut register = ReviewRegister {
            version: 1,
            decisions: Vec::new(),
        };
        register.upsert(decision("d-1", "scc-3"));
        save_register(dir.path(), &register).expect("save");
        assert!(register_path(dir.path()).is_file(), "file lands in .svelo/");
        assert_eq!(load_register(dir.path()).expect("load"), register);
    }

    #[test]
    fn upsert_of_same_id_replaces_instead_of_duplicating() {
        let dir = tempfile::tempdir().expect("tempdir");
        upsert_decision(dir.path(), decision("d-1", "scc-3")).expect("first record");
        let mut replacement = decision("d-1", "scc-3");
        replacement.decision = svelo_core::DecisionKind::AcceptRisk;
        let register = upsert_decision(dir.path(), replacement).expect("re-record");
        assert_eq!(register.decisions.len(), 1, "same id never duplicates");
        assert_eq!(
            register.decision_for("scc-3").expect("present").decision,
            svelo_core::DecisionKind::AcceptRisk
        );
        // And the file on disk agrees with the returned register.
        assert_eq!(load_register(dir.path()).expect("load"), register);
    }

    #[test]
    fn corrupt_file_is_an_error_with_hint_and_stays_untouched() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join(".svelo")).expect("dir");
        let path = register_path(dir.path());
        std::fs::write(&path, "{ not json").expect("write corrupt");
        let err = load_register(dir.path()).expect_err("corrupt must error");
        let message = err.to_string();
        assert!(
            message.contains("corrupt") || message.contains("repair"),
            "{message}"
        );
        // The load attempt must not have touched the file.
        assert_eq!(
            std::fs::read_to_string(&path).expect("still there"),
            "{ not json"
        );
    }
}
