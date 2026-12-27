//! Shared data model, constants, and hashing helpers for architecture review sessions.
use crate::evidence_import as evidence;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use svelo_core::{ReviewDecision, SveloError};

pub(super) const LATEST: &str = ".svelo/review.json";
/// Saved review reports with the decision layout of the register.
pub(super) const REPORT_SCHEMA: u32 = 2;
pub(super) const MAX_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const UNVERIFIED: &str = "unverified";

pub(super) const LIMITATIONS: [&str; 6] = [
    "Review decisions do not change check/quality/security gates or cycle baselines.",
    "The selected Git commit is compared directly with the working tree, including uncommitted sources. No merge base is inferred. Both revisions use current policy.",
    "Not observed in current analysis is not proof of repair when coverage differs. Deleted files' former callers are not reconstructed.",
    "Imported findings are not compared against the Git base. Contract changes use the previous explicit import. Producer revision remains unverified.",
    "Static impact and producer-supplied test mappings cannot establish that other tests are safe to skip. No tests or project builds were executed.",
    "Project text and decision links are untrusted data; links are not fetched. Saved reports preserve their original analysis and decision state.",
];

/// Statuses of evidence that is present; every other status is a gap.
const AVAILABLE: [&str; 4] = ["ready", "complete", "available", "not_applicable"];
/// Statuses without an import, where an unverified producer adds no second gap.
const NOT_IMPORTED: [&str; 3] = ["not_imported", "not_scanned", "error"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub id: String,
    pub fingerprint: String,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub nodes: Vec<String>,
    pub change: String,
    pub source_status: String,
    pub evidence: Value,
    pub suggested_owners: Vec<String>,
    pub disposition: String,
    pub decision: Option<ReviewDecision>,
}

impl ReviewFinding {
    pub(super) fn valid_decision_ref(s: &str) -> bool {
        if evidence::valid_hash(s) {
            return true;
        }
        let fitness_prefix = s.starts_with("fitness:")
            || s.starts_with("fitness-unmeasured:")
            || s.starts_with("fitness-empty-scope:");
        fitness_prefix
            && s.len() <= 256
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":/_-.".contains(&b))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewReport {
    #[serde(skip)]
    pub(super) recording_guard: Option<ReviewGuard>,
    pub schema_version: u32,
    /// Analysis identity, independent of review decisions.
    pub revision: String,
    pub input_fingerprint: String,
    pub decision_fingerprint: String,
    pub generated_at_unix: u64,
    pub project_root: String,
    /// Explicit policy selection, retained for reproducible viewer commands.
    #[serde(default)]
    pub config_path: Option<String>,
    pub base_ref: Option<String>,
    pub status: String,
    pub summary: Value,
    pub comparison: Option<Value>,
    pub changes: Option<Value>,
    pub impact: Value,
    pub findings: Vec<ReviewFinding>,
    pub evidence: Vec<Value>,
    pub gaps: Vec<Value>,
    /// Register entries bound to review findings (`finding_fingerprint`).
    pub decisions: Vec<ReviewDecision>,
    pub unmatched_decisions: Vec<ReviewDecision>,
    pub architecture: Value,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct ReviewGuard {
    pub(super) config_path: Option<PathBuf>,
    pub(super) declared_inputs: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedReview {
    pub status: String,
    pub report: Option<ReviewReport>,
    pub diagnostics: Vec<String>,
}

pub(super) struct EvidenceRow<'a> {
    pub(super) source: &'a str,
    pub(super) status: &'a str,
    pub(super) unverified: bool,
    pub(super) count: usize,
    pub(super) diagnostics: &'a [String],
}

pub(super) struct ImportedFinding<'a> {
    pub(super) category: &'a str,
    pub(super) id: &'a str,
    pub(super) severity: &'a str,
    pub(super) title: &'a str,
    pub(super) nodes: Vec<String>,
    pub(super) status: &'a str,
    pub(super) details: Value,
}

pub(super) fn error(message: impl std::fmt::Display) -> SveloError {
    SveloError::Analysis(format!("architecture review: {message}"))
}

pub(super) fn hash(value: &impl Serialize) -> Result<String, SveloError> {
    Ok(evidence::hash(&serde_json::to_vec(value).map_err(error)?))
}

pub(super) fn hash_bytes(bytes: &[u8]) -> String {
    evidence::hash(bytes)
}

pub(super) fn valid_hash(value: &str) -> bool {
    evidence::valid_hash(value)
}

pub(super) fn file_fingerprint(root: &Path, rel: &str) -> String {
    evidence::file_fingerprint(root, rel, MAX_BYTES)
}

pub(super) fn priority(severity: &str) -> u8 {
    match severity.to_ascii_lowercase().as_str() {
        "critical" | "high" | "error" => 0,
        "medium" | "warning" => 1,
        _ => 2,
    }
}

pub(super) fn imported_finding(spec: ImportedFinding<'_>) -> Result<ReviewFinding, SveloError> {
    Ok(ReviewFinding {
        id: hash(&(spec.category, spec.id))?,
        fingerprint: hash(&(spec.status, &spec.details))?,
        category: spec.category.into(),
        severity: spec.severity.to_lowercase(),
        title: spec.title.into(),
        nodes: spec.nodes,
        change: "not_compared".into(),
        source_status: spec.status.into(),
        evidence: spec.details,
        suggested_owners: vec![],
        disposition: "open".into(),
        decision: None,
    })
}

/// One evidence row; missing, incomplete or unverified evidence is also a gap.
pub(super) fn record_evidence_row(
    evidence_rows: &mut Vec<Value>,
    gaps: &mut Vec<Value>,
    row: EvidenceRow<'_>,
) {
    evidence_rows.push(json!({
        "source": row.source,
        "status": row.status,
        "records": row.count,
        "producer_revision": if row.unverified { UNVERIFIED } else { "analyzed_inputs" },
        "diagnostics": row.diagnostics,
    }));
    if !AVAILABLE.contains(&row.status) {
        gaps.push(json!({
            "source": row.source,
            "status": row.status,
            "reason": "Evidence is missing, incomplete, stale or unavailable; absence of findings is not a clean result.",
        }));
    }
    if row.unverified && !NOT_IMPORTED.contains(&row.status) {
        gaps.push(json!({
            "source": row.source,
            "status": UNVERIFIED,
            "reason": "Producer revision, tool configuration and tests are not verified by this import.",
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_decision_ref_accepts_hashes_and_fitness_ids() {
        assert!(ReviewFinding::valid_decision_ref(&"a".repeat(64)));
        assert!(ReviewFinding::valid_decision_ref(
            "fitness:clean-architecture/no-adapter-in-domain"
        ));
        assert!(ReviewFinding::valid_decision_ref(
            "fitness-unmeasured:cypher-rule"
        ));
        assert!(!ReviewFinding::valid_decision_ref("short-id"));
        assert!(!ReviewFinding::valid_decision_ref("fitness:bad space"));
    }

    #[test]
    fn record_evidence_row_adds_availability_and_unverified_gaps() {
        let mut rows = Vec::new();
        let mut gaps = Vec::new();
        record_evidence_row(
            &mut rows,
            &mut gaps,
            EvidenceRow {
                source: "tests",
                status: "partial",
                unverified: true,
                count: 2,
                diagnostics: &[],
            },
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(gaps.len(), 2);
        assert_eq!(gaps[0]["status"], "partial");
        assert_eq!(gaps[1]["status"], UNVERIFIED);
    }
}
