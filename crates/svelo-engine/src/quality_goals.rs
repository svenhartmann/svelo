//! Collects the evidence that quality goals need and assesses them with the
//! fixed mapping of docs/adr/0003-quality-goal-assessment.md. Only saved
//! snapshots are read; no scanner, test or build runs.
use std::collections::BTreeSet;
use std::path::Path;
use svelo_core::{
    Config, EvidenceSource, Finding, GoalAdvisory, GoalAssessment, GoalKpi, Graph,
    ImportedEvidence, ReviewKpis,
};

/// One assessment per declared goal, in file order.
#[tracing::instrument(skip_all)]
pub fn quality_goal_assessment(
    root: &Path,
    config: &Config,
    graph: &Graph,
    findings: &[Finding],
    kpis: Option<&ReviewKpis>,
) -> Vec<GoalAssessment> {
    let goals = &config.architecture.goals;
    let needed: BTreeSet<EvidenceSource> = goals
        .iter()
        .filter_map(|goal| {
            goal.attribute.or_else(|| {
                goal.sub_attribute
                    .map(svelo_core::QualitySubAttribute::parent)
            })
        })
        .flat_map(svelo_analysis::goal_evidence_sources)
        .copied()
        .collect();
    let ctx = crate::quality_goals_sources::SourceCtx {
        root,
        config,
        graph,
        findings,
    };
    let mut topology = crate::quality_goals_sources::TopologyCache::new(
        needed.contains(&EvidenceSource::TrustBoundaries),
    );
    let imported: Vec<_> = needed
        .into_iter()
        .filter_map(|source| read_with(source, &ctx, &mut topology))
        .collect();
    svelo_analysis::assess_goals(goals, findings, kpis, &imported)
        .expect("loaded goal scopes were validated")
}

/// A reader's snapshot counts as evidence when it is ready, partial or stale.
#[cfg(test)]
fn read(
    source: EvidenceSource,
    root: &Path,
    config: &Config,
    graph: &Graph,
) -> Option<ImportedEvidence> {
    let ctx = crate::quality_goals_sources::SourceCtx {
        root,
        config,
        graph,
        findings: &[],
    };
    let mut topology =
        crate::quality_goals_sources::TopologyCache::new(source == EvidenceSource::TrustBoundaries);
    read_with(source, &ctx, &mut topology)
}

fn read_with(
    source: EvidenceSource,
    ctx: &crate::quality_goals_sources::SourceCtx<'_>,
    topology: &mut crate::quality_goals_sources::TopologyCache,
) -> Option<ImportedEvidence> {
    let (status, kpis, advisories) = match source {
        EvidenceSource::StaticAnalysis | EvidenceSource::ReviewKpis => return None,
        EvidenceSource::DependencyAdvisories => security(ctx.root, ctx.config),
        EvidenceSource::MeasurementRuns => measurement_runs(ctx.root),
        EvidenceSource::TestResults => test_results(ctx.root, ctx.config, ctx.graph),
        EvidenceSource::Coverage => coverage(ctx.root, ctx.config, ctx.graph),
        EvidenceSource::Mutation => mutation(ctx.root, ctx.config, ctx.graph),
        EvidenceSource::SearchDefinitions => {
            crate::search_quality::quality_goal_evidence(ctx.root, ctx.config)
        }
        other => crate::quality_goals_sources::read_source_with(other, ctx, topology)?,
    };
    matches!(status.as_str(), "ready" | "partial" | "stale").then_some(ImportedEvidence {
        source,
        status,
        kpis,
        advisories,
    })
}

type Snapshot = (String, Vec<GoalKpi>, Vec<GoalAdvisory>);

fn kpi(name: &str, value: impl Into<f64>) -> GoalKpi {
    GoalKpi {
        name: name.into(),
        value: value.into(),
    }
}

fn count(value: usize) -> f64 {
    value as f64
}

