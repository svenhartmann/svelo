//! Explicit architecture reviews join existing observations without changing CI policy.
mod decisions;
mod impact;
mod model;
mod quality_evidence;
mod service_evidence;
mod storage;
mod structural;

use crate::config::LoadedConfig;
use crate::effective::AnalysisRun;
pub use decisions::ReviewDecisionImport;
pub use model::{ReviewFinding, ReviewReport, SavedReview};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use svelo_core::{CanonicalPath, Graph, ReviewDecision, ServiceTopology, SveloError};

/// Expiry can change the live review even when no file was edited.
pub fn review_session_fingerprint(root: &Path, now: u64) -> String {
    storage::review_session_fingerprint(root, now)
}

/// Generate one report. Tests, scanners and project builds are not launched.
/// Decisions and review records are written only through the explicit functions.
pub fn generate_review(
    root: &Path,
    config_path: Option<&Path>,
    base: Option<&str>,
    now: u64,
) -> Result<(ReviewReport, AnalysisRun), SveloError> {
    if base.is_some_and(|b| b.is_empty() || b.len() > 4096 || b.contains('\0')) {
        return Err(model::error(
            "base must be a nonempty Git reference of at most 4096 bytes",
        ));
    }
    let root = root.canonical()?;
    let declared = crate::config::load_config(config_path, &root)?;
    let services = service_evidence::analyze_services(&root)?;
    let request = ReviewRequest {
        before: storage::inputs(&root, &declared, base, Some(&services))?,
        decision_fingerprint: decisions::decisions_fingerprint(&root),
        root,
        config_path,
        base,
        now,
    };
    let saved_decisions = decisions::load_decisions(&request.root)?;
    let run = crate::effective::analyze_run_quiet(
        &request.root,
        &declared,
        crate::pipeline::Level::Module,
    )?;
    let mut report = assemble(&request, &run, saved_decisions, services)?;
    decisions::evaluate_decisions(&mut report, now);
    storage::ensure_unchanged(
        &request.root,
        request.config_path,
        request.base,
        &request.before,
        &request.decision_fingerprint,
    )?;
    Ok((report, run))
}

/// Replace explicit decisions only after validating the complete document.
pub fn import_review_decisions(
    root: &Path,
    report: &mut ReviewReport,
    path: &Path,
    now: u64,
) -> Result<(), SveloError> {
    let bytes = decisions::read_decision_input(root, path)?;
    apply_review_decisions(root, report, &bytes, now)
}

/// Import already-read decision bytes with the same validation as the CLI.
pub fn apply_review_decisions(
    root: &Path,
    report: &mut ReviewReport,
    bytes: &[u8],
    now: u64,
) -> Result<(), SveloError> {
    storage::assert_current(root, report)?;
    decisions::apply_decisions_checked(root, report, bytes, now)
}

pub fn save_review(root: &Path, report: &ReviewReport) -> Result<(), SveloError> {
    storage::save_review(root, report)
}

/// The supplied configuration must be the effective current analysis config.
pub fn read_saved_review(root: &Path, loaded: &LoadedConfig, now: u64) -> SavedReview {
    storage::read_saved_review(root, loaded, now)
}

/// What one review was asked for, and what must still hold when it is reported.
struct ReviewRequest<'a> {
    root: PathBuf,
    config_path: Option<&'a Path>,
    base: Option<&'a str>,
    now: u64,
    /// Declared inputs before analysis.
    before: String,
    decision_fingerprint: String,
}

struct AssembledSections {
    compared: Option<Value>,
    changes: Option<Value>,
    impact: Value,
    findings: Vec<ReviewFinding>,
    evidence: Vec<Value>,
    gaps: Vec<Value>,
    decisions: Vec<ReviewDecision>,
    architecture: Value,
    owners: Value,
}

