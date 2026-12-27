use svelo_core::{HotspotArchetype, HotspotSeverity, HotspotThresholdsConfig};

use crate::hotspot_profiles::{HotspotInput, classify_hotspots};

fn input(node: &str) -> HotspotInput {
    HotspotInput {
        node: node.into(),
        path: Some(format!("src/{node}")),
        ..HotspotInput::default()
    }
}

#[test]
fn classifies_all_three_archetypes_with_concrete_reasons() {
    let mut chronic_solo = input("core/billing.rs");
    chronic_solo.complexity = Some(40.0);
    chronic_solo.lines = Some(800);
    chronic_solo.churn = Some(25);
    chronic_solo.contributors = Some(1);
    chronic_solo.bus_factor_50 = Some(1);
    chronic_solo.active_days = Some(150);
    chronic_solo.first_commit_ts = Some(1_700_000_000);
    chronic_solo.last_commit_ts = Some(1_712_960_000);
    chronic_solo.instability = Some(0.4);

    let mut unstable_high_i = input("api/router.rs");
    unstable_high_i.complexity = Some(10.0);
    unstable_high_i.lines = Some(700);
    unstable_high_i.churn = Some(18);
    unstable_high_i.contributors = Some(4);
    unstable_high_i.bus_factor_50 = Some(3);
    unstable_high_i.active_days = Some(20);
    unstable_high_i.instability = Some(0.85);

    let mut unstable_cycle = input("cycle/node.rs");
    unstable_cycle.complexity = Some(5.0);
    unstable_cycle.lines = Some(600);
    unstable_cycle.churn = Some(12);
    unstable_cycle.contributors = Some(3);
    unstable_cycle.bus_factor_50 = Some(2);
    unstable_cycle.active_days = Some(10);
    unstable_cycle.instability = Some(0.5);
    unstable_cycle.in_cycle = true;

    let mut clean = input("util/clean.rs");
    clean.complexity = Some(2.0);
    clean.lines = Some(20);
    clean.churn = Some(1);
    clean.contributors = Some(1);
    clean.bus_factor_50 = Some(1);
    clean.active_days = Some(0);
    clean.instability = Some(0.0);

    let report = classify_hotspots(
        &[clean, unstable_cycle, unstable_high_i, chronic_solo],
        &HotspotThresholdsConfig::default(),
        true,
        true,
        None,
    );

    assert!(report.unmeasured_dimensions.is_empty());
    assert_eq!(report.profiles.len(), 3, "clean utility stays below low");

    let billing = report
        .profiles
        .iter()
        .find(|p| p.node == "core/billing.rs")
        .expect("billing profile");
    assert_eq!(
        billing.archetypes,
        vec![
            HotspotArchetype::BusFactorRisk,
            HotspotArchetype::ChronicHotspot,
        ]
    );
    assert!(billing.unmeasured_dimensions.is_empty());
    assert!(billing.reasons.iter().any(|r| r.contains("bus_factor_50")));
    assert!(billing.reasons.iter().any(|r| r.contains("150")));

    let router = report
        .profiles
        .iter()
        .find(|p| p.node == "api/router.rs")
        .expect("router profile");
    assert_eq!(router.archetypes, vec![HotspotArchetype::UnstableModule]);
    assert!(router.reasons.iter().any(|r| r.contains("instability")));

    let cyclic = report
        .profiles
        .iter()
        .find(|p| p.node == "cycle/node.rs")
        .expect("cycle profile");
    assert_eq!(cyclic.archetypes, vec![HotspotArchetype::UnstableModule]);
    assert!(cyclic.reasons.iter().any(|r| r.contains("cycle")));
}

#[test]
fn severity_tiers_and_custom_thresholds_sort_deterministically() {
    let mut crit = input("z_crit.rs");
    crit.complexity = Some(55.0);
    crit.lines = Some(1100);
    crit.churn = Some(25);
    crit.bus_factor_50 = Some(1);
    crit.active_days = Some(200);
    crit.in_cycle = true;

    let mut high = input("b_high.rs");
    high.complexity = Some(30.0);
    high.lines = Some(600);
    high.churn = Some(15);
    high.bus_factor_50 = Some(1);
    high.active_days = Some(120);

    let mut med = input("a_med.rs");
    med.complexity = Some(25.0);
    med.lines = Some(500);
    med.churn = Some(10);
    med.bus_factor_50 = Some(2);
    med.active_days = Some(90);

    let mut low = input("c_low.rs");
    low.complexity = Some(18.0);
    low.lines = Some(350);
    low.churn = Some(7);
    low.bus_factor_50 = Some(2);
    low.active_days = Some(30);

    let report = classify_hotspots(
        &[low.clone(), med.clone(), high.clone(), crit.clone()],
        &HotspotThresholdsConfig::default(),
        true,
        true,
        None,
    );
    let tiers: Vec<_> = report
        .profiles
        .iter()
        .map(|p| (p.node.as_str(), p.severity))
        .collect();
    assert_eq!(
        tiers,
        vec![
            ("z_crit.rs", HotspotSeverity::Critical),
            ("b_high.rs", HotspotSeverity::High),
            ("a_med.rs", HotspotSeverity::Medium),
            ("c_low.rs", HotspotSeverity::Low),
        ]
    );

    let strict = HotspotThresholdsConfig {
        critical: 50.0,
        high: 35.0,
        medium: 20.0,
        low: 10.0,
        min_complexity: 15.0,
        min_lines: 300,
        min_churn: 5,
        min_active_days: 30,
        max_bus_factor: 2,
    };
    let custom_report = classify_hotspots(&[low], &strict, true, true, None);
    assert_eq!(custom_report.thresholds, strict);
    assert_eq!(custom_report.profiles.len(), 1);
    assert!(
        custom_report.profiles[0]
            .archetypes
            .contains(&HotspotArchetype::BusFactorRisk)
    );
    assert!(
        custom_report.profiles[0]
            .archetypes
            .contains(&HotspotArchetype::ChronicHotspot)
    );
}

