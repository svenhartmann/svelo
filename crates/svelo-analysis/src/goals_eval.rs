//! Evidence evaluation, hard-defect derivation, and ISO/IEC 25010 sub-attribute
//! filtering for quality goal assessments.
use globset::GlobSet;
use svelo_core::{
    EvidenceSource, FindingKind, GoalAdvisory, GoalAssessment, GoalKpi, ImportedEvidence,
    QualityAttribute, QualitySubAttribute,
};

/// Whether a static structural finding belongs to the declared sub-characteristic.
pub(crate) fn finding_matches_sub_attribute(
    kind: FindingKind,
    sub: Option<QualitySubAttribute>,
) -> bool {
    let Some(sub) = sub else {
        return true;
    };
    match sub {
        QualitySubAttribute::Modularity => matches!(
            kind,
            FindingKind::Cycle
                | FindingKind::LayerViolation
                | FindingKind::LayerUnranked
                | FindingKind::DependencyRule
                | FindingKind::TargetArchitecture
                | FindingKind::FitnessRule
        ),
        QualitySubAttribute::Analysability => matches!(
            kind,
            FindingKind::MetricThreshold
                | FindingKind::Orphan
                | FindingKind::Convention
                | FindingKind::SearchQuality
        ),
        QualitySubAttribute::Modifiability => matches!(kind, FindingKind::OwnershipRule),
        QualitySubAttribute::Reusability => matches!(
            kind,
            FindingKind::DependencyRule
                | FindingKind::TargetArchitecture
                | FindingKind::License
                | FindingKind::FitnessRule
        ),
        _ => false,
    }
}

/// Applies one imported evidence snapshot to `out` and returns whether the
/// snapshot contributed usable evidence for the goal's scope.
pub(crate) fn apply_imported_source(
    out: &mut GoalAssessment,
    attr: QualityAttribute,
    snapshot: &ImportedEvidence,
    scope: &GlobSet,
) -> bool {
    note_status(out, snapshot);
    extend_sorted_kpis(out, snapshot);
    match snapshot.source {
        EvidenceSource::DependencyAdvisories => apply_dependency_advisories(out, snapshot),
        EvidenceSource::SearchDefinitions => {
            apply_search_advisories(out, attr, snapshot);
            true
        }
        EvidenceSource::TestResults | EvidenceSource::MeasurementRuns => {
            apply_hard_defects(out, attr, snapshot);
            true
        }
        EvidenceSource::Coverage | EvidenceSource::Mutation => true,
        EvidenceSource::StaticAnalysis | EvidenceSource::ReviewKpis => true,
        _ => {
            apply_scoped_advisories(out, attr, snapshot, scope);
            true
        }
    }
}

pub(crate) fn push_finding(out: &mut GoalAssessment, id: String, severity: &str) {
    out.findings.push(id);
    *out.finding_count_by_severity
        .entry(severity.into())
        .or_default() += 1;
}

fn note_status(out: &mut GoalAssessment, snapshot: &ImportedEvidence) {
    if snapshot.status != "ready" {
        out.gaps.push(format!(
            "{} evidence is {}.",
            snapshot.source.as_str(),
            snapshot.status
        ));
    }
}

fn extend_sorted_kpis(out: &mut GoalAssessment, snapshot: &ImportedEvidence) {
    let mut kpis: Vec<&GoalKpi> = snapshot.kpis.iter().collect();
    kpis.sort_by(|a, b| a.name.cmp(&b.name));
    let prefix = snapshot.source.as_str();
    out.kpis.extend(kpis.into_iter().map(|kpi| GoalKpi {
        name: format!("{prefix}.{}", kpi.name),
        value: kpi.value,
    }));
}

fn sorted_advisories(snapshot: &ImportedEvidence) -> Vec<&GoalAdvisory> {
    let mut advisories: Vec<&GoalAdvisory> = snapshot.advisories.iter().collect();
    advisories.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then_with(|| a.package.cmp(&b.package))
            .then_with(|| a.severity.cmp(&b.severity))
    });
    advisories
}

fn apply_dependency_advisories(out: &mut GoalAssessment, snapshot: &ImportedEvidence) -> bool {
    if !out.scope.is_empty() {
        out.gaps.push(
            "Dependency advisories name manifests, not modules; they are not assigned to a scoped goal."
                .into(),
        );
        return false;
    }
    let matches_sub = matches!(
        out.sub_attribute,
        None | Some(QualitySubAttribute::Integrity | QualitySubAttribute::Resistance)
    );
    if !matches_sub {
        return true;
    }
    for advisory in sorted_advisories(snapshot) {
        push_finding(
            out,
            format!("{}@{}", advisory.id, advisory.package),
            &advisory.severity,
        );
    }
    true
}

fn apply_search_advisories(
    out: &mut GoalAssessment,
    attr: QualityAttribute,
    snapshot: &ImportedEvidence,
) {
    if !out.scope.is_empty() {
        out.gaps.push(
            "Search definitions are project-wide; the goal's scope is not applied to them.".into(),
        );
        return;
    }
    if !search_rule_matches_sub(attr, out.sub_attribute) {
        return;
    }
    for adv in sorted_advisories(snapshot) {
        let rule = adv
            .id
            .strip_prefix("es-")
            .and_then(|rest| rest.split(':').next())
            .unwrap_or("");
        if svelo_core::search_rule(rule).and_then(|r| r.attribute) == Some(attr) {
            push_finding(out, adv.id.clone(), &adv.severity);
        }
    }
}

