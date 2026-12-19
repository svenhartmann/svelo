//! Unit tests for 5D Hotspot Profiles view model and DE/EN localization parity.

use std::collections::BTreeMap;

use slint::Model;
use svelo_engine::core::{
    HotspotArchetype, HotspotDimensions, HotspotProfile, HotspotProfilesReport, HotspotSeverity,
    HotspotThresholdsConfig,
};

use super::hotspot_profiles::{HOTSPOT_PAGE, HotspotProfilesState, build_model};
use crate::tab_support::Texts;

fn profile(
    node: &str,
    score: f64,
    severity: HotspotSeverity,
    archetypes: Vec<HotspotArchetype>,
    dimensions: HotspotDimensions,
) -> HotspotProfile {
    HotspotProfile {
        node: node.into(),
        score,
        severity,
        archetypes,
        dimensions,
        unmeasured_dimensions: Vec::new(),
        reasons: Vec::new(),
    }
}

fn sample_report() -> HotspotProfilesReport {
    let mut crit = profile(
        "core/billing.rs",
        88.5,
        HotspotSeverity::Critical,
        vec![
            HotspotArchetype::BusFactorRisk,
            HotspotArchetype::ChronicHotspot,
        ],
        HotspotDimensions {
            complexity: Some(42.0),
            lines: Some(920),
            churn: Some(27),
            bus_factor_50: Some(1),
            active_days: Some(160),
            first_commit_ts: Some(1_700_000_000),
            last_commit_ts: Some(1_713_824_000),
        },
    );
    crit.reasons
        .push("Single primary author with sustained churn".into());
    let mut high = profile(
        "api/router.rs",
        64.0,
        HotspotSeverity::High,
        vec![HotspotArchetype::UnstableModule],
        HotspotDimensions {
            lines: Some(610),
            churn: Some(18),
            bus_factor_50: Some(2),
            ..Default::default()
        },
    );
    high.unmeasured_dimensions = vec!["complexity".into(), "active_days".into()];
    high.reasons.push("High churn in cyclic module".into());
    let med = profile(
        "app/service.rs",
        45.0,
        HotspotSeverity::Medium,
        Vec::new(),
        HotspotDimensions {
            complexity: Some(18.0),
            lines: Some(320),
            ..Default::default()
        },
    );
    let low = profile(
        "util/format.rs",
        24.0,
        HotspotSeverity::Low,
        Vec::new(),
        HotspotDimensions::default(),
    );
    HotspotProfilesReport {
        schema_version: 1,
        thresholds: HotspotThresholdsConfig::default(),
        profiles: vec![crit, high, med, low],
        unmeasured_dimensions: vec!["complexity".into()],
        limitations: vec![
            "Compiler complexity is unavailable; complexity-dependent archetypes stay unmeasured."
                .into(),
        ],
    }
}

#[test]
fn hotspot_profiles_model_maps_archetypes_severities_dimensions_and_paths() {
    let report = sample_report();
    let paths = BTreeMap::from([("core/billing.rs".into(), "src/core/billing.rs".into())]);
    let data = build_model(&report, &paths, &Texts::default(), HOTSPOT_PAGE);

    assert!(data.ready);
    assert_eq!(data.total, 4);
    assert_eq!(data.more, 0);
    assert_eq!(data.unmeasured.as_str(), "complexity");
    assert_eq!(data.limitations.row_count(), 1);
    assert_eq!(data.items.row_count(), 4);

    let crit = data.items.row_data(0).expect("critical row");
    assert_eq!(crit.node.as_str(), "core/billing.rs");
    assert_eq!(crit.file.as_str(), "src/core/billing.rs");
    assert_eq!(crit.score.as_str(), "88.5");
    assert_eq!(crit.severity, 0);
    assert_eq!(crit.severity_label.as_str(), "CRITICAL");
    assert!(crit.bus_factor_risk && crit.chronic_hotspot && !crit.unstable_module);
    assert_eq!(crit.complexity.as_str(), "42.0");
    assert_eq!(crit.lines.as_str(), "920");
    assert_eq!(crit.churn.as_str(), "27");
    assert_eq!(crit.bus_factor.as_str(), "1");
    assert_eq!(crit.active_days.as_str(), "160");
    assert!(crit.reason.contains("Single primary author"));

    let high = data.items.row_data(1).expect("high row");
    assert_eq!(high.file.as_str(), "api/router.rs", "fallback to node");
    assert_eq!(high.severity, 1);
    assert_eq!(high.severity_label.as_str(), "HIGH");
    assert!(!high.bus_factor_risk && !high.chronic_hotspot && high.unstable_module);
    assert_eq!(high.complexity.as_str(), "Not measured");
    assert_eq!(high.active_days.as_str(), "Not measured");

    let med = data.items.row_data(2).expect("medium row");
    assert_eq!((med.severity, med.severity_label.as_str()), (2, "MEDIUM"));
    assert_eq!(med.churn.as_str(), "Not measured");
    assert_eq!(med.bus_factor.as_str(), "Not measured");

    let low = data.items.row_data(3).expect("low row");
    assert_eq!((low.severity, low.severity_label.as_str()), (3, "LOW"));
    assert_eq!(low.lines.as_str(), "Not measured");
}

#[test]
fn hotspot_profiles_model_respects_german_not_measured_and_pagination() {
    let report = sample_report();
    let state = HotspotProfilesState::new(report, BTreeMap::new());
    let data = state.model(&Texts::german(), 2);
    assert_eq!(data.items.row_count(), 2);
    assert_eq!(data.more, 2);
    let high = data.items.row_data(1).expect("high row");
    assert_eq!(high.complexity.as_str(), "Nicht gemessen");
}

#[test]
fn compute_without_calls_leaves_complexity_honestly_unmeasured() {
    let fixture = crate::config_editor::tests::fixture("py-layers");
    let loaded = svelo_engine::load_config(None, fixture.path()).expect("config");
    let run = svelo_engine::analyze_run_quiet(fixture.path(), &loaded, svelo_engine::Level::Module)
        .expect("analysis");
    let sources = svelo_engine::collect_review_sources(
        fixture.path(),
        &run.config,
        (&run.graph, &run.source_names),
        &run.config.review.git_since,
    )
    .expect("sources");
    let state = HotspotProfilesState::compute(
        fixture.path(),
        &run.graph,
        &run.source_names,
        &run.config,
        &sources,
        None,
    );
    let data = state.model(&Texts::default(), HOTSPOT_PAGE);
    assert!(data.ready);
    assert!(
        data.unmeasured.contains("complexity"),
        "expected complexity unmeasured: {}",
        data.unmeasured
    );
}

#[test]
fn hotspot_profiles_slint_labels_have_german_translations() {
    let po = crate::tab_support::texts_check::po_de();
    for key in [
        "5D Hotspot Profiles",
        "Bus-Factor Risk",
        "Chronic Hotspot",
        "Unstable Module",
        "Unmeasured dimensions: {} — missing evidence stays unmeasured, never zero.",
        "No modules exceed the configured 5D hotspot thresholds.",
        "Complexity: {} · LOC: {} · Churn: {} · Bus-Factor: {} · Active days: {}",
        "Showing {} of {} hotspot profiles.",
    ] {
        assert!(po.contains_key(key), "missing DE translation for `{key}`");
    }
}