/// The review phases in order; decisions are evaluated by the caller.
fn assemble(
    request: &ReviewRequest<'_>,
    run: &AnalysisRun,
    saved_decisions: Vec<ReviewDecision>,
    services: ServiceTopology,
) -> Result<ReviewReport, SveloError> {
    let (root, base) = (request.root.as_path(), request.base);
    let effective = run.effective_config();
    let compared = structural::compare_base(root, &effective, &run.graph, &run.report, base)?;
    let ctx = structural::ReviewContext::collect(root, &run.config, &run.graph)?;
    let scope = structural::StructuralScope {
        root,
        config: &run.config,
        graph: &run.graph,
        report: &run.report,
        base,
    };
    let mut findings = ctx.structural_findings(&scope, compared.as_ref())?;
    findings.extend(ctx.fitness_findings(&scope, compared.as_ref())?);

    let q_ev = quality_evidence::QualityEvidence::read(root, &run.config, &run.graph);
    let s_ev = service_evidence::ServiceEvidence::read(root, &run.config, services);
    let (evidence_rows, mut gaps) = collect_evidence_rows(&run.graph, &q_ev, &s_ev);
    extend_evidence_findings(&mut findings, &q_ev, &s_ev)?;
    ctx.bind_current_sources(&mut findings)?;

    let impact_scope = impact::ImpactScope {
        root,
        config: &run.config,
        graph: &run.graph,
        report: &run.report,
        base,
        findings: &findings,
        sources: &ctx.sources,
        names: &ctx.names,
        quality: &q_ev,
        services: &s_ev.services,
    };
    let (changes, impact, architecture) = impact::project_impact(&impact_scope, &mut gaps)?;
    findings.sort_by(|a, b| {
        model::priority(&a.severity)
            .cmp(&model::priority(&b.severity))
            .then_with(|| a.id.cmp(&b.id))
    });
    let sections = AssembledSections {
        compared: compared
            .map(serde_json::to_value)
            .transpose()
            .map_err(model::error)?,
        changes,
        impact,
        findings,
        evidence: evidence_rows,
        gaps,
        decisions: saved_decisions,
        architecture,
        owners: serde_json::to_value(&ctx.owners).map_err(model::error)?,
    };
    finalize_report(request, &effective, &s_ev.services, sections)
}

fn finalize_report(
    request: &ReviewRequest<'_>,
    effective: &LoadedConfig,
    services: &ServiceTopology,
    sections: AssembledSections,
) -> Result<ReviewReport, SveloError> {
    let (root, base) = (request.root.as_path(), request.base);
    let input_fingerprint = storage::inputs(root, effective, base, Some(services))?;
    // Unanalyzed files (including an exported decision document) are context,
    // not analysis inputs. Adding a decision file cannot invalidate itself.
    let revision = model::hash(&json!({
        "inputs": input_fingerprint,
        "findings": sections.findings,
        "owners": sections.owners,
        "architecture": sections.architecture,
    }))?;
    let selected_config = request.config_path.map(|p| p.canonical()).transpose()?;
    Ok(ReviewReport {
        recording_guard: Some(model::ReviewGuard {
            config_path: selected_config.clone(),
            declared_inputs: request.before.clone(),
        }),
        schema_version: model::REPORT_SCHEMA,
        revision,
        input_fingerprint,
        decision_fingerprint: request.decision_fingerprint.clone(),
        generated_at_unix: request.now,
        project_root: root.to_string_lossy().into_owned(),
        base_ref: base.map(str::to_owned),
        config_path: selected_config.map(|p| p.to_string_lossy().into_owned()),
        status: String::new(),
        summary: Value::Null,
        comparison: sections.compared,
        changes: sections.changes,
        impact: sections.impact,
        findings: sections.findings,
        evidence: sections.evidence,
        gaps: sections.gaps,
        decisions: sections.decisions,
        unmatched_decisions: vec![],
        architecture: sections.architecture,
        limitations: model::LIMITATIONS.map(String::from).to_vec(),
    })
}

fn collect_evidence_rows(
    graph: &Graph,
    quality: &quality_evidence::QualityEvidence,
    service: &service_evidence::ServiceEvidence,
) -> (Vec<Value>, Vec<Value>) {
    let mut evidence_rows = Vec::new();
    let mut gaps = Vec::new();
    let semantic = graph.semantic.as_ref();
    let semantic_diagnostics = semantic.map(|s| s.diagnostics.clone()).unwrap_or_default();
    let rows = [
        model::EvidenceRow {
            source: "semantic",
            status: semantic.map_or("unavailable", |s| s.status.as_str()),
            unverified: false,
            count: graph.nodes.len(),
            diagnostics: &semantic_diagnostics,
        },
        quality.coverage_row(),
        quality.quality_row(),
        quality.tests_row(),
        service.security_row(),
        quality.mutations_row(),
        service.contracts_row(),
        quality.duplicates_row(),
    ];
    for row in rows {
        model::record_evidence_row(&mut evidence_rows, &mut gaps, row);
    }
    (evidence_rows, gaps)
}