fn security(root: &Path, config: &Config) -> Snapshot {
    let report = crate::security::read_security(root, config);
    let advisories = report
        .findings
        .iter()
        .map(|f| GoalAdvisory {
            id: f.id.clone(),
            package: f.package.clone(),
            severity: f.severity.clone(),
        })
        .collect();
    let kpis = vec![kpi("packages_scanned", count(report.packages_scanned))];
    (report.status, kpis, advisories)
}

fn measurement_runs(root: &Path) -> Snapshot {
    let report = crate::measurement_runs::read_measurement_runs(root);
    let mut kpis = vec![
        kpi("runs", count(report.runs)),
        kpi("groups", count(report.groups.len())),
        kpi(
            "inconsistent_test_groups",
            count(report.inconsistent_test_groups),
        ),
    ];
    kpis.extend(
        report
            .flaky_test_percent
            .map(|value| kpi("flaky_test_percent", value)),
    );
    (report.status, kpis, vec![])
}

fn test_results(root: &Path, config: &Config, graph: &Graph) -> Snapshot {
    let report = crate::test_evidence::read_test_evidence(root, config, graph);
    let failed = report
        .tests
        .iter()
        .filter(|t| matches!(t.outcome.as_str(), "failed" | "error"))
        .count();
    let kpis = vec![
        kpi("tests", count(report.tests.len())),
        kpi("tests_failed", count(failed)),
    ];
    (report.status, kpis, vec![])
}

fn coverage(root: &Path, config: &Config, graph: &Graph) -> Snapshot {
    let report = crate::test_coverage::read_test_coverage(root, config, graph);
    let mut kpis = vec![
        kpi("files", count(report.files.len())),
        kpi("unmatched_files", count(report.unmatched_files)),
    ];
    let (covered, total) = report
        .files
        .iter()
        .filter_map(|f| f.lines.as_ref().filter(|l| l.covered <= l.total))
        .fold((0u64, 0u64), |(c, t), l| {
            (c.saturating_add(l.covered), t.saturating_add(l.total))
        });
    if total > 0 {
        let pct = ((covered as f64) * 100.0 / (total as f64)).clamp(0.0, 100.0);
        kpis.push(kpi("coverage_percent", pct));
    }
    (report.status, kpis, vec![])
}

fn mutation(root: &Path, config: &Config, graph: &Graph) -> Snapshot {
    let report = crate::mutation_report::read_mutations(root, config, graph);
    let summary = &report.summary;
    let mut kpis = vec![
        kpi("mutants", count(summary.total)),
        kpi("survived", count(summary.survived)),
    ];
    kpis.extend(
        summary
            .killed_percent
            .map(|value| kpi("killed_percent", value)),
    );
    (report.status, kpis, vec![])
}

#[cfg(test)]
mod goal_config_tests {
    use super::*;
    use svelo_core::{GoalThresholds, QualityAttribute, QualitySubAttribute, SveloError};

