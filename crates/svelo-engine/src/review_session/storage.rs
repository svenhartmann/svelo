//! Input fingerprinting, freshness guards, and persistence for saved reviews.
use super::decisions::{decisions_fingerprint, has_expired_exception};
use super::impact::{pattern_fingerprint, source_and_base_fingerprint};
use super::model::{
    LATEST, MAX_BYTES, REPORT_SCHEMA, ReviewReport, SavedReview, error, file_fingerprint, hash,
    hash_bytes, valid_hash,
};
use super::quality_evidence::quality_fingerprints;
use super::service_evidence::{analyze_services, service_fingerprints};
use super::structural::ownership_fingerprints;
use crate::config::LoadedConfig;
use serde_json::{Value, json};
use std::path::Path;
use svelo_core::{CanonicalPath, ServiceTopology, SveloError};

/// Expiry can change the live review even when no file was edited.
pub(super) fn review_session_fingerprint(root: &Path, now: u64) -> String {
    format!(
        "{}:{}:{}",
        file_fingerprint(root, LATEST),
        decisions_fingerprint(root),
        now / 86_400
    )
}

pub(super) fn inputs(
    root: &Path,
    loaded: &LoadedConfig,
    base: Option<&str>,
    precomputed_services: Option<&ServiceTopology>,
) -> Result<String, SveloError> {
    let owned_services;
    let services = match precomputed_services {
        Some(existing) => existing,
        None => {
            owned_services = analyze_services(root)?;
            &owned_services
        }
    };
    let (source, base_commit) = source_and_base_fingerprint(root, loaded, base)?;
    let ownership = ownership_fingerprints(root)?;
    let service_fp = service_fingerprints(root, &loaded.config)?;
    let quality_fp = quality_fingerprints(root);
    let pattern_contracts = pattern_fingerprint(root, &loaded.config);
    hash(&json!({
        "definition": "architecture-review/v3",
        "version": env!("CARGO_PKG_VERSION"),
        "source": source,
        "ownership": ownership,
        "services": services,
        "security": service_fp.security,
        "security_snapshot": service_fp.security_snapshot,
        "coverage": quality_fp.coverage,
        "quality": quality_fp.quality,
        "tests": quality_fp.tests,
        "mutations": quality_fp.mutations,
        "duplicates": quality_fp.duplicates,
        "pattern_contracts": pattern_contracts,
        "contracts": service_fp.contracts,
        "base_commit": base_commit,
    }))
}

pub(super) fn ensure_unchanged(
    root: &Path,
    config_path: Option<&Path>,
    base: Option<&str>,
    before: &str,
    decision_fp: &str,
) -> Result<(), SveloError> {
    let declared = crate::config::load_config(config_path, root)?;
    if before != inputs(root, &declared, base, None)? || decision_fp != decisions_fingerprint(root)
    {
        return Err(error(
            "inputs changed during review; retry before recording decisions",
        ));
    }
    Ok(())
}

pub(super) fn assert_current(root: &Path, report: &ReviewReport) -> Result<(), SveloError> {
    let guard = report.recording_guard.as_ref().ok_or_else(|| {
        error("generate a current review before recording it or importing decisions")
    })?;
    let root = root.canonical()?;
    let loaded = crate::config::load_config(guard.config_path.as_deref(), &root)?;
    if root.to_string_lossy() != report.project_root
        || inputs(&root, &loaded, report.base_ref.as_deref(), None)? != guard.declared_inputs
    {
        return Err(error(
            "source, policy, base reference or evidence changed after review generation",
        ));
    }
    if decisions_fingerprint(&root) != report.decision_fingerprint {
        return Err(error(
            "decisions changed since review generation; reload before recording",
        ));
    }
    Ok(())
}

pub(super) fn save_review(root: &Path, report: &ReviewReport) -> Result<(), SveloError> {
    assert_current(root, report)?;
    let bytes = serde_json::to_vec_pretty(report).map_err(error)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(error("review exceeds 32 MiB; narrow the project scope"));
    }
    let name = format!("reviews/{}.json", hash_bytes(&bytes));
    match svelo_flow_common::project_files::write_project_file(
        root,
        Path::new(&name),
        &bytes,
        false,
    ) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = svelo_flow_common::project_files::read_repo_file(
                root,
                &Path::new(".svelo").join(&name),
                MAX_BYTES,
            )?;
            if existing != bytes {
                return Err(error(
                    "immutable review record already exists with different content",
                ));
            }
        }
        Err(e) => return Err(e.into()),
    }
    svelo_flow_common::project_files::write_project_file(
        root,
        Path::new("review.json"),
        &bytes,
        true,
    )?;
    Ok(())
}

/// The supplied configuration must be the effective current analysis config.
pub(super) fn read_saved_review(root: &Path, loaded: &LoadedConfig, now: u64) -> SavedReview {
    read_saved_review_inner(root, loaded, now).unwrap_or_else(|e| SavedReview {
        status: "error".into(),
        report: None,
        diagnostics: vec![e.to_string()],
    })
}

fn read_saved_review_inner(
    root: &Path,
    loaded: &LoadedConfig,
    now: u64,
) -> Result<SavedReview, SveloError> {
    let bytes = match svelo_flow_common::project_files::read_repo_file(
        root,
        Path::new(LATEST),
        MAX_BYTES,
    ) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SavedReview {
                status: "not_recorded".into(),
                report: None,
                diagnostics: vec![],
            });
        }
        Err(e) => return Err(e.into()),
    };
    let report = parse_saved_review(&bytes)?;
    let root = root.canonical()?;
    let diagnostics = saved_review_diagnostics(&root, loaded, &report, now);
    Ok(SavedReview {
        status: if diagnostics.is_empty() {
            "current"
        } else {
            "stale"
        }
        .into(),
        report: Some(report),
        diagnostics,
    })
}

fn saved_review_diagnostics(
    root: &Path,
    loaded: &LoadedConfig,
    report: &ReviewReport,
    now: u64,
) -> Vec<String> {
    let mut diagnostics = vec![];
    if root.to_string_lossy() != report.project_root {
        diagnostics.push("Review was recorded for another project root.".into());
    }
    match inputs(root, loaded, report.base_ref.as_deref(), None) {
        Ok(current) if current == report.input_fingerprint => {}
        Ok(_) => diagnostics
            .push("Source, policy, base reference or evidence changed since this review.".into()),
        Err(e) => diagnostics.push(format!("Current inputs could not be verified: {e}")),
    }
    if decisions_fingerprint(root) != report.decision_fingerprint {
        diagnostics.push("Decisions changed since this review.".into());
    }
    if has_expired_exception(report, now) {
        diagnostics.push("A recorded exception has expired; generate a new review.".into());
    }
    diagnostics
}

/// A saved report of the current layout with a valid identity.
fn parse_saved_review(bytes: &[u8]) -> Result<ReviewReport, SveloError> {
    let value: Value = serde_json::from_slice(bytes).map_err(error)?;
    if value["schema_version"] == 1 {
        return Err(error(
            "saved review predates the shared decision register; generate a new review",
        ));
    }
    let report: ReviewReport = serde_json::from_value(value).map_err(error)?;
    if report.schema_version != REPORT_SCHEMA
        || !valid_hash(&report.revision)
        || !valid_hash(&report.input_fingerprint)
    {
        return Err(error("invalid saved review identity or version"));
    }
    Ok(report)
}
