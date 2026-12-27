//! Imported code-quality, test, coverage, mutation, and duplication evidence.
use super::model::{
    EvidenceRow, ImportedFinding, ReviewFinding, UNVERIFIED, error, hash, imported_finding,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use svelo_core::{Config, Graph, SveloError};

pub(super) struct QualityFingerprints {
    pub(super) coverage: String,
    pub(super) quality: String,
    pub(super) tests: String,
    pub(super) mutations: String,
    pub(super) duplicates: String,
}

pub(super) fn quality_fingerprints(root: &Path) -> QualityFingerprints {
    QualityFingerprints {
        coverage: crate::test_coverage::test_coverage_fingerprint(root),
        quality: crate::quality_findings::quality_findings_fingerprint(root),
        tests: crate::test_evidence::test_evidence_fingerprint(root),
        mutations: crate::mutation_report::mutation_fingerprint(root),
        duplicates: crate::duplicates::duplication_fingerprint(root),
    }
}

pub(super) struct QualityEvidence {
    coverage: crate::test_coverage::TestCoverageReport,
    quality: crate::quality_findings::QualityReport,
    tests: crate::test_evidence::TestEvidenceReport,
    mutations: crate::mutation_report::MutationReport,
    duplicates: crate::duplicates::DuplicationReport,
}

impl QualityEvidence {
    pub(super) fn read(root: &Path, config: &Config, graph: &Graph) -> Self {
        Self {
            coverage: crate::test_coverage::read_test_coverage(root, config, graph),
            quality: crate::quality_findings::read_quality_findings(root, config, graph),
            tests: crate::test_evidence::read_test_evidence(root, config, graph),
            mutations: crate::mutation_report::read_mutations(root, config, graph),
            duplicates: crate::duplicates::read_duplicates(root, config, graph),
        }
    }

    pub(super) fn coverage_row(&self) -> EvidenceRow<'_> {
        EvidenceRow {
            source: "coverage",
            status: &self.coverage.status,
            unverified: true,
            count: self.coverage.files.len(),
            diagnostics: &self.coverage.diagnostics,
        }
    }

    pub(super) fn quality_row(&self) -> EvidenceRow<'_> {
        EvidenceRow {
            source: "quality",
            status: &self.quality.status,
            unverified: true,
            count: self.quality.findings.len(),
            diagnostics: &self.quality.diagnostics,
        }
    }

    pub(super) fn tests_row(&self) -> EvidenceRow<'_> {
        EvidenceRow {
            source: "tests",
            status: &self.tests.status,
            unverified: true,
            count: self.tests.tests.len(),
            diagnostics: &self.tests.diagnostics,
        }
    }

    pub(super) fn mutations_row(&self) -> EvidenceRow<'_> {
        EvidenceRow {
            source: "mutations",
            status: &self.mutations.status,
            unverified: true,
            count: self.mutations.files.len(),
            diagnostics: &self.mutations.diagnostics,
        }
    }

    pub(super) fn duplicates_row(&self) -> EvidenceRow<'_> {
        EvidenceRow {
            source: "duplicates",
            status: &self.duplicates.status,
            unverified: true,
            count: self.duplicates.groups.len(),
            diagnostics: &self.duplicates.diagnostics,
        }
    }

    pub(super) fn test_impact(
        &self,
        graph: &Graph,
        targets: &[String],
    ) -> crate::test_evidence::TestImpactReport {
        crate::test_evidence::test_impact(graph, &self.tests, targets)
    }

    pub(super) fn duplication_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let duplicates = &self.duplicates;
        duplicates
            .groups
            .iter()
            .map(|group| {
                let title = format!(
                    "Reported duplicate block: {} tokens at {} source locations",
                    group.tokens,
                    group.occurrences.len()
                );
                let nodes = group
                    .occurrences
                    .iter()
                    .filter_map(|o| o.node.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                imported_finding(ImportedFinding {
                    category: "duplication",
                    id: &group.id,
                    severity: "warning",
                    title: &title,
                    nodes,
                    status: &group.status,
                    details: json!({
                        "group": group,
                        "producer_version": duplicates.producer_version,
                        "producer_revision": UNVERIFIED,
                    }),
                })
            })
            .collect()
    }

    pub(super) fn quality_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        self.quality
            .findings
            .iter()
            .filter(|f| {
                !(f.suppressed
                    || f.baseline_state.as_deref() == Some("absent")
                    || f.level == "none")
            })
            .map(|f| {
                imported_finding(ImportedFinding {
                    category: "quality",
                    id: &f.id,
                    severity: &f.level,
                    title: &f.message,
                    nodes: f.node.iter().cloned().collect(),
                    status: &f.status,
                    details: serde_json::to_value(f).map_err(error)?,
                })
            })
            .collect()
    }

    pub(super) fn test_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let tests = &self.tests;
        tests
            .tests
            .iter()
            .filter(|test| matches!(test.outcome.as_str(), "failed" | "error"))
            .map(|test| {
                let title = format!(
                    "Reported test {}: {} / {}",
                    test.outcome, test.suite, test.name
                );
                let nodes = test
                    .mappings
                    .iter()
                    .filter_map(|m| m.node.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                imported_finding(ImportedFinding {
                    category: "tests",
                    id: &test.id,
                    severity: "error",
                    title: &title,
                    nodes,
                    status: &tests.status,
                    details: json!({
                        "test": test,
                        "producer_revision": UNVERIFIED,
                        "report_path": tests.report_path,
                    }),
                })
            })
            .collect()
    }

    pub(super) fn mutation_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let mutations = &self.mutations;
        mutations
            .files
            .iter()
            .flat_map(|file| file.mutants.iter().map(move |mutation| (file, mutation)))
            .filter(|(_, mutation)| matches!(mutation.status.as_str(), "Survived" | "NoCoverage"))
            .map(|(file, mutation)| {
                let id = hash(&(&file.path, &mutation.id))?;
                let title = format!(
                    "Reported undetected mutation ({}) at {}:{}",
                    mutation.status, file.path, mutation.location.start.line
                );
                imported_finding(ImportedFinding {
                    category: "mutations",
                    id: &id,
                    severity: "warning",
                    title: &title,
                    nodes: file.node.iter().cloned().collect(),
                    status: &file.status,
                    details: json!({
                        "path": file.path,
                        "source_sha256": file.source_sha256,
                        "mutation": mutation,
                        "producer": mutations.producer,
                        "producer_version": mutations.producer_version,
                        "producer_revision": UNVERIFIED,
                        "interpretation": "Review the reported mutation and test assertions. An undetected mutation is not proof of a production bug; it may be equivalent.",
                    }),
                })
            })
            .collect()
    }
}
