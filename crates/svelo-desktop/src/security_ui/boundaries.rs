//! The "Trust boundaries and PII findings" section on the Security tab
//! (ADR 0033): static boundary findings and summary, shown with or without a
//! Trivy scan. All strings are sanitized with `one_line` and `Declared` vs.
//! `Heuristic candidate` evidence tiers stay visually separated.

use svelo_engine::SecurityReport;
use svelo_engine::core::display::one_line;
use svelo_engine::core::{BoundaryFinding, ClassificationEvidenceLevel, TrustBoundarySummary};

use super::snapshot::{SEVERITIES, severity_rank};
use crate::ui::SecurityBoundaryItem;

/// Compact one-line summary of the repository's static trust zones and
/// classifications; empty when no summary is present.
pub(super) fn summary(r: &SecurityReport) -> String {
    let Some(s) = r.trust_summary.as_ref() else {
        return String::new();
    };
    format_summary(s)
}

fn zone_count(s: &TrustBoundarySummary, key: &str) -> usize {
    s.zone_counts.get(key).copied().unwrap_or(0)
}

fn format_summary(s: &TrustBoundarySummary) -> String {
    let zones = format!(
        "zones: public={} edge_dmz={} internal={} datastore={} unknown={}",
        zone_count(s, "public_internet"),
        zone_count(s, "edge_dmz"),
        zone_count(s, "internal_service"),
        zone_count(s, "datastore"),
        zone_count(s, "unknown"),
    );
    let mut parts = vec![zones];
    if s.public_datastores > 0 {
        parts.push(format!("public datastores={}", s.public_datastores));
    }
    parts.push(format!(
        "classifications: declared={} heuristic_candidate={}",
        s.declared_classifications, s.heuristic_classifications
    ));
    if s.lineage_paths > 0 {
        parts.push(format!("lineage paths={}", s.lineage_paths));
    }
    one_line(&parts.join(" · ")).into_owned()
}

/// Converts static trust-boundary findings into sanitized Slint rows.
/// Declared findings are ordered before heuristic candidates within equal severity.
pub(super) fn items(r: &SecurityReport) -> Vec<SecurityBoundaryItem> {
    let mut ordered: Vec<&BoundaryFinding> = r.boundary_findings.iter().collect();
    ordered.sort_by_key(|f| {
        (
            f.evidence_level == ClassificationEvidenceLevel::HeuristicCandidate,
            severity_rank(&f.severity),
        )
    });
    ordered.into_iter().map(row).collect()
}

fn row(f: &BoundaryFinding) -> SecurityBoundaryItem {
    let lineage = f
        .lineage
        .iter()
        .map(|s| one_line(s).into_owned())
        .collect::<Vec<_>>()
        .join(" → ");
    SecurityBoundaryItem {
        severity: SEVERITIES[severity_rank(&f.severity)].into(),
        rule: one_line(&f.rule).as_ref().into(),
        heuristic: f.evidence_level == ClassificationEvidenceLevel::HeuristicCandidate,
        subject: one_line(&f.subject).as_ref().into(),
        summary: one_line(&f.message).as_ref().into(),
        lineage: one_line(&lineage).as_ref().into(),
        caveat: f
            .caveat
            .as_deref()
            .map(one_line)
            .unwrap_or_default()
            .as_ref()
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::security_ui::snapshot::tests::report;
    use svelo_engine::core::NO_STATIC_AUTH_CAVEAT;

    fn sample_finding(
        rule: &str,
        severity: &str,
        level: ClassificationEvidenceLevel,
        subject: &str,
    ) -> BoundaryFinding {
        BoundaryFinding {
            id: format!("trust-boundary:{rule}:{subject}"),
            rule: rule.into(),
            severity: severity.into(),
            evidence_level: level,
            subject: subject.into(),
            message: format!("Summary for {subject}"),
            caveat: Some(NO_STATIC_AUTH_CAVEAT.into()),
            services: vec!["api".into()],
            lineage: vec!["api".into(), "db.users".into()],
            evidence: Vec::new(),
        }
    }

    #[test]
    fn empty_report_yields_no_summary_or_items() {
        let r = report("not_scanned", Vec::new());
        assert!(summary(&r).is_empty());
        assert!(items(&r).is_empty());
    }

    #[test]
    fn separates_declared_and_heuristic_under_not_scanned() {
        let mut r = report("not_scanned", Vec::new());
        r.trust_summary = Some(TrustBoundarySummary {
            zone_counts: BTreeMap::from([("public_internet".into(), 1), ("datastore".into(), 1)]),
            public_datastores: 1,
            declared_classifications: 2,
            heuristic_classifications: 3,
            lineage_paths: 1,
            declared_findings: 1,
            heuristic_findings: 1,
        });
        r.boundary_findings = vec![
            sample_finding(
                "public_endpoint_reaches_classified_store_without_auth_evidence",
                "medium",
                ClassificationEvidenceLevel::HeuristicCandidate,
                "GET /users",
            ),
            sample_finding(
                "public_datastore_exposure",
                "critical",
                ClassificationEvidenceLevel::Declared,
                "orders-db",
            ),
        ];
        let sum = summary(&r);
        assert!(sum.contains("public datastores=1"), "{sum}");
        assert!(sum.contains("declared=2 heuristic_candidate=3"), "{sum}");
        let rows = items(&r);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].heuristic, "declared comes first");
        assert_eq!(rows[0].rule, "public_datastore_exposure");
        assert_eq!(rows[0].severity, "critical");
        assert!(rows[1].heuristic, "heuristic candidate marked");
        assert_eq!(rows[1].lineage, "api → db.users");
        assert_eq!(rows[1].caveat, NO_STATIC_AUTH_CAVEAT);
    }

    #[test]
    fn hostile_boundary_strings_are_sanitized_to_one_line() {
        let mut r = report("not_scanned", Vec::new());
        let mut f = sample_finding(
            "rule\nforged",
            "high",
            ClassificationEvidenceLevel::Declared,
            "svc\u{202e}evil\u{1b}[31m",
        );
        f.message = "line1\r\nline2".into();
        f.lineage = vec!["gw\nx".into(), "db\u{202e}y".into()];
        f.caveat = Some("note\u{1b}[0m\ncaveat".into());
        r.boundary_findings = vec![f];
        let item = &items(&r)[0];
        for s in [
            item.rule.as_str(),
            item.subject.as_str(),
            item.summary.as_str(),
            item.lineage.as_str(),
            item.caveat.as_str(),
        ] {
            assert!(
                !s.contains(['\n', '\r', '\u{1b}', '\u{202e}']),
                "unsanitized: {s:?}"
            );
        }
    }
}
