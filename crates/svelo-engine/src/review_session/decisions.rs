//! Review decision register loading, validation, evaluation, expiry, and import.
use super::model::{MAX_BYTES, ReviewFinding, ReviewReport, error, valid_hash};
use crate::evidence_import as evidence;
#[cfg(test)]
pub(super) use crate::review_register::IMPORT_SCHEMA;
pub use crate::review_register::ReviewDecisionImport;
use crate::review_register::review_disposition as disposition;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::{DecisionKind, ReviewDecision, SveloError};

pub(super) fn decisions_fingerprint(root: &Path) -> String {
    crate::review_register::decisions_fingerprint(root)
}

pub(super) fn read_decision_input(root: &Path, path: &Path) -> Result<Vec<u8>, SveloError> {
    evidence::read_input(root, path)
}

/// Register entries bound to review findings; other entries (recorded with
/// `review-decision` or MCP for report findings) are not review decisions.
pub(super) fn load_decisions(root: &Path) -> Result<Vec<ReviewDecision>, SveloError> {
    let bound: Vec<_> = crate::review_register::load_register(root)?
        .decisions
        .into_iter()
        .filter(|d| d.finding_fingerprint.is_some())
        .collect();
    validate_decisions(&bound)?;
    Ok(bound)
}

pub(super) fn apply_decisions_checked(
    root: &Path,
    report: &mut ReviewReport,
    bytes: &[u8],
    now: u64,
) -> Result<(), SveloError> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(error("decision document exceeds 32 MiB"));
    }
    let mut document: ReviewDecisionImport = serde_json::from_slice(bytes).map_err(error)?;
    validate_decisions(&document.decisions)?;
    crate::review_register::check_adr_gate(root, &document.decisions)?;
    document.check(&report.revision, &report.decision_fingerprint)?;
    stamp_and_check_new_decisions(report, &mut document.decisions, now)?;
    crate::review_register::replace_review_decisions(
        root,
        &document.decisions,
        &report.decision_fingerprint,
    )?;
    report.decision_fingerprint = decisions_fingerprint(root);
    report.decisions = document.decisions;
    evaluate_decisions(report, now);
    Ok(())
}

pub(super) fn evaluate_decisions(report: &mut ReviewReport, now: u64) {
    let by_id: BTreeMap<_, _> = report
        .decisions
        .iter()
        .map(|d| (d.finding_ref.as_str(), d))
        .collect();
    let mut observed = BTreeSet::new();
    for f in &mut report.findings {
        observed.insert(f.id.clone());
        f.decision = by_id.get(f.id.as_str()).map(|d| (*d).clone());
        f.disposition = finding_disposition(f, now).into();
    }
    report.unmatched_decisions = report
        .decisions
        .iter()
        .filter(|d| !observed.contains(&d.finding_ref))
        .cloned()
        .collect();
    let open = report
        .findings
        .iter()
        .filter(|f| !matches!(f.disposition.as_str(), "accepted_risk" | "not_observed"))
        .count();
    let accepted = report
        .findings
        .iter()
        .filter(|f| f.disposition == "accepted_risk")
        .count();
    report.status = if open > 0 {
        "needs_review"
    } else {
        "no_open_findings"
    }
    .into();
    report.summary = json!({
        "findings": report.findings.len(),
        "open": open,
        "accepted_risk": accepted,
        "expired": report.findings.iter().filter(|f| f.disposition == "expired").count(),
        "changed_decisions": report.findings.iter().filter(|f| f.disposition == "changed").count(),
        "not_observed": report.findings.iter().filter(|f| f.disposition == "not_observed").count(),
        "evidence_gaps": report.gaps.len(),
        "unmatched_decisions": report.unmatched_decisions.len(),
        "evidence_status": if report.gaps.is_empty() { "available" } else { "incomplete" },
    });
}

pub(super) fn has_expired_exception(report: &ReviewReport, now: u64) -> bool {
    report.findings.iter().any(|f| {
        f.disposition == "accepted_risk"
            && f.decision
                .as_ref()
                .and_then(|d| d.expires_on.as_ref())
                .is_some_and(|date| is_expired(date, now))
    })
}

