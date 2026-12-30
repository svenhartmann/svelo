//! Architecture tab, "Quality goals" page (R3, ADR 0003).

use std::collections::HashMap;
use std::path::Path;

use slint::SharedString;
use svelo_engine::core::{
    ArchitectureGoal, Config, Finding, GoalAssessment, GoalStatus, GoalThresholdBreach, Graph,
    QualitySubAttribute, Report, Severity,
};

use crate::tab_support::model;
use crate::ui::{ArcGoal, ArcGoalBreach, ArcGoalFinding, ArcGoals};

/// Run ISO/IEC 25010 quality goal assessment on the worker thread (pure `Send`).
pub(super) fn evaluate(
    root: &Path,
    config: &Config,
    graph: &Graph,
    report: &Report,
) -> Vec<GoalAssessment> {
    if config.architecture.goals.is_empty() {
        return Vec::new();
    }
    let kpis = graph.review_kpis.as_ref().or(report.review_kpis.as_ref());
    svelo_engine::quality_goal_assessment(root, config, graph, &report.findings, kpis)
}

/// Convert goal assessments, config metadata, and report findings into the Slint model.
pub(super) fn build_model(
    config: &Config,
    assessments: &[GoalAssessment],
    report: &Report,
) -> ArcGoals {
    let findings_by_id: HashMap<&str, &Finding> =
        report.findings.iter().map(|f| (f.id.as_str(), f)).collect();
    let (mut no_findings_count, mut findings_count, mut unassessed_count) = (0i32, 0i32, 0i32);
    let rows: Vec<ArcGoal> = assessments
        .iter()
        .enumerate()
        .map(|(idx, assessment)| {
            match assessment.status {
                GoalStatus::NoFindings => no_findings_count += 1,
                GoalStatus::Findings => findings_count += 1,
                GoalStatus::NoEvidence | GoalStatus::NotAssessable | GoalStatus::Unclassified => {
                    unassessed_count += 1;
                }
            }
            let cfg_goal = config_goal(config, idx, assessment);
            goal_row(assessment, cfg_goal, &findings_by_id)
        })
        .collect();
    ArcGoals {
        configured: !config.architecture.goals.is_empty() || !assessments.is_empty(),
        goals_count: rows.len() as i32,
        no_findings_count,
        findings_count,
        unassessed_count,
        goals: model(rows),
    }
}

fn config_goal<'a>(
    config: &'a Config,
    idx: usize,
    assessment: &GoalAssessment,
) -> Option<&'a ArchitectureGoal> {
    config
        .architecture
        .goals
        .get(idx)
        .filter(|g| g.name == assessment.goal)
        .or_else(|| {
            config
                .architecture
                .goals
                .iter()
                .find(|g| g.name == assessment.goal)
        })
}

fn goal_row(
    assessment: &GoalAssessment,
    cfg_goal: Option<&ArchitectureGoal>,
    findings_by_id: &HashMap<&str, &Finding>,
) -> ArcGoal {
    let priority = if !assessment.priority.is_empty() {
        assessment.priority.as_str()
    } else {
        cfg_goal.map_or("", |g| g.priority.as_str())
    };
    let sub_attr = assessment
        .sub_attribute
        .or_else(|| cfg_goal.and_then(|g| g.sub_attribute));
    let attr = assessment
        .attribute
        .or_else(|| cfg_goal.and_then(|g| g.attribute))
        .or_else(|| sub_attr.map(QualitySubAttribute::parent));
    let scope = if !assessment.scope.is_empty() {
        assessment.scope.join(", ")
    } else {
        cfg_goal.map_or_else(String::new, |g| g.scope.join(", "))
    };
    let breaches: Vec<ArcGoalBreach> = assessment
        .threshold_breaches
        .iter()
        .map(breach_row)
        .collect();
    let kpis: Vec<SharedString> = assessment
        .kpis
        .iter()
        .map(|k| format!("{}: {}", k.name, format_number(k.value)).into())
        .collect();
    let sources: Vec<SharedString> = assessment
        .evidence_sources
        .iter()
        .map(|e| {
            let mark = if e.present { "✓" } else { "–" };
            format!("{mark} {}", humanize_snake(e.source.as_str())).into()
        })
        .collect();
    let gaps: Vec<SharedString> = assessment.gaps.iter().map(|g| g.as_str().into()).collect();
    let findings: Vec<ArcGoalFinding> = assessment
        .findings
        .iter()
        .map(|id| finding_row(id, findings_by_id))
        .collect();
    ArcGoal {
        name: assessment.goal.as_str().into(),
        priority: priority.into(),
        attribute: attr
            .map(|a| humanize_snake(a.as_str()))
            .unwrap_or_default()
            .into(),
        sub_attribute: sub_attr
            .map(|s| humanize_snake(s.as_str()))
            .unwrap_or_default()
            .into(),
        scope: scope.into(),
        scenario: cfg_goal.map_or("", |g| g.scenario.as_str()).into(),
        enforce: cfg_goal.is_some_and(|g| g.enforce),
        status: assessment.status.as_str().into(),
        threshold_breaches: model(breaches),
        kpis: model(kpis),
        evidence_sources: model(sources),
        gaps: model(gaps),
        findings: model(findings),
    }
}

