//! Quality goal assessment with the fixed evidence mapping of
//! docs/adr/0003-quality-goal-assessment.md. A goal is linked to findings
//! only through its declared ISO/IEC 25010 characteristic; nothing is
//! inferred from goal names, and no outcome reads as "goal met".
use crate::goals_eval::{apply_imported_source, finding_matches_sub_attribute, push_finding};
use crate::goals_thresholds::evaluate_thresholds;
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::BTreeMap;
use svelo_core::{
    ArchitectureGoal, EvidenceSource, Finding, FindingKind, GoalAssessment, GoalEvidenceSource,
    GoalKpi, GoalStatus, ImportedEvidence, QualityAttribute, QualitySubAttribute, ReviewKpis,
    Severity, SveloError,
};

const NO_FINDINGS: &str = "No findings from the available sources; absent findings are not proof that the goal is reached.";

/// The characteristic a finding kind is evidence for. Exhaustive on purpose:
/// a new finding kind has to be placed in the mapping.
pub fn finding_attribute(kind: FindingKind) -> QualityAttribute {
    match kind {
        FindingKind::Cycle
        | FindingKind::LayerViolation
        | FindingKind::LayerUnranked
        | FindingKind::DependencyRule
        | FindingKind::OwnershipRule
        | FindingKind::TargetArchitecture
        | FindingKind::Convention
        | FindingKind::MetricThreshold
        | FindingKind::Orphan => QualityAttribute::Maintainability,
        // Licence findings exist only in `check` output (ADR 0016); a
        // dependency's licence is a maintenance fact of the dependency set.
        FindingKind::License => QualityAttribute::Maintainability,
        // Search-quality findings appear only in `check`/review output; goals
        // read them per rule through the `search_definitions` source (ADR 0003).
        FindingKind::SearchQuality => QualityAttribute::Maintainability,
        // Declarative fitness rules encode maintainability/structural policies (ADR 0032).
        FindingKind::FitnessRule => QualityAttribute::Maintainability,
        // Quality-goal gate findings project goal violations themselves (ADR 0003).
        FindingKind::QualityGoal => QualityAttribute::Maintainability,
    }
}

/// The evidence sources Svelo has for a characteristic; empty means
/// the characteristic is not assessable.
pub fn goal_evidence_sources(attribute: QualityAttribute) -> &'static [EvidenceSource] {
    use EvidenceSource::*;
    match attribute {
        QualityAttribute::Maintainability => &[
            StaticAnalysis,
            ReviewKpis,
            SearchDefinitions,
            HotspotProfiles,
            QualitySarif,
            TestabilitySignals,
        ],
        QualityAttribute::Security => &[
            DependencyAdvisories,
            TrustBoundaries,
            ObservabilitySignals,
            QualitySarif,
        ],
        QualityAttribute::PerformanceEfficiency => &[
            MeasurementRuns,
            RuntimeProfile,
            StaticPerformance,
            SearchDefinitions,
        ],
        QualityAttribute::Reliability => &[
            TestResults,
            Coverage,
            Mutation,
            MeasurementRuns,
            ResilienceSignals,
            ObservabilitySignals,
            SearchDefinitions,
        ],
        QualityAttribute::Compatibility => &[ApiContracts, DataContracts],
        QualityAttribute::Portability => &[PortabilitySignals],
        QualityAttribute::FunctionalSuitability
        | QualityAttribute::Usability
        | QualityAttribute::Safety => &[],
    }
}

/// One assessment per goal, in the given order.
pub fn assess_goals(
    goals: &[ArchitectureGoal],
    findings: &[Finding],
    kpis: Option<&ReviewKpis>,
    imported: &[ImportedEvidence],
) -> Result<Vec<GoalAssessment>, SveloError> {
    let evidence = Evidence {
        findings,
        kpis,
        imported,
    };
    goals
        .iter()
        .map(|goal| Ok(evidence.assess(goal, &compile_scope(goal)?)))
        .collect()
}

fn compile_scope(goal: &ArchitectureGoal) -> Result<GlobSet, SveloError> {
    let invalid = |err: globset::Error| {
        SveloError::Config(format!("architecture.goals[{}].scope: {err}", goal.name))
    };
    let mut builder = GlobSetBuilder::new();
    for pattern in &goal.scope {
        builder.add(Glob::new(pattern).map_err(invalid)?);
    }
    builder.build().map_err(invalid)
}