fn extend_evidence_findings(
    findings: &mut Vec<ReviewFinding>,
    quality: &quality_evidence::QualityEvidence,
    service: &service_evidence::ServiceEvidence,
) -> Result<(), SveloError> {
    findings.extend(quality.duplication_findings()?);
    findings.extend(quality.quality_findings()?);
    findings.extend(service.security_findings()?);
    findings.extend(service.contract_findings()?);
    findings.extend(quality.test_findings()?);
    findings.extend(quality.mutation_findings()?);
    findings.extend(service.search_findings());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::DecisionKind;

    #[test]
    fn an_outdated_import_cannot_reuse_an_accepted_fingerprint() {
        let ready = model::imported_finding(model::ImportedFinding {
            category: "security",
            id: "CVE-1",
            severity: "high",
            title: "Advisory",
            nodes: vec![],
            status: "ready",
            details: json!({"id": "CVE-1"}),
        })
        .unwrap();
        let stale = model::imported_finding(model::ImportedFinding {
            category: "security",
            id: "CVE-1",
            severity: "high",
            title: "Advisory",
            nodes: vec![],
            status: "stale",
            details: json!({"id": "CVE-1"}),
        })
        .unwrap();
        assert_eq!(ready.id, stale.id);
        assert_ne!(ready.fingerprint, stale.fingerprint);
    }

    #[test]
    fn generate_review_includes_fitness_rule_category_and_requires_adr_on_accept_risk() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("domain")).unwrap();
        std::fs::create_dir_all(src.join("adapters")).unwrap();
        std::fs::write(src.join("domain/order.ts"), "import '../adapters/db';\n").unwrap();
        std::fs::write(src.join("adapters/db.ts"), "export const db = 1;\n").unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            r#"
derive_layers = false
[project]
source_roots = ["src"]
languages = ["ts"]
exclude = []
[rules]
packs = ["clean-architecture"]
[review]
adr_required_on_accept_risk = false
"#,
        )
        .unwrap();
        let now = 1_793_232_000;
        let (mut report, _) = generate_review(dir.path(), None, None, now).unwrap();
        let fitness: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.category == "fitness_rule")
            .collect();
        assert!(!fitness.is_empty(), "expected fitness_rule review findings");
        let f = fitness[0];
        let fid = f.id.clone();
        assert!(fid.starts_with("fitness:clean-architecture/"), "{fid}");
        assert_eq!(f.evidence["pack"], "clean-architecture");
        assert_eq!(f.evidence["unmeasured"], false);
        assert!(!f.fingerprint.is_empty());

        let mut draft = ReviewDecision {
            id: fid.clone(),
            finding_ref: fid.clone(),
            finding_fingerprint: Some(f.fingerprint.clone()),
            decision: DecisionKind::AcceptRisk,
            author: "Reviewer".into(),
            note: "Temporary migration".into(),
            expires_on: Some("2027-01-01".into()),
            ..Default::default()
        };
        let doc = ReviewDecisionImport {
            schema_version: decisions::IMPORT_SCHEMA,
            review_revision: report.revision.clone(),
            decision_revision: Some(report.decision_fingerprint.clone()),
            decisions: vec![draft.clone()],
        };
        let err = apply_review_decisions(
            dir.path(),
            &mut report,
            &serde_json::to_vec(&doc).unwrap(),
            now,
        )
        .expect_err("accept-risk on fitness:* without adr_link must fail");
        assert!(err.to_string().contains("adr_link"), "{err}");

        draft.adr_link = Some("docs/adr/0032.md".into());
        let doc = ReviewDecisionImport {
            schema_version: decisions::IMPORT_SCHEMA,
            review_revision: report.revision.clone(),
            decision_revision: Some(report.decision_fingerprint.clone()),
            decisions: vec![draft],
        };
        apply_review_decisions(
            dir.path(),
            &mut report,
            &serde_json::to_vec(&doc).unwrap(),
            now,
        )
        .expect("accept-risk with adr_link succeeds");
        let updated = report.findings.iter().find(|x| x.id == fid).unwrap();
        assert_eq!(updated.disposition, "accepted_risk");
    }
}