    fn load_toml(content: &str) -> Result<Config, SveloError> {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("svelo.toml"), content).expect("write toml");
        crate::config::load_config(None, dir.path()).map(|loaded| loaded.config)
    }

    #[test]
    fn load_config_accepts_2023_aliases_matching_sub_attributes_and_sub_attribute_only() {
        let cfg = load_toml(
            r#"
[[architecture.goals]]
name = "Fail safe shutdown"
attribute = "safety"
sub_attribute = "fail_safe"

[[architecture.goals]]
name = "Clear UI"
attribute = "interaction_capability"

[[architecture.goals]]
name = "Scale out"
attribute = "flexibility"
sub_attribute = "scalability"

[[architecture.goals]]
name = "Observable ops"
attribute = "reliability"
sub_attribute = "operability"
enforce = true
[architecture.goals.thresholds]
min_coverage_percent = 80.0
max_flaky_test_percent = 0.0
min_mutation_killed_percent = 100.0
max_p95_latency_ms = 250.0
max_findings = 0

[[architecture.goals]]
name = "Sub-attribute only"
sub_attribute = "testability"
"#,
        )
        .expect("valid ISO/IEC 25010:2023 goal config");
        let goals = &cfg.architecture.goals;
        assert_eq!(goals[0].attribute, Some(QualityAttribute::Safety));
        assert_eq!(goals[0].sub_attribute, Some(QualitySubAttribute::FailSafe));
        assert_eq!(goals[1].attribute, Some(QualityAttribute::Usability));
        assert_eq!(goals[2].attribute, Some(QualityAttribute::Portability));
        assert_eq!(
            goals[2].sub_attribute,
            Some(QualitySubAttribute::Scalability)
        );
        assert!(goals[3].enforce);
        assert_eq!(goals[3].thresholds.max_p95_latency_ms, Some(250.0));
        assert_eq!(goals[4].attribute, None);
        assert_eq!(
            goals[4].sub_attribute,
            Some(QualitySubAttribute::Testability)
        );
    }

    #[test]
    fn load_config_rejects_mismatched_attribute_and_sub_attribute() {
        for (attr, sub) in [
            ("security", "modularity"),
            ("maintainability", "fail_safe"),
            ("portability", "confidentiality"),
            ("flexibility", "time_behaviour"),
            ("interaction_capability", "availability"),
        ] {
            let toml = format!(
                "[[architecture.goals]]\nname = \"Mismatch\"\nattribute = \"{attr}\"\nsub_attribute = \"{sub}\"\n"
            );
            let err = load_toml(&toml).expect_err(&format!("({attr}, {sub}) must fail"));
            assert!(matches!(err, SveloError::Config(_)), "got {err:?}");
        }
    }

    #[test]
    fn validate_config_rejects_negative_non_finite_and_out_of_range_thresholds() {
        for line in [
            "max_p95_latency_ms = -1.0",
            "max_flaky_test_percent = -0.1",
            "min_coverage_percent = -5.0",
            "min_coverage_percent = 100.1",
            "min_mutation_killed_percent = 150.0",
            "max_flaky_test_percent = 100.01",
            "min_coverage_percent = nan",
            "max_p95_latency_ms = inf",
            "max_p95_latency_ms = -inf",
        ] {
            let toml = format!(
                "[[architecture.goals]]\nname = \"G\"\nattribute = \"reliability\"\n[architecture.goals.thresholds]\n{line}\n"
            );
            let err = load_toml(&toml).expect_err(line);
            assert!(matches!(err, SveloError::Config(_)), "{line}: {err:?}");
        }
        let mut cfg = Config::default();
        cfg.architecture.goals.push(svelo_core::ArchitectureGoal {
            name: "Programmatic".into(),
            attribute: Some(QualityAttribute::Reliability),
            thresholds: GoalThresholds {
                min_coverage_percent: Some(f64::NAN),
                ..Default::default()
            },
            ..Default::default()
        });
        assert!(matches!(
            crate::config::validate_config(&cfg),
            Err(SveloError::Config(_))
        ));
    }

    #[test]
    fn adversarial_goal_configs_are_rejected_and_legacy_toml_stays_byte_identical() {
        for bad in [
            "[[architecture.goals]]\nname = \"A\"\nunknown_flag = true\n",
            "[[architecture.goals]]\nname = \"A\"\n[architecture.goals.thresholds]\nunknown_limit = 5\n",
            "[[architecture.goals]]\nname = \"A\"\n[architecture.goals.thresholds]\nmax_findings = -1\n",
            "[[architecture.goals]]\nname = \"A\"\n[architecture.goals.thresholds]\nmax_p95_latency_ms = 1e309\n",
            "[[architecture.goals]]\nname = \"A\"\nattribute = \"security\\n[rules]\"\n",
            "[[architecture.goals]]\nname = \"A\"\nsub_attribute = \"../../etc/passwd\"\n",
        ] {
            let err = load_toml(bad).expect_err(bad);
            assert!(matches!(err, SveloError::Config(_)), "{bad}: {err:?}");
        }
        let legacy = load_toml(
            "[[architecture.goals]]\nname = \"Maintainable\"\npriority = \"high\"\nrationale = \"Keep velocity\"\nattribute = \"maintainability\"\n",
        )
        .expect("legacy config");
        let serialized = toml::to_string(&legacy.architecture).expect("serialize");
        assert!(!serialized.contains("sub_attribute"), "{serialized}");
        assert!(!serialized.contains("enforce"), "{serialized}");
        assert!(!serialized.contains("thresholds"), "{serialized}");
    }

    #[test]
    fn new_evidence_sources_are_non_producing_stubs_in_quality_goals() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = Config::default();
        let graph = Graph {
            schema_version: 1,
            root: dir.path().to_string_lossy().into_owned(),
            nodes: vec![],
            edges: vec![],
            review_kpis: None,
            semantic: None,
        };
        for source in [
            EvidenceSource::TrustBoundaries,
            EvidenceSource::RuntimeProfile,
            EvidenceSource::StaticPerformance,
            EvidenceSource::ApiContracts,
            EvidenceSource::DataContracts,
            EvidenceSource::ResilienceSignals,
            EvidenceSource::ObservabilitySignals,
            EvidenceSource::PortabilitySignals,
            EvidenceSource::TestabilitySignals,
            EvidenceSource::QualitySarif,
            EvidenceSource::HotspotProfiles,
        ] {
            assert_eq!(read(source, dir.path(), &cfg, &graph), None, "{source:?}");
        }
    }

    #[test]
    fn coverage_snapshot_emits_coverage_percent_and_triggers_min_coverage_threshold() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join(".svelo")).expect("mkdir .svelo");
        let sha = "a".repeat(64);
        let json = format!(
            r#"{{
              "schema_version": 1,
              "status": "ready",
              "format": "lcov",
              "files": [
                {{
                  "node": "src/a.rs",
                  "path": "src/a.rs",
                  "lines": {{ "covered": 30, "total": 100 }},
                  "branches": null,
                  "source_sha256": "{sha}",
                  "status": "unchanged_since_import"
                }},
                {{
                  "node": "src/b.rs",
                  "path": "src/b.rs",
                  "lines": {{ "covered": 10, "total": 100 }},
                  "branches": null,
                  "source_sha256": "{sha}",
                  "status": "unchanged_since_import"
                }}
              ],
              "unmatched_files": 0,
              "diagnostics": []
            }}"#
        );
        std::fs::write(dir.path().join(".svelo/coverage.json"), json).expect("write coverage.json");
        let cfg = load_toml(
            "[[architecture.goals]]\n\
             name = \"Reliable\"\n\
             attribute = \"reliability\"\n\
             [architecture.goals.thresholds]\n\
             min_coverage_percent = 50.0\n",
        )
        .expect("config");
        let graph = Graph {
            schema_version: 1,
            root: dir.path().to_string_lossy().into_owned(),
            nodes: vec![],
            edges: vec![],
            review_kpis: None,
            semantic: None,
        };
        let assessments = quality_goal_assessment(dir.path(), &cfg, &graph, &[], None);
        assert_eq!(assessments.len(), 1);
        let a = &assessments[0];
        assert!(
            a.evidence_sources
                .iter()
                .any(|s| s.source == EvidenceSource::Coverage && s.present),
            "coverage snapshot must load as present: {a:?}"
        );
        let pct = a
            .kpis
            .iter()
            .find(|m| m.name == "coverage.coverage_percent")
            .map(|m| m.value);
        assert_eq!(
            pct,
            Some(20.0),
            "expected coverage.coverage_percent=20.0: {a:?}"
        );
        assert_eq!(a.status, svelo_core::GoalStatus::Findings, "{a:?}");
        assert!(
            a.threshold_breaches
                .iter()
                .any(|b| b.metric == "coverage_percent" && (b.actual - 20.0).abs() < 1e-6),
            "expected coverage_percent breach: {:?}",
            a.threshold_breaches
        );
    }
}