#[test]
fn missing_complexity_never_substitutes_zero_and_skips_complexity_archetypes() {
    let mut node = input("core/no_compiler.rs");
    node.complexity = None;
    node.lines = Some(900);
    node.churn = Some(25);
    node.contributors = Some(1);
    node.bus_factor_50 = Some(1);
    node.active_days = Some(200);
    node.in_cycle = true;

    let report = classify_hotspots(
        &[node],
        &HotspotThresholdsConfig::default(),
        true,
        false,
        None,
    );
    assert!(
        report
            .unmeasured_dimensions
            .contains(&"complexity".to_string())
    );
    assert_eq!(report.profiles.len(), 1);
    let profile = &report.profiles[0];
    assert_eq!(profile.dimensions.complexity, None);
    assert_eq!(profile.archetypes, vec![HotspotArchetype::UnstableModule]);
    assert!(
        profile
            .unmeasured_dimensions
            .contains(&"complexity".to_string())
    );
    assert!(
        report
            .limitations
            .iter()
            .any(|l| l.to_lowercase().contains("complexity"))
    );
}

#[test]
fn missing_git_history_never_substitutes_zero_and_reports_unmeasured() {
    let mut node = input("core/no_git.rs");
    node.complexity = Some(60.0);
    node.lines = Some(1200);
    node.in_cycle = true;

    let report = classify_hotspots(
        &[node],
        &HotspotThresholdsConfig::default(),
        false,
        true,
        None,
    );
    for dim in ["active_days", "bus_factor_50", "churn"] {
        assert!(
            report.unmeasured_dimensions.contains(&dim.to_string()),
            "expected {dim} in {:?}",
            report.unmeasured_dimensions
        );
    }
    for profile in &report.profiles {
        assert!(
            profile.archetypes.is_empty(),
            "no git-backed archetype may fire without git history: {:?}",
            profile.archetypes
        );
        assert_eq!(profile.dimensions.churn, None);
        assert_eq!(profile.dimensions.bus_factor_50, None);
        assert_eq!(profile.dimensions.active_days, None);
    }
    assert!(
        report
            .limitations
            .iter()
            .any(|l| l.to_lowercase().contains("git"))
    );
}

#[test]
fn shallow_git_without_bus_factor_or_span_stays_honest() {
    let mut node = input("core/shallow.rs");
    node.complexity = Some(40.0);
    node.lines = Some(800);
    node.churn = Some(20);
    node.bus_factor_50 = None;
    node.active_days = None;
    node.instability = Some(0.8);

    let report = classify_hotspots(
        &[node],
        &HotspotThresholdsConfig::default(),
        true,
        true,
        None,
    );
    assert!(
        report
            .unmeasured_dimensions
            .contains(&"bus_factor_50".to_string())
    );
    assert!(
        report
            .unmeasured_dimensions
            .contains(&"active_days".to_string())
    );
    assert_eq!(report.profiles.len(), 1);
    assert_eq!(
        report.profiles[0].archetypes,
        vec![HotspotArchetype::UnstableModule]
    );
}

#[test]
fn zero_bus_factor_and_disabled_threshold_never_trigger_bus_factor_risk() {
    let mut synthetic_zero = input("core/zero_bf.rs");
    synthetic_zero.complexity = Some(50.0);
    synthetic_zero.lines = Some(700);
    synthetic_zero.churn = Some(15);
    synthetic_zero.bus_factor_50 = Some(0);
    synthetic_zero.active_days = Some(120);

    let report = classify_hotspots(
        &[synthetic_zero],
        &HotspotThresholdsConfig::default(),
        true,
        true,
        None,
    );
    assert!(
        !report.profiles[0]
            .archetypes
            .contains(&HotspotArchetype::BusFactorRisk)
    );

    let mut solo = input("core/solo.rs");
    solo.complexity = Some(50.0);
    solo.bus_factor_50 = Some(1);
    let disabled = HotspotThresholdsConfig {
        max_bus_factor: 0,
        ..HotspotThresholdsConfig::default()
    };
    let report = classify_hotspots(&[solo], &disabled, true, true, None);
    assert!(
        report
            .profiles
            .iter()
            .all(|p| !p.archetypes.contains(&HotspotArchetype::BusFactorRisk))
    );
}

