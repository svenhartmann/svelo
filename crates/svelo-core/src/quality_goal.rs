//! Quality goals linked to ISO/IEC 25010 characteristics and the evidence
//! Svelo has for them (docs/adr/0003-quality-goal-assessment.md).
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The product quality characteristics of ISO/IEC 25010.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityAttribute {
    FunctionalSuitability,
    PerformanceEfficiency,
    Compatibility,
    Usability,
    Reliability,
    Security,
    Maintainability,
    Portability,
}

impl QualityAttribute {
    /// The configuration spelling, e.g. `performance_efficiency`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FunctionalSuitability => "functional_suitability",
            Self::PerformanceEfficiency => "performance_efficiency",
            Self::Compatibility => "compatibility",
            Self::Usability => "usability",
            Self::Reliability => "reliability",
            Self::Security => "security",
            Self::Maintainability => "maintainability",
            Self::Portability => "portability",
        }
    }
}

/// What Svelo can say about one goal; never "goal met".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    /// The goal names no characteristic.
    Unclassified,
    /// Svelo has no evidence source for the characteristic.
    NotAssessable,
    /// The needed evidence source is absent or cannot be applied.
    NoEvidence,
    /// At least one finding matches the goal.
    Findings,
    /// Sources are present; no findings from the available sources.
    NoFindings,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unclassified => "unclassified",
            Self::NotAssessable => "not_assessable",
            Self::NoEvidence => "no_evidence",
            Self::Findings => "findings",
            Self::NoFindings => "no_findings",
        }
    }
}

/// An evidence source of the fixed mapping in ADR 0003.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    /// Findings of the analysis report; always present.
    StaticAnalysis,
    ReviewKpis,
    /// `.svelo/security.json`
    DependencyAdvisories,
    /// `.svelo/measurement-runs.json`
    MeasurementRuns,
    /// `.svelo/tests.json`
    TestResults,
    /// `.svelo/coverage.json`
    Coverage,
    /// `.svelo/mutation.json`
    Mutation,
    /// Static Elasticsearch/OpenSearch definitions (`svelo-search`).
    SearchDefinitions,
}

impl EvidenceSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StaticAnalysis => "static_analysis",
            Self::ReviewKpis => "review_kpis",
            Self::DependencyAdvisories => "dependency_advisories",
            Self::MeasurementRuns => "measurement_runs",
            Self::TestResults => "test_results",
            Self::Coverage => "coverage",
            Self::Mutation => "mutation",
            Self::SearchDefinitions => "search_definitions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoalKpi {
    pub name: String,
    pub value: f64,
}

/// One saved dependency advisory; severity is the scanner's own word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalAdvisory {
    pub id: String,
    pub package: String,
    pub severity: String,
}