fn finding_disposition(f: &ReviewFinding, now: u64) -> &'static str {
    if f.change == "not_observed_in_current" {
        return "not_observed";
    }
    let Some(d) = &f.decision else {
        return "open";
    };
    if d.finding_fingerprint.as_deref() != Some(f.fingerprint.as_str()) {
        "changed"
    } else if d
        .expires_on
        .as_ref()
        .is_some_and(|date| is_expired(date, now))
    {
        "expired"
    } else {
        disposition(d.decision)
    }
}

fn is_expired(date: &str, now: u64) -> bool {
    expiry_day(date).is_ok_and(|day| now / 86_400 > day)
}

fn validate_decisions(decisions: &[ReviewDecision]) -> Result<(), SveloError> {
    if decisions.len() > 10_000 {
        return Err(error("too many review decisions"));
    }
    let mut ids = BTreeSet::new();
    for d in decisions {
        validate_decision(d, &mut ids)?;
    }
    Ok(())
}

fn validate_decision<'a>(
    d: &'a ReviewDecision,
    ids: &mut BTreeSet<&'a String>,
) -> Result<(), SveloError> {
    if !ReviewFinding::valid_decision_ref(&d.finding_ref)
        || d.id != d.finding_ref
        || !d.finding_fingerprint.as_deref().is_some_and(valid_hash)
        || !ids.insert(&d.finding_ref)
    {
        return Err(error(
            "decision identities must be unique SHA-256 finding values with a fingerprint",
        ));
    }
    validate_decision_fields(d)?;
    if d.decision == DecisionKind::AcceptRisk && d.expires_on.is_none() {
        return Err(error(
            "accept-risk requires expires_on (YYYY-MM-DD, inclusive UTC date)",
        ));
    }
    if let Some(date) = &d.expires_on {
        expiry_day(date)?;
    }
    Ok(())
}

fn validate_decision_fields(d: &ReviewDecision) -> Result<(), SveloError> {
    if d.author.trim().is_empty()
        || d.author.len() > 256
        || d.note.trim().is_empty()
        || d.note.len() > 8192
    {
        return Err(error("every decision needs an author and a note"));
    }
    if d.links.len() > 20
        || d.links
            .iter()
            .any(|s| s.len() > 4096 || s.chars().any(char::is_control))
    {
        return Err(error("decision links exceed the supported size"));
    }
    Ok(())
}

/// New or edited decisions need current observed evidence and an unexpired
/// date; they get the import time when the export carries no timestamp.
fn stamp_and_check_new_decisions(
    report: &ReviewReport,
    decisions: &mut [ReviewDecision],
    now: u64,
) -> Result<(), SveloError> {
    let findings: BTreeMap<_, _> = report.findings.iter().map(|f| (f.id.as_str(), f)).collect();
    for d in decisions
        .iter_mut()
        .filter(|d| !report.decisions.contains(d))
    {
        let Some(f) = findings.get(d.finding_ref.as_str()) else {
            return Err(error("decision refers to an unknown finding"));
        };
        let expired = d.expires_on.as_ref().is_some_and(|s| is_expired(s, now));
        if d.finding_fingerprint.as_deref() != Some(f.fingerprint.as_str())
            || f.disposition == "not_observed"
            || expired
        {
            return Err(error(
                "new decisions require current observed evidence and an unexpired date",
            ));
        }
        if d.ts.is_empty() {
            d.ts = crate::review_register::iso_from_unix(now);
        }
    }
    Ok(())
}

/// A strict Gregorian date, interpreted as an inclusive UTC day.
fn expiry_day(date: &str) -> Result<u64, SveloError> {
    if date.len() != 10
        || date.as_bytes()[4] != b'-'
        || date.as_bytes()[7] != b'-'
        || !date
            .bytes()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return Err(error("expiry must be YYYY-MM-DD"));
    }
    let year: u64 = date[..4].parse().map_err(error)?;
    let month: usize = date[5..7].parse().map_err(error)?;
    let day: u64 = date[8..].parse().map_err(error)?;
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let months = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > months[month - 1]
    {
        return Err(error("expiry is not a valid date from 1970 to 9999"));
    }
    let prior = year - 1;
    let days = 365 * (year - 1970) + (prior / 4 - prior / 100 + prior / 400)
        - (1969 / 4 - 1969 / 100 + 1969 / 400);
    Ok(days + months[..month - 1].iter().sum::<u64>() + day - 1)
}