fn has_single_author_limitation(limitations: &[String]) -> bool {
    limitations.iter().any(|l| {
        let lower = l.to_lowercase();
        (lower.contains("single-author")
            || lower.contains("single author")
            || lower.contains("solo"))
            && (lower.contains("bus_factor")
                || lower.contains("bus-factor")
                || lower.contains("bus factor"))
    })
}

#[test]
fn single_author_repo_suppresses_bus_factor_risk_and_points_with_limitation() {
    let mut chronic = input("core/chronic.rs");
    chronic.complexity = Some(25.0);
    chronic.lines = Some(500);
    chronic.churn = Some(10);
    chronic.contributors = Some(1);
    chronic.bus_factor_50 = Some(1);
    chronic.active_days = Some(90);
    chronic.instability = Some(0.2);

    let mut bf_only = input("core/bf_only.rs");
    bf_only.complexity = Some(25.0);
    bf_only.lines = Some(100);
    bf_only.churn = Some(1);
    bf_only.contributors = Some(1);
    bf_only.bus_factor_50 = Some(1);
    bf_only.active_days = Some(0);
    bf_only.instability = Some(0.1);

    let inputs = [chronic, bf_only];
    let thresholds = HotspotThresholdsConfig::default();

    for repo_contributors in [Some(1), Some(0)] {
        let solo = classify_hotspots(&inputs, &thresholds, true, true, repo_contributors);
        assert!(
            has_single_author_limitation(&solo.limitations),
            "expected single-author limitation for {repo_contributors:?}: {:?}",
            solo.limitations
        );
        assert_eq!(
            solo.profiles.len(),
            1,
            "bf_only stays below low when bf_pts == 0"
        );
        let p = &solo.profiles[0];
        assert_eq!(p.node, "core/chronic.rs");
        assert_eq!(p.archetypes, vec![HotspotArchetype::ChronicHotspot]);
        assert!(
            (p.score - 35.0).abs() < 1e-6,
            "expected 35.0, got {}",
            p.score
        );
        assert_eq!(p.severity, HotspotSeverity::Low);
    }

    for repo_contributors in [Some(2), None] {
        let multi = classify_hotspots(&inputs, &thresholds, true, true, repo_contributors);
        assert!(
            !has_single_author_limitation(&multi.limitations),
            "unexpected single-author limitation for {repo_contributors:?}: {:?}",
            multi.limitations
        );
        assert_eq!(multi.profiles.len(), 2);
        let p = multi
            .profiles
            .iter()
            .find(|p| p.node == "core/chronic.rs")
            .expect("chronic profile");
        assert_eq!(
            p.archetypes,
            vec![
                HotspotArchetype::BusFactorRisk,
                HotspotArchetype::ChronicHotspot,
            ]
        );
        assert!(
            (p.score - 50.0).abs() < 1e-6,
            "expected 50.0, got {}",
            p.score
        );
        assert_eq!(p.severity, HotspotSeverity::Medium);
        let bf = multi
            .profiles
            .iter()
            .find(|p| p.node == "core/bf_only.rs")
            .expect("bf_only profile");
        assert_eq!(bf.archetypes, vec![HotspotArchetype::BusFactorRisk]);
        assert!(
            (bf.score - 27.5).abs() < 1e-6,
            "expected 27.5, got {}",
            bf.score
        );
    }
}

#[test]
fn single_author_repo_zeroes_half_bus_factor_points_too() {
    let mut node = input("core/half_bf.rs");
    node.complexity = Some(25.0);
    node.lines = Some(500);
    node.churn = Some(10);
    node.contributors = Some(1);
    node.bus_factor_50 = Some(2);
    node.active_days = Some(90);

    let thresholds = HotspotThresholdsConfig::default();
    let multi = classify_hotspots(&[node.clone()], &thresholds, true, true, Some(2));
    let solo = classify_hotspots(&[node], &thresholds, true, true, Some(1));
    assert!(
        (multi.profiles[0].score - 42.5).abs() < 1e-6,
        "multi score {}",
        multi.profiles[0].score
    );
    assert!(
        (solo.profiles[0].score - 35.0).abs() < 1e-6,
        "solo score {} must exclude 7.5 bus_factor_points",
        solo.profiles[0].score
    );
}