fn apply_hard_defects(
    out: &mut GoalAssessment,
    attr: QualityAttribute,
    snapshot: &ImportedEvidence,
) {
    if attr != QualityAttribute::Reliability || !out.scope.is_empty() {
        return;
    }
    if !matches!(
        out.sub_attribute,
        None | Some(
            QualitySubAttribute::Maturity
                | QualitySubAttribute::FaultTolerance
                | QualitySubAttribute::Availability
        )
    ) {
        return;
    }
    match snapshot.source {
        EvidenceSource::TestResults
            if kpi_value(snapshot, "tests_failed").is_some_and(|v| v > 0.0) =>
        {
            push_finding(out, "reliability-tests-failed".into(), "error");
        }
        EvidenceSource::MeasurementRuns
            if kpi_value(snapshot, "flaky_test_percent").is_some_and(|v| v > 0.0) =>
        {
            push_finding(out, "reliability-flaky-tests".into(), "warning");
        }
        _ => {}
    }
}

fn apply_scoped_advisories(
    out: &mut GoalAssessment,
    attr: QualityAttribute,
    snapshot: &ImportedEvidence,
    scope: &GlobSet,
) {
    for adv in sorted_advisories(snapshot) {
        let in_scope =
            out.scope.is_empty() || (!adv.package.is_empty() && scope.is_match(&adv.package));
        if in_scope && source_advisory_matches(snapshot.source, attr, out.sub_attribute, &adv.id) {
            push_finding(out, adv.id.clone(), &adv.severity);
        }
    }
}

fn source_advisory_matches(
    source: EvidenceSource,
    attr: QualityAttribute,
    sub: Option<QualitySubAttribute>,
    id: &str,
) -> bool {
    match source {
        EvidenceSource::ObservabilitySignals => observability_matches(attr, sub, id),
        EvidenceSource::TrustBoundaries => matches!(
            sub,
            None | Some(
                QualitySubAttribute::Confidentiality
                    | QualitySubAttribute::Integrity
                    | QualitySubAttribute::Authenticity
                    | QualitySubAttribute::Accountability
                    | QualitySubAttribute::Resistance
            )
        ),
        EvidenceSource::QualitySarif => match attr {
            QualityAttribute::Maintainability => {
                matches!(sub, None | Some(QualitySubAttribute::Analysability))
            }
            QualityAttribute::Security => matches!(
                sub,
                None | Some(QualitySubAttribute::Integrity | QualitySubAttribute::Resistance)
            ),
            _ => false,
        },
        _ => non_security_advisory_matches(source, sub),
    }
}

fn observability_matches(
    attr: QualityAttribute,
    sub: Option<QualitySubAttribute>,
    id: &str,
) -> bool {
    let is_pii = id.starts_with("observability-pii") || id.contains("-pii-");
    match attr {
        QualityAttribute::Security => {
            is_pii && matches!(sub, None | Some(QualitySubAttribute::Confidentiality))
        }
        QualityAttribute::Reliability => {
            !is_pii && matches!(sub, None | Some(QualitySubAttribute::Operability))
        }
        _ => false,
    }
}

fn non_security_advisory_matches(source: EvidenceSource, sub: Option<QualitySubAttribute>) -> bool {
    use QualitySubAttribute as Sub;
    match source {
        EvidenceSource::HotspotProfiles => matches!(sub, None | Some(Sub::Modifiability)),
        EvidenceSource::TestabilitySignals => matches!(sub, None | Some(Sub::Testability)),
        EvidenceSource::ResilienceSignals => matches!(
            sub,
            None | Some(Sub::FaultTolerance | Sub::Availability | Sub::Recoverability)
        ),
        EvidenceSource::RuntimeProfile => matches!(
            sub,
            None | Some(Sub::TimeBehaviour | Sub::ResourceUtilization | Sub::Capacity)
        ),
        EvidenceSource::StaticPerformance => {
            matches!(
                sub,
                None | Some(Sub::TimeBehaviour | Sub::ResourceUtilization)
            )
        }
        EvidenceSource::ApiContracts | EvidenceSource::DataContracts => {
            matches!(sub, None | Some(Sub::Interoperability | Sub::CoExistence))
        }
        EvidenceSource::PortabilitySignals => matches!(
            sub,
            None | Some(
                Sub::Adaptability | Sub::Installability | Sub::Replaceability | Sub::Scalability
            )
        ),
        _ => false,
    }
}

fn search_rule_matches_sub(attr: QualityAttribute, sub: Option<QualitySubAttribute>) -> bool {
    use QualitySubAttribute as Sub;
    let Some(sub) = sub else {
        return true;
    };
    match attr {
        QualityAttribute::Maintainability => {
            matches!(sub, Sub::Analysability | Sub::Modifiability)
        }
        QualityAttribute::PerformanceEfficiency => {
            matches!(
                sub,
                Sub::TimeBehaviour | Sub::ResourceUtilization | Sub::Capacity
            )
        }
        QualityAttribute::Reliability => matches!(
            sub,
            Sub::FaultTolerance | Sub::Availability | Sub::Recoverability | Sub::Maturity
        ),
        _ => false,
    }
}

fn kpi_value(snapshot: &ImportedEvidence, name: &str) -> Option<f64> {
    snapshot
        .kpis
        .iter()
        .find(|k| k.name == name && k.value.is_finite())
        .map(|k| k.value)
}