struct Evidence<'a> {
    findings: &'a [Finding],
    kpis: Option<&'a ReviewKpis>,
    imported: &'a [ImportedEvidence],
}

impl Evidence<'_> {
    fn assess(&self, goal: &ArchitectureGoal, scope: &GlobSet) -> GoalAssessment {
        let effective_attribute = goal
            .attribute
            .or_else(|| goal.sub_attribute.map(QualitySubAttribute::parent));
        let mut out = GoalAssessment {
            goal: goal.name.clone(),
            priority: goal.priority.clone(),
            attribute: effective_attribute,
            sub_attribute: goal.sub_attribute,
            scope: goal.scope.clone(),
            status: GoalStatus::Unclassified,
            findings: vec![],
            finding_count_by_severity: BTreeMap::new(),
            kpis: vec![],
            evidence_sources: vec![],
            threshold_breaches: vec![],
            gaps: vec![],
        };
        let Some(attribute) = effective_attribute else {
            out.gaps.push(format!(
                "Which ISO 25010 characteristic does {:?} address?",
                goal.name
            ));
            return out;
        };
        let sources = goal_evidence_sources(attribute);
        if sources.is_empty() {
            out.status = GoalStatus::NotAssessable;
            out.gaps.push(format!(
                "Svelo has no evidence source for {}.",
                attribute.as_str()
            ));
            return out;
        }
        out.evidence_sources = sources
            .iter()
            .map(|&source| GoalEvidenceSource {
                source,
                present: self.present(source),
            })
            .collect();
        let usable = self.collect_evidence(&mut out, attribute, sources, scope);
        evaluate_thresholds(&mut out, &goal.thresholds, usable);
        out.status = if !out.findings.is_empty() || !out.threshold_breaches.is_empty() {
            GoalStatus::Findings
        } else if usable {
            out.gaps.push(NO_FINDINGS.into());
            GoalStatus::NoFindings
        } else {
            GoalStatus::NoEvidence
        };
        out
    }

    fn present(&self, source: EvidenceSource) -> bool {
        match source {
            EvidenceSource::StaticAnalysis => true,
            EvidenceSource::ReviewKpis => self.kpis.is_some(),
            _ => self.snapshot(source).is_some(),
        }
    }

    fn snapshot(&self, source: EvidenceSource) -> Option<&ImportedEvidence> {
        self.imported.iter().find(|e| e.source == source)
    }

    fn collect_evidence(
        &self,
        out: &mut GoalAssessment,
        attribute: QualityAttribute,
        sources: &[EvidenceSource],
        scope: &GlobSet,
    ) -> bool {
        if attribute == QualityAttribute::Maintainability {
            self.collect_static_findings(out, scope);
            self.collect_review_kpis(out);
            self.collect_imported(out, attribute, sources, scope, false);
            return true;
        }
        self.collect_imported(out, attribute, sources, scope, true)
    }

    fn collect_static_findings(&self, out: &mut GoalAssessment, scope: &GlobSet) {
        for finding in self.findings {
            if finding.kind == FindingKind::QualityGoal {
                continue;
            }
            let in_scope =
                out.scope.is_empty() || finding.nodes.iter().any(|node| scope.is_match(node));
            if finding_attribute(finding.kind) == QualityAttribute::Maintainability
                && finding_matches_sub_attribute(finding.kind, out.sub_attribute)
                && in_scope
            {
                push_finding(out, finding.id.clone(), severity_name(finding.severity));
            }
        }
    }

    fn collect_review_kpis(&self, out: &mut GoalAssessment) {
        match self.kpis {
            Some(kpis) => out.kpis = maintainability_kpis(kpis),
            None => out
                .gaps
                .push("Review KPIs were not measured in this analysis.".into()),
        }
        if !out.scope.is_empty() && self.kpis.is_some() {
            out.gaps.push(
                "Review KPIs are project-wide; the goal's scope is not applied to them.".into(),
            );
        }
    }

    fn collect_imported(
        &self,
        out: &mut GoalAssessment,
        attribute: QualityAttribute,
        sources: &[EvidenceSource],
        scope: &GlobSet,
        report_missing: bool,
    ) -> bool {
        let mut usable = false;
        let mut has_kpis = false;
        for &source in sources {
            if matches!(
                source,
                EvidenceSource::StaticAnalysis | EvidenceSource::ReviewKpis
            ) {
                continue;
            }
            let Some(snapshot) = self.snapshot(source) else {
                if report_missing {
                    push_missing_gap(out, source);
                }
                continue;
            };
            if apply_imported_source(out, attribute, snapshot, scope) {
                usable = true;
                if !snapshot.kpis.is_empty() {
                    has_kpis = true;
                }
            }
        }
        if has_kpis && !out.scope.is_empty() {
            out.gaps.push(
                "Imported counts are project-wide; the goal's scope is not applied to them.".into(),
            );
        }
        usable
    }
}