fn breach_row(b: &GoalThresholdBreach) -> ArcGoalBreach {
    ArcGoalBreach {
        metric: b.metric.as_str().into(),
        actual: format_number(b.actual).into(),
        limit: format_number(b.limit).into(),
        message: b.message.as_str().into(),
    }
}

fn finding_row(id: &str, findings_by_id: &HashMap<&str, &Finding>) -> ArcGoalFinding {
    let Some(f) = findings_by_id.get(id) else {
        return ArcGoalFinding {
            id: id.into(),
            severity: SharedString::new(),
            message: id.into(),
            file: SharedString::new(),
            line: 1,
            location: SharedString::new(),
        };
    };
    let severity = match f.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    };
    let message = f.message.as_deref().filter(|m| !m.is_empty()).unwrap_or(id);
    let (file, line, location) = match f.evidence.first() {
        Some(r) if !r.file.is_empty() => {
            let line = r.line.max(1);
            (r.file.clone(), line as i32, format!("{}:{line}", r.file))
        }
        _ => (String::new(), 1, String::new()),
    };
    ArcGoalFinding {
        id: f.id.as_str().into(),
        severity: severity.into(),
        message: message.into(),
        file: file.into(),
        line,
        location: location.into(),
    }
}

fn humanize_snake(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, ch) in s.chars().enumerate() {
        if ch == '_' {
            out.push(' ');
        } else if i == 0 {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn format_number(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    if (v - v.round()).abs() < 1e-9 {
        return format!("{v:.0}");
    }
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use slint::Model;
    use svelo_engine::core::{
        ArchitectureGoal, Config, EvidenceSource, Finding, FindingKind, GoalAssessment,
        GoalEvidenceSource, GoalKpi, GoalStatus, GoalThresholdBreach, QualityAttribute,
        QualitySubAttribute, Ref, Report, Severity, Status, Summary,
    };

    use super::build_model;
    use crate::ui::{ArcGoal, ArcGoalBreach, ArcGoalFinding, ArcGoals};

    fn empty_report(findings: Vec<Finding>) -> Report {
        Report {
            schema_version: 1,
            summary: Summary {
                nodes: 0,
                edges: 0,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: Status::Pass,
                ccd: 0,
                acd: 0.0,
                nccd: 0.0,
            },
            config: BTreeMap::new(),
            findings,
            metrics: BTreeMap::new(),
            semantic: None,
            review_kpis: None,
        }
    }

    fn sample_assessment(goal: &str, status: GoalStatus) -> GoalAssessment {
        GoalAssessment {
            goal: goal.into(),
            priority: String::new(),
            attribute: None,
            sub_attribute: None,
            scope: Vec::new(),
            status,
            findings: Vec::new(),
            finding_count_by_severity: BTreeMap::new(),
            kpis: Vec::new(),
            evidence_sources: Vec::new(),
            threshold_breaches: Vec::new(),
            gaps: Vec::new(),
        }
    }

    fn tr_texts(slint: &str) -> Vec<String> {
        let mut out = Vec::new();
        for rest in slint.split("@tr(\"").skip(1) {
            let mut s = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => s.extend(chars.next()),
                    c => s.push(c),
                }
            }
            if !s.is_empty() && !chars.as_str().trim_start().starts_with("=>") {
                out.push(s);
            }
        }
        out
    }

    // SPEC: R3
    #[test]
    fn empty_goals_config_sets_unconfigured_and_zero_counts() {
        let m: ArcGoals = build_model(&Config::default(), &[], &empty_report(Vec::new()));
        assert!(!m.configured);
        assert_eq!(m.goals_count, 0);
        assert_eq!(m.no_findings_count, 0);
        assert_eq!(m.findings_count, 0);
        assert_eq!(m.unassessed_count, 0);
        assert_eq!(m.goals.row_count(), 0);
    }

    // SPEC: R3
    #[test]
    fn all_five_goal_statuses_map_counts_and_never_render_pass() {
        let specs = [
            (
                "Modular core",
                GoalStatus::NoFindings,
                Some(QualityAttribute::Maintainability),
            ),
            (
                "Fault tolerance",
                GoalStatus::Findings,
                Some(QualityAttribute::Reliability),
            ),
            (
                "Zero CVEs",
                GoalStatus::NoEvidence,
                Some(QualityAttribute::Security),
            ),
            (
                "Accessible UI",
                GoalStatus::NotAssessable,
                Some(QualityAttribute::Usability),
            ),
            ("Happy devs", GoalStatus::Unclassified, None),
        ];
        let mut cfg = Config::default();
        let mut assessments = Vec::new();
        for (name, status, attr) in specs {
            cfg.architecture.goals.push(ArchitectureGoal {
                name: name.into(),
                attribute: attr,
                ..Default::default()
            });
            let mut a = sample_assessment(name, status);
            a.attribute = attr;
            assessments.push(a);
        }
        let m: ArcGoals = build_model(&cfg, &assessments, &empty_report(Vec::new()));
        assert!(m.configured);
        assert_eq!(m.goals_count, 5);
        assert_eq!(m.no_findings_count, 1);
        assert_eq!(m.findings_count, 1);
        assert_eq!(m.unassessed_count, 3);
        assert_eq!(m.goals.row_count(), 5);
        let statuses: Vec<String> = m.goals.iter().map(|g| g.status.to_string()).collect();
        assert_eq!(
            statuses,
            [
                "no_findings",
                "findings",
                "no_evidence",
                "not_assessable",
                "unclassified",
            ]
        );
        // ADR 0003: NoFindings must never read as "Pass" or "Goal met".
        for g in m.goals.iter() {
            let lower = g.status.to_ascii_lowercase();
            assert!(!lower.contains("pass"), "ADR 0003 forbids pass: {lower}");
            assert!(
                !lower.contains("goal met"),
                "ADR 0003 forbids goal met: {lower}"
            );
        }
    }

    // SPEC: R3
    #[test]
    fn config_join_populates_enforce_scenario_priority_and_iso_attributes() {
        let mut cfg = Config::default();
        cfg.architecture.goals = vec![
            ArchitectureGoal {
                name: "Fault tolerance".into(),
                priority: "P0".into(),
                attribute: Some(QualityAttribute::Reliability),
                sub_attribute: Some(QualitySubAttribute::FaultTolerance),
                scope: vec!["crates/api/**".into()],
                scenario: "Survive single replica failure within 5s".into(),
                enforce: true,
                ..Default::default()
            },
            ArchitectureGoal {
                name: "Modular core".into(),
                priority: "P2".into(),
                sub_attribute: Some(QualitySubAttribute::Modularity),
                ..Default::default()
            },
            ArchitectureGoal {
                name: "Unclassified wish".into(),
                ..Default::default()
            },
        ];
        let mut a0 = sample_assessment("Fault tolerance", GoalStatus::NoFindings);
        a0.attribute = Some(QualityAttribute::Reliability);
        a0.sub_attribute = Some(QualitySubAttribute::FaultTolerance);
        a0.scope = vec!["crates/api/**".into()];
        let mut a1 = sample_assessment("Modular core", GoalStatus::NoFindings);
        a1.priority = "P2".into();
        a1.attribute = Some(QualityAttribute::Maintainability);
        a1.sub_attribute = Some(QualitySubAttribute::Modularity);
        let a2 = sample_assessment("Unclassified wish", GoalStatus::Unclassified);

        let m = build_model(&cfg, &[a0, a1, a2], &empty_report(Vec::new()));
        let g0: ArcGoal = m.goals.row_data(0).expect("goal 0");
        assert_eq!(g0.name, "Fault tolerance");
        assert!(g0.enforce);
        assert_eq!(g0.priority, "P0");
        assert_eq!(g0.scenario, "Survive single replica failure within 5s");
        assert_eq!(
            g0.attribute.to_ascii_lowercase().replace(' ', "_"),
            "reliability"
        );
        assert_eq!(
            g0.sub_attribute.to_ascii_lowercase().replace(' ', "_"),
            "fault_tolerance"
        );
        assert!(g0.scope.contains("crates/api/**"));

        let g1: ArcGoal = m.goals.row_data(1).expect("goal 1");
        assert!(!g1.enforce);
        assert_eq!(g1.priority, "P2");
        assert!(g1.scenario.is_empty());
        assert_eq!(
            g1.attribute.to_ascii_lowercase().replace(' ', "_"),
            "maintainability"
        );
        assert_eq!(
            g1.sub_attribute.to_ascii_lowercase().replace(' ', "_"),
            "modularity"
        );
        assert!(g1.scope.is_empty());

        let g2: ArcGoal = m.goals.row_data(2).expect("goal 2");
        assert!(!g2.enforce);
        assert!(g2.attribute.is_empty());
        assert!(g2.sub_attribute.is_empty());
    }

    // SPEC: R3
    #[test]
    fn threshold_breaches_kpis_evidence_sources_and_gaps_are_mapped() {
        let mut cfg = Config::default();
        cfg.architecture.goals.push(ArchitectureGoal {
            name: "Low latency".into(),
            attribute: Some(QualityAttribute::PerformanceEfficiency),
            ..Default::default()
        });
        let mut a = sample_assessment("Low latency", GoalStatus::Findings);
        a.attribute = Some(QualityAttribute::PerformanceEfficiency);
        a.threshold_breaches.push(GoalThresholdBreach {
            metric: "max_p95_latency_ms".into(),
            actual: 420.5,
            limit: 250.0,
            message: "p95 latency above threshold".into(),
        });
        a.kpis = vec![
            GoalKpi {
                name: "coverage.coverage_percent".into(),
                value: 82.5,
            },
            GoalKpi {
                name: "review.tangledness".into(),
                value: 0.15,
            },
        ];
        a.evidence_sources = vec![
            GoalEvidenceSource {
                source: EvidenceSource::StaticAnalysis,
                present: true,
            },
            GoalEvidenceSource {
                source: EvidenceSource::RuntimeProfile,
                present: false,
            },
        ];
        a.gaps = vec!["No runtime trace imported (.svelo/runtime.json)".into()];

        let m = build_model(&cfg, &[a], &empty_report(Vec::new()));
        let g: ArcGoal = m.goals.row_data(0).expect("goal 0");
        assert_eq!(g.threshold_breaches.row_count(), 1);
        let b: ArcGoalBreach = g.threshold_breaches.row_data(0).expect("breach 0");
        assert_eq!(b.metric, "max_p95_latency_ms");
        assert!(b.actual.contains("420.5"), "actual: {}", b.actual);
        assert!(b.limit.contains("250"), "limit: {}", b.limit);
        assert_ne!(b.actual, b.limit);
        assert_eq!(b.message, "p95 latency above threshold");

        assert_eq!(g.kpis.row_count(), 2);
        let k0 = g.kpis.row_data(0).expect("kpi 0");
        let k1 = g.kpis.row_data(1).expect("kpi 1");
        assert!(
            k0.contains("coverage_percent") && k0.contains("82.5"),
            "{k0}"
        );
        assert!(k1.contains("tangledness") && k1.contains("0.15"), "{k1}");

        assert_eq!(g.evidence_sources.row_count(), 2);
        assert!(g.evidence_sources.iter().any(|s| {
            s.to_ascii_lowercase()
                .replace(' ', "_")
                .contains("static_analysis")
        }));
        assert_eq!(g.gaps.row_count(), 1);
        assert_eq!(
            g.gaps.row_data(0).expect("gap 0"),
            "No runtime trace imported (.svelo/runtime.json)"
        );
    }

    // SPEC: R3
    #[test]
    fn findings_join_populates_evidence_locations_and_falls_back_honestly() {
        let mut cfg = Config::default();
        cfg.architecture.goals.push(ArchitectureGoal {
            name: "Clean layers".into(),
            attribute: Some(QualityAttribute::Maintainability),
            ..Default::default()
        });
        let with_evidence = Finding {
            kind: FindingKind::LayerViolation,
            id: "layer-1".into(),
            severity: Severity::Error,
            message: Some("Domain imports infrastructure".into()),
            evidence: vec![Ref {
                file: "src/domain/order.rs".into(),
                line: 42,
                raw: "use crate::infra::db;".into(),
            }],
            nodes: vec!["src/domain/order.rs".into()],
            edge_count: 1,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
        };
        let without_evidence = Finding {
            kind: FindingKind::Cycle,
            id: "scc-1".into(),
            severity: Severity::Warning,
            message: Some("Cycle between a and b".into()),
            evidence: Vec::new(),
            ..with_evidence.clone()
        };
        let report = empty_report(vec![with_evidence, without_evidence]);
        let mut a = sample_assessment("Clean layers", GoalStatus::Findings);
        a.attribute = Some(QualityAttribute::Maintainability);
        a.findings = vec![
            "layer-1".into(),
            "scc-1".into(),
            "CVE-2026-9999@serde".into(),
        ];

        let m = build_model(&cfg, &[a], &report);
        let g: ArcGoal = m.goals.row_data(0).expect("goal 0");
        assert_eq!(g.findings.row_count(), 3);

        let f0: ArcGoalFinding = g.findings.row_data(0).expect("finding 0");
        assert_eq!(f0.id, "layer-1");
        assert_eq!(f0.severity, "error");
        assert_eq!(f0.message, "Domain imports infrastructure");
        assert_eq!(f0.file, "src/domain/order.rs");
        assert_eq!(f0.line, 42);
        assert_eq!(f0.location, "src/domain/order.rs:42");

        let f1: ArcGoalFinding = g.findings.row_data(1).expect("finding 1");
        assert_eq!(f1.id, "scc-1");
        assert_eq!(f1.severity, "warning");
        assert_eq!(f1.message, "Cycle between a and b");
        assert!(f1.file.is_empty());
        assert!(f1.location.is_empty());

        let f2: ArcGoalFinding = g.findings.row_data(2).expect("finding 2");
        assert_eq!(f2.id, "CVE-2026-9999@serde");
        assert!(f2.message.contains("CVE-2026-9999@serde"), "{}", f2.message);
        assert!(f2.file.is_empty());
        assert!(f2.location.is_empty());
    }

    // SPEC: R3
    #[test]
    fn goals_slint_wiring_adr0003_and_german_translations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ui = root.join("../svelo-desktop-ui/ui");
        let goals_slint = std::fs::read_to_string(ui.join("architecture_goals.slint"))
            .expect("architecture_goals.slint must exist");
        let view_slint = std::fs::read_to_string(ui.join("architecture_view.slint"))
            .expect("architecture_view.slint must exist");
        let state_rs = std::fs::read_to_string(root.join("src/architecture_ui/state.rs"))
            .expect("architecture_ui/state.rs must exist");

        for decl in [
            "export component GoalsPanel",
            "export struct ArcGoals",
            "export struct ArcGoal",
            "export struct ArcGoalBreach",
            "export struct ArcGoalFinding",
        ] {
            assert!(
                goals_slint.contains(decl),
                "missing `{decl}` in architecture_goals.slint"
            );
        }
        assert!(view_slint.contains("architecture_goals.slint"));
        assert!(view_slint.contains("open-goals"));
        assert!(view_slint.contains("@tr(\"Quality goals\")"));
        assert!(state_rs.contains("SVELO_DESKTOP_ARC_GOALS"));

        let mut texts = tr_texts(&goals_slint);
        assert!(
            texts.len() >= 8,
            "architecture_goals.slint has too few @tr strings"
        );
        for required in [
            "No findings",
            "Findings",
            "No evidence",
            "Not assessable",
            "Unclassified",
            "Configure goals in Settings",
        ] {
            assert!(
                texts.iter().any(|t| t == required),
                "missing required @tr({required:?}) in architecture_goals.slint"
            );
        }
        for t in &texts {
            let lower = t.to_ascii_lowercase();
            assert!(
                lower != "pass" && !lower.contains("goal met"),
                "ADR 0003 forbids Pass / Goal met in UI text: {t:?}"
            );
        }
        texts.push("Quality goals".into());
        let po = crate::tab_support::texts_check::po_de();
        let missing: Vec<_> = texts
            .iter()
            .filter(|t| po.get(t.as_str()).is_none_or(|g| g.is_empty()))
            .collect();
        assert!(
            missing.is_empty(),
            "missing German translations: {missing:?}"
        );
    }
}