/// A saved report that its reader accepted (`ready`, `partial` or `stale`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedEvidence {
    pub source: EvidenceSource,
    /// The reader's status, e.g. `ready`.
    pub status: String,
    /// Counts the reader already reports.
    pub kpis: Vec<GoalKpi>,
    pub advisories: Vec<GoalAdvisory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalEvidenceSource {
    pub source: EvidenceSource,
    pub present: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoalAssessment {
    pub goal: String,
    /// The organization's own priority vocabulary.
    pub priority: String,
    pub attribute: Option<QualityAttribute>,
    pub scope: Vec<String>,
    pub status: GoalStatus,
    /// Ids of the matching findings, in report order.
    pub findings: Vec<String>,
    pub finding_count_by_severity: BTreeMap<String, usize>,
    pub kpis: Vec<GoalKpi>,
    pub evidence_sources: Vec<GoalEvidenceSource>,
    pub gaps: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality_goal_thresholds::{GoalThresholdBreach, GoalThresholds};

    #[test]
    fn quality_attribute_supports_iso25010_2023_safety_and_aliases() {
        let safety: QualityAttribute = serde_json::from_str("\"safety\"").unwrap();
        assert_eq!(safety, QualityAttribute::Safety);
        assert_eq!(safety.as_str(), "safety");
        assert_eq!(serde_json::to_string(&safety).unwrap(), "\"safety\"");

        let interaction: QualityAttribute =
            serde_json::from_str("\"interaction_capability\"").unwrap();
        assert_eq!(interaction, QualityAttribute::Usability);
        assert_eq!(interaction.as_str(), "usability");
        assert_eq!(
            serde_json::to_string(&interaction).unwrap(),
            "\"usability\""
        );

        let flexibility: QualityAttribute = serde_json::from_str("\"flexibility\"").unwrap();
        assert_eq!(flexibility, QualityAttribute::Portability);
        assert_eq!(flexibility.as_str(), "portability");
        assert_eq!(
            serde_json::to_string(&flexibility).unwrap(),
            "\"portability\""
        );

        for (attr, canonical) in [
            (
                QualityAttribute::FunctionalSuitability,
                "functional_suitability",
            ),
            (
                QualityAttribute::PerformanceEfficiency,
                "performance_efficiency",
            ),
            (QualityAttribute::Compatibility, "compatibility"),
            (QualityAttribute::Usability, "usability"),
            (QualityAttribute::Reliability, "reliability"),
            (QualityAttribute::Security, "security"),
            (QualityAttribute::Maintainability, "maintainability"),
            (QualityAttribute::Portability, "portability"),
        ] {
            assert_eq!(attr.as_str(), canonical);
            let wire = format!("\"{canonical}\"");
            assert_eq!(
                serde_json::from_str::<QualityAttribute>(&wire).unwrap(),
                attr
            );
            assert_eq!(serde_json::to_string(&attr).unwrap(), wire);
        }
        assert!(serde_json::from_str::<QualityAttribute>("\"speed\"").is_err());
    }

    #[test]
    fn quality_sub_attribute_parses_and_maps_to_parent_attribute() {
        use QualityAttribute as QA;
        use QualitySubAttribute as QSA;
        let cases = [
            (QSA::Modularity, "modularity", QA::Maintainability),
            (QSA::Reusability, "reusability", QA::Maintainability),
            (QSA::Analysability, "analysability", QA::Maintainability),
            (QSA::Modifiability, "modifiability", QA::Maintainability),
            (QSA::Testability, "testability", QA::Maintainability),
            (QSA::Maturity, "maturity", QA::Reliability),
            (QSA::Availability, "availability", QA::Reliability),
            (QSA::FaultTolerance, "fault_tolerance", QA::Reliability),
            (QSA::Recoverability, "recoverability", QA::Reliability),
            (QSA::Operability, "operability", QA::Reliability),
            (QSA::Confidentiality, "confidentiality", QA::Security),
            (QSA::Integrity, "integrity", QA::Security),
            (QSA::NonRepudiation, "non_repudiation", QA::Security),
            (QSA::Accountability, "accountability", QA::Security),
            (QSA::Authenticity, "authenticity", QA::Security),
            (QSA::Resistance, "resistance", QA::Security),
            (
                QSA::TimeBehaviour,
                "time_behaviour",
                QA::PerformanceEfficiency,
            ),
            (
                QSA::ResourceUtilization,
                "resource_utilization",
                QA::PerformanceEfficiency,
            ),
            (QSA::Capacity, "capacity", QA::PerformanceEfficiency),
            (QSA::CoExistence, "co_existence", QA::Compatibility),
            (QSA::Interoperability, "interoperability", QA::Compatibility),
            (QSA::Adaptability, "adaptability", QA::Portability),
            (QSA::Installability, "installability", QA::Portability),
            (QSA::Replaceability, "replaceability", QA::Portability),
            (QSA::Scalability, "scalability", QA::Portability),
            (QSA::FailSafe, "fail_safe", QA::Safety),
        ];
        for (sub, wire, parent) in cases {
            let quoted = format!("\"{wire}\"");
            assert_eq!(serde_json::from_str::<QSA>(&quoted).unwrap(), sub);
            assert_eq!(serde_json::to_string(&sub).unwrap(), quoted);
            assert_eq!(sub.parent(), parent, "{wire}");
        }
        assert!(serde_json::from_str::<QSA>("\"nonexistent\"").is_err());
    }

    #[test]
    fn goal_thresholds_defaults_empty_serialization_and_breach_shape() {
        let empty = GoalThresholds::default();
        assert!(empty.is_empty());
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");

        let partial = GoalThresholds {
            max_flaky_test_percent: Some(1.5),
            ..Default::default()
        };
        assert!(!partial.is_empty());
        assert_eq!(
            serde_json::to_string(&partial).unwrap(),
            r#"{"max_flaky_test_percent":1.5}"#
        );

        let full = GoalThresholds {
            max_findings: Some(0),
            max_flaky_test_percent: Some(1.5),
            min_coverage_percent: Some(80.0),
            min_mutation_killed_percent: Some(70.0),
            max_p95_latency_ms: Some(250.0),
            ..Default::default()
        };
        assert!(!full.is_empty());
        let json = serde_json::to_string(&full).unwrap();
        assert_eq!(serde_json::from_str::<GoalThresholds>(&json).unwrap(), full);
        assert!(serde_json::from_str::<GoalThresholds>(r#"{"unknown_limit":1}"#).is_err());

        let breach = GoalThresholdBreach {
            metric: "flaky_test_percent".into(),
            actual: 4.2,
            limit: 1.5,
            message: "exceeds limit".into(),
        };
        let breach_json = serde_json::to_string(&breach).unwrap();
        assert_eq!(
            breach_json,
            r#"{"metric":"flaky_test_percent","actual":4.2,"limit":1.5,"message":"exceeds limit"}"#
        );
        assert_eq!(
            serde_json::from_str::<GoalThresholdBreach>(&breach_json).unwrap(),
            breach
        );
    }

    #[test]
    fn goal_assessment_omits_empty_sub_attribute_and_threshold_breaches() {
        let legacy = GoalAssessment {
            goal: "Availability".into(),
            priority: "P0".into(),
            attribute: Some(QualityAttribute::Reliability),
            sub_attribute: None,
            scope: vec![],
            status: GoalStatus::NoEvidence,
            findings: vec![],
            finding_count_by_severity: BTreeMap::new(),
            kpis: vec![],
            evidence_sources: vec![],
            threshold_breaches: vec![],
            gaps: vec![],
        };
        let legacy_json = serde_json::to_string(&legacy).unwrap();
        assert!(!legacy_json.contains("sub_attribute"), "{legacy_json}");
        assert!(!legacy_json.contains("threshold_breaches"), "{legacy_json}");
        let from_legacy: GoalAssessment = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(from_legacy, legacy);

        let enriched = GoalAssessment {
            sub_attribute: Some(QualitySubAttribute::Availability),
            threshold_breaches: vec![GoalThresholdBreach {
                metric: "max_p95_latency_ms".into(),
                actual: 420.0,
                limit: 250.0,
                message: "p95 latency above threshold".into(),
            }],
            ..legacy
        };
        let enriched_json = serde_json::to_string(&enriched).unwrap();
        assert!(enriched_json.contains("\"sub_attribute\":\"availability\""));
        assert!(enriched_json.contains("\"threshold_breaches\":["));
        assert_eq!(
            serde_json::from_str::<GoalAssessment>(&enriched_json).unwrap(),
            enriched
        );
    }

    #[test]
    fn evidence_source_includes_all_new_snake_case_variants() {
        use EvidenceSource as ES;
        let variants = [
            (ES::TrustBoundaries, "trust_boundaries"),
            (ES::RuntimeProfile, "runtime_profile"),
            (ES::StaticPerformance, "static_performance"),
            (ES::ApiContracts, "api_contracts"),
            (ES::DataContracts, "data_contracts"),
            (ES::ResilienceSignals, "resilience_signals"),
            (ES::ObservabilitySignals, "observability_signals"),
            (ES::PortabilitySignals, "portability_signals"),
            (ES::TestabilitySignals, "testability_signals"),
            (ES::QualitySarif, "quality_sarif"),
            (ES::HotspotProfiles, "hotspot_profiles"),
        ];
        for (source, expected) in variants {
            assert_eq!(source.as_str(), expected);
            let wire = format!("\"{expected}\"");
            assert_eq!(serde_json::to_string(&source).unwrap(), wire);
            assert_eq!(serde_json::from_str::<ES>(&wire).unwrap(), source);
        }
    }
}