fn push_missing_gap(out: &mut GoalAssessment, source: EvidenceSource) {
    if source == EvidenceSource::DependencyAdvisories {
        out.gaps.push(
            "No saved dependency security scan (.svelo/security.json); run svelo security explicitly."
                .into(),
        );
    } else {
        out.gaps
            .push(format!("No imported {} evidence.", source.as_str()));
    }
}

fn maintainability_kpis(kpis: &ReviewKpis) -> Vec<GoalKpi> {
    let kpi = |name: &str, value: f64| GoalKpi {
        name: name.into(),
        value,
    };
    let mut out = vec![];
    if let Some(max) = kpis.propagation_cost.iter().map(|c| c.pc).reduce(f64::max) {
        out.push(kpi("propagation_cost_max", max));
    } else if kpis
        .tangledness
        .as_ref()
        .is_some_and(|t| t.tangled_nodes == 0)
    {
        out.push(kpi("propagation_cost_max", 0.0));
    }
    if let Some(tangled) = &kpis.tangledness {
        out.push(kpi("tangledness", tangled.quote));
    }
    out.push(kpi("sdp_violations", kpis.sdp_violations.len() as f64));
    if let Some(zones) = &kpis.zones {
        out.push(kpi("zone_of_pain", zones.zone_of_pain as f64));
        out.push(kpi("zone_of_uselessness", zones.zone_of_uselessness as f64));
    }
    out
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

#[cfg(test)]
mod quality_goal_finding_tests {
    use super::*;

    fn mk_finding(id: &str, kind: FindingKind, nodes: &[&str]) -> Finding {
        Finding {
            kind,
            id: id.into(),
            severity: Severity::Error,
            message: Some("msg".into()),
            evidence: vec![],
            nodes: nodes.iter().map(|n| (*n).into()).collect(),
            edge_count: 0,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: vec![],
        }
    }

    #[test]
    fn quality_goal_findings_are_mapped_and_ignored_during_assessment() {
        let _attr = finding_attribute(FindingKind::QualityGoal);
        let goals = vec![
            ArchitectureGoal {
                name: "Maintainable".into(),
                attribute: Some(QualityAttribute::Maintainability),
                ..Default::default()
            },
            ArchitectureGoal {
                name: "Scoped".into(),
                attribute: Some(QualityAttribute::Maintainability),
                scope: vec!["src/**".into()],
                ..Default::default()
            },
        ];
        let only_goal = vec![mk_finding(
            "goal:maintainable:scc-1",
            FindingKind::QualityGoal,
            &["src/a.rs"],
        )];
        let assessed = assess_goals(&goals, &only_goal, None, &[]).expect("assess");
        for out in &assessed {
            assert_eq!(out.status, GoalStatus::NoFindings);
            assert!(out.findings.is_empty(), "{:?}", out.findings);
            assert!(out.finding_count_by_severity.is_empty());
        }

        let mixed = vec![
            mk_finding("scc-1", FindingKind::Cycle, &["src/a.rs"]),
            mk_finding(
                "goal:maintainable:scc-1",
                FindingKind::QualityGoal,
                &["src/a.rs"],
            ),
        ];
        let with_cycle = assess_goals(&goals, &mixed, None, &[]).expect("assess mixed");
        assert_eq!(with_cycle[0].findings, vec!["scc-1"]);
        assert_eq!(with_cycle[1].findings, vec!["scc-1"]);
    }
}
