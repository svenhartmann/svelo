use crate::goals::{assess_goals, goal_evidence_sources};
use svelo_core::{
    ArchitectureGoal, EvidenceSource, Finding, FindingKind, GoalAdvisory, GoalEvidenceSource,
    GoalKpi, GoalStatus, GoalThresholds, ImportedEvidence, PropagationCost, QualityAttribute,
    QualitySubAttribute, ReviewKpis, Severity, Tangledness,
};

fn goal(name: &str, attribute: Option<QualityAttribute>, scope: &[&str]) -> ArchitectureGoal {
    ArchitectureGoal {
        name: name.into(),
        priority: "must for checkout".into(),
        attribute,
        scope: scope.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn finding(id: &str, kind: FindingKind, severity: Severity, nodes: &[&str]) -> Finding {
    Finding {
        kind,
        id: id.into(),
        severity,
        message: None,
        evidence: vec![],
        nodes: nodes.iter().map(|s| s.to_string()).collect(),
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: vec![],
    }
}

fn imported(source: EvidenceSource, status: &str) -> ImportedEvidence {
    ImportedEvidence {
        source,
        status: status.into(),
        kpis: vec![GoalKpi {
            name: "files".into(),
            value: 3.0,
        }],
        advisories: vec![],
    }
}

fn present(source: EvidenceSource, present: bool) -> GoalEvidenceSource {
    GoalEvidenceSource { source, present }
}

#[test]
fn a_goal_without_characteristic_is_unclassified_and_asks_for_one() {
    let out = assess_goals(&[goal("Fast delivery", None, &[])], &[], None, &[]).unwrap();
    assert_eq!(out[0].status, GoalStatus::Unclassified);
    assert_eq!(out[0].attribute, None);
    assert!(out[0].evidence_sources.is_empty());
    assert_eq!(
        out[0].gaps,
        vec!["Which ISO 25010 characteristic does \"Fast delivery\" address?"]
    );
}

#[test]
fn characteristics_without_svelo_evidence_are_not_assessable() {
    let cycle = finding("scc-1", FindingKind::Cycle, Severity::Error, &["a"]);
    for attribute in [
        QualityAttribute::FunctionalSuitability,
        QualityAttribute::Usability,
        QualityAttribute::Safety,
    ] {
        let out = assess_goals(
            &[goal("G", Some(attribute), &[])],
            std::slice::from_ref(&cycle),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(out[0].status, GoalStatus::NotAssessable, "{attribute:?}");
        assert!(out[0].findings.is_empty());
        assert!(out[0].evidence_sources.is_empty());
    }
    for (attribute, expected_sources) in [
        (
            QualityAttribute::Compatibility,
            vec![
                present(EvidenceSource::ApiContracts, false),
                present(EvidenceSource::DataContracts, false),
            ],
        ),
        (
            QualityAttribute::Portability,
            vec![present(EvidenceSource::PortabilitySignals, false)],
        ),
    ] {
        let out = assess_goals(
            &[goal("G", Some(attribute), &[])],
            std::slice::from_ref(&cycle),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(out[0].status, GoalStatus::NoEvidence, "{attribute:?}");
        assert!(out[0].findings.is_empty());
        assert_eq!(out[0].evidence_sources, expected_sources, "{attribute:?}");
    }
}

#[test]
fn an_absent_security_scan_is_no_evidence_not_a_pass() {
    let out = assess_goals(
        &[goal("Safe", Some(QualityAttribute::Security), &[])],
        &[],
        None,
        &[],
    )
    .unwrap();
    assert_eq!(out[0].status, GoalStatus::NoEvidence);
    assert_eq!(
        out[0].evidence_sources,
        vec![
            present(EvidenceSource::DependencyAdvisories, false),
            present(EvidenceSource::TrustBoundaries, false),
            present(EvidenceSource::ObservabilitySignals, false),
            present(EvidenceSource::QualitySarif, false),
        ]
    );
    assert!(out[0].gaps[0].contains(".svelo/security.json"));
}

#[test]
fn every_structural_finding_kind_links_to_maintainability_with_severity_counts() {
    let findings = vec![
        finding("scc-1", FindingKind::Cycle, Severity::Error, &["a"]),
        finding(
            "layer-1",
            FindingKind::LayerViolation,
            Severity::Error,
            &["a"],
        ),
        finding(
            "unranked-1",
            FindingKind::LayerUnranked,
            Severity::Warning,
            &["a"],
        ),
        finding(
            "rule-1",
            FindingKind::DependencyRule,
            Severity::Warning,
            &["a"],
        ),
        finding(
            "owner-1",
            FindingKind::OwnershipRule,
            Severity::Warning,
            &["a"],
        ),
        finding(
            "target-1",
            FindingKind::TargetArchitecture,
            Severity::Error,
            &["a"],
        ),
        finding(
            "metric-1",
            FindingKind::MetricThreshold,
            Severity::Info,
            &["a"],
        ),
        finding("orphan-1", FindingKind::Orphan, Severity::Info, &["a"]),
    ];
    let goals = [goal(
        "Changeable",
        Some(QualityAttribute::Maintainability),
        &[],
    )];
    let out = assess_goals(&goals, &findings, None, &[]).unwrap();
    assert_eq!(out[0].status, GoalStatus::Findings);
    assert_eq!(
        out[0].findings,
        findings.iter().map(|f| f.id.clone()).collect::<Vec<_>>()
    );
    let counts: Vec<_> = out[0]
        .finding_count_by_severity
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    assert_eq!(counts, vec![("error", 3), ("info", 2), ("warning", 3)]);
    assert_eq!(
        out[0].evidence_sources,
        vec![
            present(EvidenceSource::StaticAnalysis, true),
            present(EvidenceSource::ReviewKpis, false),
            present(EvidenceSource::SearchDefinitions, false),
            present(EvidenceSource::HotspotProfiles, false),
            present(EvidenceSource::QualitySarif, false),
            present(EvidenceSource::TestabilitySignals, false),
        ]
    );
}

#[test]
fn scope_globs_select_findings_by_node_and_name_project_wide_kpis() {
    let findings = vec![
        finding(
            "scc-1",
            FindingKind::Cycle,
            Severity::Error,
            &["src/app/a.ts"],
        ),
        finding(
            "scc-2",
            FindingKind::Cycle,
            Severity::Error,
            &["src/lib/b.ts"],
        ),
        finding(
            "scc-3",
            FindingKind::Cycle,
            Severity::Warning,
            &["src/lib/c.ts", "src/app/d.ts"],
        ),
    ];
    let goals = [goal(
        "App",
        Some(QualityAttribute::Maintainability),
        &["src/app/**"],
    )];
    let kpis = ReviewKpis::default();
    let out = assess_goals(&goals, &findings, Some(&kpis), &[]).unwrap();
    assert_eq!(out[0].findings, vec!["scc-1", "scc-3"]);
    assert_eq!(out[0].scope, vec!["src/app/**"]);
    assert!(out[0].gaps.iter().any(|gap| gap.contains("project-wide")));
}

#[test]
fn present_sources_without_matches_report_no_findings_never_goal_met() {
    let goals = [
        goal("App", Some(QualityAttribute::Maintainability), &["none/**"]),
        goal("Robust", Some(QualityAttribute::Reliability), &[]),
    ];
    let cycle = finding("scc-1", FindingKind::Cycle, Severity::Error, &["src/a.ts"]);
    let evidence = [imported(EvidenceSource::Coverage, "stale")];
    let out = assess_goals(&goals, &[cycle], None, &evidence).unwrap();
    assert_eq!(out[0].status, GoalStatus::NoFindings);
    assert_eq!(out[1].status, GoalStatus::NoFindings);
    assert_eq!(
        out[1].evidence_sources,
        vec![
            present(EvidenceSource::TestResults, false),
            present(EvidenceSource::Coverage, true),
            present(EvidenceSource::Mutation, false),
            present(EvidenceSource::MeasurementRuns, false),
            present(EvidenceSource::ResilienceSignals, false),
            present(EvidenceSource::ObservabilitySignals, false),
            present(EvidenceSource::SearchDefinitions, false),
        ]
    );
    assert_eq!(out[1].kpis[0].name, "coverage.files");
    assert!(out[1].gaps.iter().any(|gap| gap.contains("stale")));
    for assessment in &out {
        assert!(
            assessment
                .gaps
                .iter()
                .any(|gap| gap.contains("No findings from the available sources"))
        );
        let text = serde_json::to_string(assessment).unwrap().to_lowercase();
        assert!(
            !text.contains("goal met") && !text.contains("is met"),
            "{text}"
        );
    }
}

#[test]
fn reliability_and_performance_without_imports_have_no_evidence() {
    let goals = [
        goal("Robust", Some(QualityAttribute::Reliability), &[]),
        goal("Fast", Some(QualityAttribute::PerformanceEfficiency), &[]),
    ];
    let out = assess_goals(&goals, &[], None, &[]).unwrap();
    assert_eq!(out[0].status, GoalStatus::NoEvidence);
    assert_eq!(out[1].status, GoalStatus::NoEvidence);
    assert_eq!(
        out[1].evidence_sources,
        vec![
            present(EvidenceSource::MeasurementRuns, false),
            present(EvidenceSource::RuntimeProfile, false),
            present(EvidenceSource::StaticPerformance, false),
            present(EvidenceSource::SearchDefinitions, false),
        ]
    );
}

#[test]
fn saved_advisories_are_security_findings_unless_a_scope_needs_modules() {
    let mut scan = imported(EvidenceSource::DependencyAdvisories, "ready");
    scan.kpis.clear();
    scan.advisories = vec![
        GoalAdvisory {
            id: "CVE-1".into(),
            package: "lodash".into(),
            severity: "HIGH".into(),
        },
        GoalAdvisory {
            id: "CVE-2".into(),
            package: "serde".into(),
            severity: "LOW".into(),
        },
    ];
    let goals = [
        goal("Safe", Some(QualityAttribute::Security), &[]),
        goal(
            "Safe app",
            Some(QualityAttribute::Security),
            &["src/app/**"],
        ),
    ];
    let out = assess_goals(&goals, &[], None, &[scan]).unwrap();
    assert_eq!(out[0].status, GoalStatus::Findings);
    assert_eq!(out[0].findings, vec!["CVE-1@lodash", "CVE-2@serde"]);
    assert_eq!(out[0].finding_count_by_severity["HIGH"], 1);
    assert_eq!(out[1].status, GoalStatus::NoEvidence);
    assert!(out[1].findings.is_empty());
    assert!(out[1].gaps.iter().any(|gap| gap.contains("manifests")));
}

#[test]
fn maintainability_kpis_come_from_measured_review_values_only() {
    let kpis = ReviewKpis {
        propagation_cost: vec![
            PropagationCost {
                scc_id: "scc-1".into(),
                size: 2,
                affected: 3,
                total: 10,
                pc: 0.3,
            },
            PropagationCost {
                scc_id: "scc-2".into(),
                size: 2,
                affected: 5,
                total: 10,
                pc: 0.5,
            },
        ],
        tangledness: Some(Tangledness {
            tangled_nodes: 2,
            total: 10,
            quote: 0.2,
        }),
        ..Default::default()
    };
    let goals = [goal(
        "Changeable",
        Some(QualityAttribute::Maintainability),
        &[],
    )];
    let out = assess_goals(&goals, &[], Some(&kpis), &[]).unwrap();
    let names: Vec<_> = out[0]
        .kpis
        .iter()
        .map(|k| (k.name.as_str(), k.value))
        .collect();
    assert_eq!(
        names,
        vec![
            ("propagation_cost_max", 0.5),
            ("tangledness", 0.2),
            ("sdp_violations", 0.0)
        ],
        "unmeasured zones stay absent instead of 0"
    );
    assert!(out[0].evidence_sources[1].present);
}

#[test]
fn goals_keep_file_order_and_the_organizations_priority_words() {
    let goals = [
        goal("Zeta", None, &[]),
        goal("Alpha", Some(QualityAttribute::Usability), &[]),
    ];
    let out = assess_goals(&goals, &[], None, &[]).unwrap();
    assert_eq!(out[0].goal, "Zeta");
    assert_eq!(out[1].goal, "Alpha");
    assert_eq!(out[1].priority, "must for checkout");
}

#[test]
fn invalid_scope_globs_are_rejected() {
    let goals = [goal(
        "G",
        Some(QualityAttribute::Maintainability),
        &["src/[app"],
    )];
    assert!(assess_goals(&goals, &[], None, &[]).is_err());
}

fn imported_with(
    source: EvidenceSource,
    kpis: &[(&str, f64)],
    advisories: &[(&str, &str, &str)],
) -> ImportedEvidence {
    ImportedEvidence {
        source,
        status: "ready".into(),
        kpis: kpis
            .iter()
            .map(|(name, value)| GoalKpi {
                name: (*name).into(),
                value: *value,
            })
            .collect(),
        advisories: advisories
            .iter()
            .map(|(id, package, severity)| GoalAdvisory {
                id: (*id).into(),
                package: (*package).into(),
                severity: (*severity).into(),
            })
            .collect(),
    }
}

#[test]
fn goal_evidence_sources_maps_all_nine_iso25010_characteristics() {
    use EvidenceSource::*;
    use QualityAttribute::*;
    assert_eq!(
        goal_evidence_sources(Maintainability),
        &[
            StaticAnalysis,
            ReviewKpis,
            SearchDefinitions,
            HotspotProfiles,
            QualitySarif,
            TestabilitySignals,
        ]
    );
    assert_eq!(
        goal_evidence_sources(Security),
        &[
            DependencyAdvisories,
            TrustBoundaries,
            ObservabilitySignals,
            QualitySarif,
        ]
    );
    assert_eq!(
        goal_evidence_sources(PerformanceEfficiency),
        &[
            MeasurementRuns,
            RuntimeProfile,
            StaticPerformance,
            SearchDefinitions,
        ]
    );
    assert_eq!(
        goal_evidence_sources(Reliability),
        &[
            TestResults,
            Coverage,
            Mutation,
            MeasurementRuns,
            ResilienceSignals,
            ObservabilitySignals,
            SearchDefinitions,
        ]
    );
    assert_eq!(
        goal_evidence_sources(Compatibility),
        &[ApiContracts, DataContracts]
    );
    assert_eq!(goal_evidence_sources(Portability), &[PortabilitySignals]);
    for unmapped in [FunctionalSuitability, Usability, Safety] {
        assert_eq!(goal_evidence_sources(unmapped), &[], "{unmapped:?}");
    }
}

#[test]
fn hard_defects_from_test_results_and_measurement_runs_produce_findings() {
    let goals = [goal("Reliable", Some(QualityAttribute::Reliability), &[])];
    let failing = [
        imported_with(
            EvidenceSource::TestResults,
            &[("tests", 10.0), ("tests_failed", 2.0)],
            &[],
        ),
        imported_with(
            EvidenceSource::MeasurementRuns,
            &[("runs", 5.0), ("flaky_test_percent", 3.5)],
            &[],
        ),
    ];
    let out = assess_goals(&goals, &[], None, &failing).unwrap();
    assert_eq!(out[0].status, GoalStatus::Findings);
    assert!(out[0].findings.contains(&"reliability-tests-failed".into()));
    assert!(out[0].findings.contains(&"reliability-flaky-tests".into()));
    let severity_total: usize = out[0].finding_count_by_severity.values().sum();
    assert_eq!(severity_total, out[0].findings.len());

    let clean = [
        imported_with(
            EvidenceSource::TestResults,
            &[("tests", 10.0), ("tests_failed", 0.0)],
            &[],
        ),
        imported_with(
            EvidenceSource::MeasurementRuns,
            &[("runs", 5.0), ("flaky_test_percent", 0.0)],
            &[],
        ),
    ];
    let clean_out = assess_goals(&goals, &[], None, &clean).unwrap();
    assert_eq!(clean_out[0].status, GoalStatus::NoFindings);
    assert!(clean_out[0].findings.is_empty());
}

#[test]
fn new_evidence_source_advisories_map_to_goals_and_respect_scope() {
    let evidence = [
        imported_with(
            EvidenceSource::TrustBoundaries,
            &[],
            &[("trust-boundary-1", "services/orders/auth.rs", "error")],
        ),
        imported_with(
            EvidenceSource::RuntimeProfile,
            &[],
            &[("runtime-n-plus-one-1", "services/orders/repo.rs", "warning")],
        ),
        imported_with(
            EvidenceSource::StaticPerformance,
            &[],
            &[("static-n-plus-one-1", "services/orders/loop.rs", "warning")],
        ),
        imported_with(
            EvidenceSource::ApiContracts,
            &[],
            &[("api-breaking-1", "services/orders/openapi.yaml", "error")],
        ),
        imported_with(
            EvidenceSource::DataContracts,
            &[],
            &[(
                "data-drift-1",
                "services/orders/orders.odcs.yaml",
                "warning",
            )],
        ),
        imported_with(
            EvidenceSource::ResilienceSignals,
            &[],
            &[(
                "resilience-single-replica:orders",
                "services/orders/deploy.yaml",
                "warning",
            )],
        ),
        imported_with(
            EvidenceSource::ObservabilitySignals,
            &[],
            &[
                (
                    "observability-missing-telemetry-evidence:orders",
                    "services/orders/deploy.yaml",
                    "info",
                ),
                (
                    "observability-pii-in-logs:auth",
                    "services/orders/log.rs",
                    "warning",
                ),
            ],
        ),
        imported_with(
            EvidenceSource::PortabilitySignals,
            &[],
            &[
                (
                    "portability-unpinned-image:orders",
                    "services/orders/Dockerfile",
                    "warning",
                ),
                (
                    "portability-unpinned-image:billing",
                    "services/billing/Dockerfile",
                    "warning",
                ),
            ],
        ),
        imported_with(
            EvidenceSource::TestabilitySignals,
            &[],
            &[(
                "testability-untested-module:orders",
                "services/orders/core.rs",
                "warning",
            )],
        ),
        imported_with(
            EvidenceSource::HotspotProfiles,
            &[],
            &[(
                "hotspot-bus-factor:orders",
                "services/orders/core.rs",
                "warning",
            )],
        ),
        imported_with(
            EvidenceSource::QualitySarif,
            &[],
            &[("sarif-rule-1", "services/orders/core.rs", "warning")],
        ),
    ];
    let goals = [
        goal("Sec", Some(QualityAttribute::Security), &[]),
        goal("Perf", Some(QualityAttribute::PerformanceEfficiency), &[]),
        goal("Compat", Some(QualityAttribute::Compatibility), &[]),
        goal("Rel", Some(QualityAttribute::Reliability), &[]),
        goal(
            "Port",
            Some(QualityAttribute::Portability),
            &["services/orders/**"],
        ),
        goal("Maint", Some(QualityAttribute::Maintainability), &[]),
    ];
    let out = assess_goals(&goals, &[], None, &evidence).unwrap();
    for item in &out {
        assert_eq!(item.status, GoalStatus::Findings, "{}", item.goal);
    }
    assert!(out[0].findings.contains(&"trust-boundary-1".into()));
    assert!(
        out[0]
            .findings
            .contains(&"observability-pii-in-logs:auth".into())
    );
    assert!(out[0].findings.contains(&"sarif-rule-1".into()));
    assert!(
        !out[0]
            .findings
            .contains(&"observability-missing-telemetry-evidence:orders".into())
    );
    assert!(out[1].findings.contains(&"runtime-n-plus-one-1".into()));
    assert!(out[1].findings.contains(&"static-n-plus-one-1".into()));
    assert!(out[2].findings.contains(&"api-breaking-1".into()));
    assert!(out[2].findings.contains(&"data-drift-1".into()));
    assert!(
        out[3]
            .findings
            .contains(&"resilience-single-replica:orders".into())
    );
    assert!(
        out[3]
            .findings
            .contains(&"observability-missing-telemetry-evidence:orders".into())
    );
    assert!(
        !out[3]
            .findings
            .contains(&"observability-pii-in-logs:auth".into())
    );
    assert_eq!(out[4].findings, vec!["portability-unpinned-image:orders"]);
    assert!(
        out[5]
            .findings
            .contains(&"testability-untested-module:orders".into())
    );
    assert!(
        out[5]
            .findings
            .contains(&"hotspot-bus-factor:orders".into())
    );
    assert!(out[5].findings.contains(&"sarif-rule-1".into()));
}

#[test]
fn sub_attribute_without_attribute_falls_back_to_parent_characteristic() {
    let goals = [
        ArchitectureGoal {
            name: "Testable".into(),
            sub_attribute: Some(QualitySubAttribute::Testability),
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Interop".into(),
            sub_attribute: Some(QualitySubAttribute::Interoperability),
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Fail safe".into(),
            sub_attribute: Some(QualitySubAttribute::FailSafe),
            ..Default::default()
        },
    ];
    let evidence = [
        imported_with(
            EvidenceSource::TestabilitySignals,
            &[],
            &[("testability-untested-module:a", "src/a.rs", "warning")],
        ),
        imported_with(
            EvidenceSource::ApiContracts,
            &[],
            &[("api-breaking-1", "api/openapi.yaml", "error")],
        ),
    ];
    let out = assess_goals(&goals, &[], None, &evidence).unwrap();
    assert_eq!(out[0].attribute, Some(QualityAttribute::Maintainability));
    assert_eq!(out[0].sub_attribute, Some(QualitySubAttribute::Testability));
    assert_eq!(out[0].status, GoalStatus::Findings);
    assert_eq!(out[0].findings, vec!["testability-untested-module:a"]);

    assert_eq!(out[1].attribute, Some(QualityAttribute::Compatibility));
    assert_eq!(
        out[1].sub_attribute,
        Some(QualitySubAttribute::Interoperability)
    );
    assert_eq!(out[1].status, GoalStatus::Findings);
    assert_eq!(out[1].findings, vec!["api-breaking-1"]);

    assert_eq!(out[2].attribute, Some(QualityAttribute::Safety));
    assert_eq!(out[2].sub_attribute, Some(QualitySubAttribute::FailSafe));
    assert_eq!(out[2].status, GoalStatus::NotAssessable);
}

#[test]
fn sub_attribute_filters_maintainability_findings_and_advisories() {
    let findings = vec![
        finding("scc-1", FindingKind::Cycle, Severity::Error, &["src/a.rs"]),
        finding(
            "layer-1",
            FindingKind::LayerViolation,
            Severity::Error,
            &["src/a.rs"],
        ),
        finding(
            "dep-1",
            FindingKind::DependencyRule,
            Severity::Warning,
            &["src/a.rs"],
        ),
        finding(
            "target-1",
            FindingKind::TargetArchitecture,
            Severity::Error,
            &["src/a.rs"],
        ),
        finding(
            "metric-1",
            FindingKind::MetricThreshold,
            Severity::Info,
            &["src/a.rs"],
        ),
        finding(
            "orphan-1",
            FindingKind::Orphan,
            Severity::Info,
            &["src/a.rs"],
        ),
        finding(
            "owner-1",
            FindingKind::OwnershipRule,
            Severity::Warning,
            &["src/a.rs"],
        ),
    ];
    let evidence = [
        imported_with(
            EvidenceSource::HotspotProfiles,
            &[],
            &[("hotspot-1", "src/a.rs", "warning")],
        ),
        imported_with(
            EvidenceSource::TestabilitySignals,
            &[],
            &[("testability-1", "src/a.rs", "warning")],
        ),
        imported_with(
            EvidenceSource::QualitySarif,
            &[],
            &[("sarif-1", "src/a.rs", "warning")],
        ),
    ];
    let mk = |name: &str, sub: QualitySubAttribute| ArchitectureGoal {
        name: name.into(),
        attribute: Some(QualityAttribute::Maintainability),
        sub_attribute: Some(sub),
        ..Default::default()
    };
    let goals = [
        mk("Mod", QualitySubAttribute::Modularity),
        mk("Ana", QualitySubAttribute::Analysability),
        mk("Modif", QualitySubAttribute::Modifiability),
        mk("Test", QualitySubAttribute::Testability),
    ];
    let out = assess_goals(&goals, &findings, None, &evidence).unwrap();
    assert_eq!(
        out[0].findings,
        vec!["scc-1", "layer-1", "dep-1", "target-1"]
    );
    assert_eq!(out[1].findings, vec!["metric-1", "orphan-1", "sarif-1"]);
    assert_eq!(out[2].findings, vec!["owner-1", "hotspot-1"]);
    assert_eq!(out[3].findings, vec!["testability-1"]);
}

#[test]
fn sub_attribute_filters_reliability_and_security_advisories() {
    let evidence = [
        imported_with(EvidenceSource::TestResults, &[("tests_failed", 1.0)], &[]),
        imported_with(
            EvidenceSource::MeasurementRuns,
            &[("flaky_test_percent", 2.0)],
            &[],
        ),
        imported_with(
            EvidenceSource::ResilienceSignals,
            &[],
            &[(
                "resilience-single-replica:api",
                "deploy/api.yaml",
                "warning",
            )],
        ),
        imported_with(
            EvidenceSource::ObservabilitySignals,
            &[],
            &[
                (
                    "observability-missing-telemetry-evidence:api",
                    "deploy/api.yaml",
                    "info",
                ),
                ("observability-pii-in-logs:api", "src/api.rs", "warning"),
            ],
        ),
        imported_with(
            EvidenceSource::TrustBoundaries,
            &[],
            &[("trust-boundary-1", "src/api.rs", "error")],
        ),
    ];
    let mk = |name: &str, attr: QualityAttribute, sub: QualitySubAttribute| ArchitectureGoal {
        name: name.into(),
        attribute: Some(attr),
        sub_attribute: Some(sub),
        ..Default::default()
    };
    let goals = [
        mk(
            "FT",
            QualityAttribute::Reliability,
            QualitySubAttribute::FaultTolerance,
        ),
        mk(
            "Avail",
            QualityAttribute::Reliability,
            QualitySubAttribute::Availability,
        ),
        mk(
            "Ops",
            QualityAttribute::Reliability,
            QualitySubAttribute::Operability,
        ),
        mk(
            "Conf",
            QualityAttribute::Security,
            QualitySubAttribute::Confidentiality,
        ),
    ];
    let out = assess_goals(&goals, &[], None, &evidence).unwrap();
    for idx in [0, 1] {
        assert!(
            out[idx]
                .findings
                .contains(&"resilience-single-replica:api".into())
        );
        assert!(
            out[idx]
                .findings
                .contains(&"reliability-tests-failed".into())
        );
        assert!(
            out[idx]
                .findings
                .contains(&"reliability-flaky-tests".into())
        );
        assert!(
            !out[idx]
                .findings
                .contains(&"observability-missing-telemetry-evidence:api".into())
        );
    }
    assert_eq!(
        out[2].findings,
        vec!["observability-missing-telemetry-evidence:api"]
    );
    assert!(out[3].findings.contains(&"trust-boundary-1".into()));
    assert!(
        out[3]
            .findings
            .contains(&"observability-pii-in-logs:api".into())
    );
    assert!(
        !out[3]
            .findings
            .contains(&"observability-missing-telemetry-evidence:api".into())
    );
}

#[test]
fn thresholds_breach_on_reliability_performance_and_contract_kpis() {
    let evidence = [
        imported_with(EvidenceSource::TestResults, &[("tests_failed", 2.0)], &[]),
        imported_with(
            EvidenceSource::MeasurementRuns,
            &[("flaky_test_percent", 2.5), ("p95_latency_ms", 320.0)],
            &[],
        ),
        imported_with(EvidenceSource::Coverage, &[("coverage_percent", 65.0)], &[]),
        imported_with(EvidenceSource::Mutation, &[("killed_percent", 55.0)], &[]),
        imported_with(EvidenceSource::RuntimeProfile, &[("n_plus_one", 3.0)], &[]),
        imported_with(
            EvidenceSource::ApiContracts,
            &[("breaking_changes", 2.0)],
            &[],
        ),
    ];
    let goals = [
        ArchitectureGoal {
            name: "Rel breach".into(),
            attribute: Some(QualityAttribute::Reliability),
            thresholds: GoalThresholds {
                max_failed_tests: Some(1),
                max_flaky_test_percent: Some(1.0),
                min_coverage_percent: Some(80.0),
                min_mutation_killed_percent: Some(70.0),
                ..Default::default()
            },
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Perf breach".into(),
            attribute: Some(QualityAttribute::PerformanceEfficiency),
            thresholds: GoalThresholds {
                max_p95_latency_ms: Some(250.0),
                max_n_plus_one: Some(1),
                ..Default::default()
            },
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Compat breach".into(),
            attribute: Some(QualityAttribute::Compatibility),
            thresholds: GoalThresholds {
                max_breaking_changes: Some(0),
                ..Default::default()
            },
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Compat boundary pass".into(),
            attribute: Some(QualityAttribute::Compatibility),
            thresholds: GoalThresholds {
                max_breaking_changes: Some(2),
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    let out = assess_goals(&goals, &[], None, &evidence).unwrap();
    assert_eq!(out[0].status, GoalStatus::Findings);
    assert_eq!(out[0].threshold_breaches.len(), 4);
    assert_eq!(out[1].status, GoalStatus::Findings);
    assert_eq!(out[1].threshold_breaches.len(), 2);
    assert_eq!(out[2].status, GoalStatus::Findings);
    assert_eq!(out[2].threshold_breaches.len(), 1);
    assert_eq!(out[2].threshold_breaches[0].actual, 2.0);
    assert_eq!(out[2].threshold_breaches[0].limit, 0.0);
    assert!(!out[2].threshold_breaches[0].message.is_empty());
    assert_eq!(out[3].status, GoalStatus::NoFindings);
    assert!(out[3].threshold_breaches.is_empty());
}

#[test]
fn thresholds_breach_on_maintainability_and_portability_kpis() {
    let kpis = ReviewKpis {
        propagation_cost: vec![PropagationCost {
            scc_id: "scc-1".into(),
            size: 3,
            affected: 4,
            total: 10,
            pc: 0.4,
        }],
        tangledness: Some(Tangledness {
            tangled_nodes: 3,
            total: 10,
            quote: 0.3,
        }),
        ..Default::default()
    };
    let evidence = [
        imported_with(
            EvidenceSource::HotspotProfiles,
            &[("bus_factor_1_hotspots", 4.0)],
            &[],
        ),
        imported_with(
            EvidenceSource::PortabilitySignals,
            &[("unpinned_images", 3.0)],
            &[],
        ),
    ];
    let findings = [
        finding("scc-1", FindingKind::Cycle, Severity::Error, &["a"]),
        finding("scc-2", FindingKind::Cycle, Severity::Error, &["b"]),
    ];
    let goals = [
        ArchitectureGoal {
            name: "Maint breach".into(),
            attribute: Some(QualityAttribute::Maintainability),
            thresholds: GoalThresholds {
                max_findings: Some(1),
                max_propagation_cost: Some(0.2),
                max_tangledness: Some(0.1),
                max_bus_factor_1_hotspots: Some(1),
                ..Default::default()
            },
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Port breach".into(),
            attribute: Some(QualityAttribute::Portability),
            thresholds: GoalThresholds {
                max_unpinned_images: Some(0),
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    let out = assess_goals(&goals, &findings, Some(&kpis), &evidence).unwrap();
    assert_eq!(out[0].status, GoalStatus::Findings);
    assert_eq!(out[0].threshold_breaches.len(), 4);
    assert_eq!(out[1].status, GoalStatus::Findings);
    assert_eq!(out[1].threshold_breaches.len(), 1);
    assert_eq!(out[1].threshold_breaches[0].actual, 3.0);
    assert_eq!(out[1].threshold_breaches[0].limit, 0.0);
}

#[test]
fn thresholds_leave_unmeasured_metrics_as_gaps_without_breaches() {
    let evidence = [imported(EvidenceSource::Coverage, "ready")];
    let goals = [
        ArchitectureGoal {
            name: "Rel unmeasured".into(),
            attribute: Some(QualityAttribute::Reliability),
            thresholds: GoalThresholds {
                max_failed_tests: Some(0),
                max_flaky_test_percent: Some(0.0),
                min_coverage_percent: Some(80.0),
                min_mutation_killed_percent: Some(75.0),
                ..Default::default()
            },
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Maint unmeasured".into(),
            attribute: Some(QualityAttribute::Maintainability),
            thresholds: GoalThresholds {
                max_propagation_cost: Some(0.2),
                max_tangledness: Some(0.1),
                max_bus_factor_1_hotspots: Some(0),
                ..Default::default()
            },
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Port unmeasured".into(),
            attribute: Some(QualityAttribute::Portability),
            thresholds: GoalThresholds {
                max_unpinned_images: Some(0),
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    let out = assess_goals(&goals, &[], None, &evidence).unwrap();
    for assessment in &out {
        assert!(
            assessment.threshold_breaches.is_empty(),
            "unmeasured metric must never breach: {:?}",
            assessment.threshold_breaches
        );
    }
    assert_eq!(out[0].status, GoalStatus::NoFindings);
    assert!(out[0].gaps.iter().any(|g| g.contains("coverage")));
    assert!(out[0].gaps.iter().any(|g| g.contains("flaky")));
    assert_eq!(out[1].status, GoalStatus::NoFindings);
    assert!(out[1].gaps.iter().any(|g| g.contains("propagation_cost")));
    assert!(out[1].gaps.iter().any(|g| g.contains("tangledness")));
    assert!(out[1].gaps.iter().any(|g| g.contains("bus_factor")));
    assert_eq!(out[2].status, GoalStatus::NoEvidence);
    assert!(out[2].gaps.iter().any(|g| g.contains("unpinned_images")));
}

#[test]
fn composition_scope_sub_attribute_thresholds_unmeasured_gap_and_deterministic_order() {
    let goals = [ArchitectureGoal {
        name: "Modifiable orders".into(),
        priority: "P1".into(),
        attribute: None,
        sub_attribute: Some(QualitySubAttribute::Modifiability),
        scope: vec!["services/orders/**".into()],
        thresholds: GoalThresholds {
            max_bus_factor_1_hotspots: Some(1),
            max_propagation_cost: Some(0.25),
            max_tangledness: Some(0.1),
            ..Default::default()
        },
        ..Default::default()
    }];
    let findings = [
        finding(
            "owner-1",
            FindingKind::OwnershipRule,
            Severity::Warning,
            &["services/orders/a.rs"],
        ),
        finding(
            "owner-other",
            FindingKind::OwnershipRule,
            Severity::Warning,
            &["services/billing/b.rs"],
        ),
        finding(
            "scc-orders",
            FindingKind::Cycle,
            Severity::Error,
            &["services/orders/a.rs"],
        ),
    ];
    let kpis = ReviewKpis {
        propagation_cost: vec![PropagationCost {
            scc_id: "scc-orders".into(),
            size: 2,
            affected: 2,
            total: 10,
            pc: 0.2,
        }],
        tangledness: None,
        ..Default::default()
    };
    let evidence_a = [
        imported_with(
            EvidenceSource::HotspotProfiles,
            &[("bus_factor_1_hotspots", 2.0)],
            &[
                ("hotspot-z", "services/orders/z.rs", "warning"),
                ("hotspot-a", "services/orders/a.rs", "error"),
                ("hotspot-billing", "services/billing/b.rs", "error"),
            ],
        ),
        imported_with(
            EvidenceSource::TestabilitySignals,
            &[],
            &[("testability-orders", "services/orders/a.rs", "warning")],
        ),
    ];
    let evidence_b = [
        imported_with(
            EvidenceSource::TestabilitySignals,
            &[],
            &[("testability-orders", "services/orders/a.rs", "warning")],
        ),
        imported_with(
            EvidenceSource::HotspotProfiles,
            &[("bus_factor_1_hotspots", 2.0)],
            &[
                ("hotspot-billing", "services/billing/b.rs", "error"),
                ("hotspot-a", "services/orders/a.rs", "error"),
                ("hotspot-z", "services/orders/z.rs", "warning"),
            ],
        ),
    ];
    let out_a = assess_goals(&goals, &findings, Some(&kpis), &evidence_a).unwrap();
    let out_b = assess_goals(&goals, &findings, Some(&kpis), &evidence_b).unwrap();
    assert_eq!(
        out_a, out_b,
        "assessment must be independent of import ordering"
    );
    let g = &out_a[0];
    assert_eq!(g.attribute, Some(QualityAttribute::Maintainability));
    assert_eq!(g.sub_attribute, Some(QualitySubAttribute::Modifiability));
    assert_eq!(g.status, GoalStatus::Findings);
    assert_eq!(g.findings, vec!["owner-1", "hotspot-a", "hotspot-z"]);
    assert_eq!(g.threshold_breaches.len(), 1);
    assert_eq!(g.threshold_breaches[0].actual, 2.0);
    assert_eq!(g.threshold_breaches[0].limit, 1.0);
    assert!(g.gaps.iter().any(|gap| gap.contains("tangledness")));
    assert!(g.gaps.iter().any(|gap| gap.contains("project-wide")));
}

// SPEC: R3
#[test]
fn measured_zero_cycle_graph_reports_zero_propagation_cost_without_gap() {
    let kpis = ReviewKpis {
        propagation_cost: vec![],
        tangledness: Some(Tangledness {
            tangled_nodes: 0,
            total: 25,
            quote: 0.0,
        }),
        ..Default::default()
    };
    let goals = [
        ArchitectureGoal {
            name: "Acyclic and analysable crate graph".into(),
            attribute: Some(QualityAttribute::Maintainability),
            sub_attribute: Some(QualitySubAttribute::Analysability),
            thresholds: GoalThresholds {
                max_tangledness: Some(0.0),
                max_propagation_cost: Some(0.20),
                ..Default::default()
            },
            ..Default::default()
        },
        ArchitectureGoal {
            name: "Strict zero propagation cost".into(),
            attribute: Some(QualityAttribute::Maintainability),
            sub_attribute: Some(QualitySubAttribute::Analysability),
            thresholds: GoalThresholds {
                max_propagation_cost: Some(0.0),
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    let out = assess_goals(&goals, &[], Some(&kpis), &[]).unwrap();
    for assessment in &out {
        assert_eq!(assessment.status, GoalStatus::NoFindings);
        assert!(
            assessment.threshold_breaches.is_empty(),
            "0-cycle graph must not breach max_propagation_cost: {:?}",
            assessment.threshold_breaches
        );
        let pc = assessment
            .kpis
            .iter()
            .find(|k| k.name == "propagation_cost_max")
            .map(|k| k.value);
        assert_eq!(
            pc,
            Some(0.0),
            "measured 0-cycle graph must emit propagation_cost_max = 0.0, got kpis={:?}, gaps={:?}",
            assessment.kpis,
            assessment.gaps
        );
        assert!(
            !assessment
                .gaps
                .iter()
                .any(|gap| gap.contains("propagation_cost")),
            "measured 0-cycle graph must not report unmeasured propagation_cost gap: {:?}",
            assessment.gaps
        );
    }
}

// SPEC: R3
#[test]
fn unmeasured_or_partial_cyclic_kpis_keep_propagation_cost_gap() {
    let goal = ArchitectureGoal {
        name: "Acyclic and analysable crate graph".into(),
        attribute: Some(QualityAttribute::Maintainability),
        sub_attribute: Some(QualitySubAttribute::Analysability),
        thresholds: GoalThresholds {
            max_propagation_cost: Some(0.20),
            ..Default::default()
        },
        ..Default::default()
    };
    let default_kpis = ReviewKpis::default();
    let partial_cyclic = ReviewKpis {
        propagation_cost: vec![],
        tangledness: Some(Tangledness {
            tangled_nodes: 2,
            total: 10,
            quote: 0.2,
        }),
        ..Default::default()
    };
    let cases = [
        ("kpis=None", None),
        ("ReviewKpis::default()", Some(&default_kpis)),
        (
            "partial ReviewKpis with tangled_nodes>0",
            Some(&partial_cyclic),
        ),
    ];
    for (label, kpis) in cases {
        let out = assess_goals(std::slice::from_ref(&goal), &[], kpis, &[]).unwrap();
        assert_eq!(out[0].status, GoalStatus::NoFindings, "{label}");
        assert!(out[0].threshold_breaches.is_empty(), "{label}");
        assert!(
            !out[0].kpis.iter().any(|k| k.name == "propagation_cost_max"),
            "{label}: unmeasured propagation_cost must stay absent, got {:?}",
            out[0].kpis
        );
        assert!(
            out[0].gaps.iter().any(|gap| {
                gap == "Threshold max_propagation_cost could not be checked: propagation_cost was not measured."
            }),
            "{label}: expected unmeasured propagation_cost gap, got {:?}",
            out[0].gaps
        );
    }
}
