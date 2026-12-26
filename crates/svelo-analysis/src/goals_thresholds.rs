//! Quantitative threshold checks for declared quality goals.
//! Unmeasured metrics always record an explicit gap and never breach.
use svelo_core::{GoalAssessment, GoalKpi, GoalThresholdBreach, GoalThresholds};

struct ThresholdCheck {
    field: &'static str,
    metric: &'static str,
    limit: Option<f64>,
    actual: Option<f64>,
    is_min: bool,
}

/// Evaluates all configured thresholds on `thresholds` against measured KPIs
/// and finding counts already gathered in `out`.
pub(crate) fn evaluate_thresholds(
    out: &mut GoalAssessment,
    thresholds: &GoalThresholds,
    usable: bool,
) {
    if thresholds.is_empty() {
        return;
    }
    let first = reliability_and_perf_checks(thresholds, &out.kpis, out.findings.len(), usable);
    let second = maintainability_and_portability_checks(thresholds, &out.kpis);
    for check in first.into_iter().chain(second) {
        apply_check(out, check);
    }
}

fn reliability_and_perf_checks(
    t: &GoalThresholds,
    kpis: &[GoalKpi],
    finding_count: usize,
    usable: bool,
) -> [ThresholdCheck; 6] {
    [
        max_check(
            "max_findings",
            "findings",
            usize_opt(t.max_findings),
            usable.then_some(finding_count as f64),
        ),
        max_check(
            "max_failed_tests",
            "tests_failed",
            usize_opt(t.max_failed_tests),
            kpi(kpis, "test_results.tests_failed"),
        ),
        max_check(
            "max_flaky_test_percent",
            "flaky_test_percent",
            t.max_flaky_test_percent,
            kpi(kpis, "measurement_runs.flaky_test_percent"),
        ),
        min_check(
            "min_coverage_percent",
            "coverage_percent",
            t.min_coverage_percent,
            kpi(kpis, "coverage.coverage_percent"),
        ),
        min_check(
            "min_mutation_killed_percent",
            "mutation_killed_percent",
            t.min_mutation_killed_percent,
            kpi(kpis, "mutation.killed_percent"),
        ),
        max_check(
            "max_p95_latency_ms",
            "p95_latency_ms",
            t.max_p95_latency_ms,
            kpi_max(
                kpis,
                &[
                    "measurement_runs.p95_latency_ms",
                    "runtime_profile.p95_latency_ms",
                ],
            ),
        ),
    ]
}

fn maintainability_and_portability_checks(
    t: &GoalThresholds,
    kpis: &[GoalKpi],
) -> [ThresholdCheck; 6] {
    [
        max_check(
            "max_n_plus_one",
            "n_plus_one",
            usize_opt(t.max_n_plus_one),
            kpi_sum(
                kpis,
                &[
                    "runtime_profile.n_plus_one",
                    "static_performance.n_plus_one",
                ],
            ),
        ),
        max_check(
            "max_breaking_changes",
            "breaking_changes",
            usize_opt(t.max_breaking_changes),
            kpi_sum(
                kpis,
                &[
                    "api_contracts.breaking_changes",
                    "data_contracts.breaking_changes",
                ],
            ),
        ),
        max_check(
            "max_propagation_cost",
            "propagation_cost",
            t.max_propagation_cost,
            kpi(kpis, "propagation_cost_max"),
        ),
        max_check(
            "max_tangledness",
            "tangledness",
            t.max_tangledness,
            kpi(kpis, "tangledness"),
        ),
        max_check(
            "max_bus_factor_1_hotspots",
            "bus_factor_1_hotspots",
            usize_opt(t.max_bus_factor_1_hotspots),
            kpi(kpis, "hotspot_profiles.bus_factor_1_hotspots"),
        ),
        max_check(
            "max_unpinned_images",
            "unpinned_images",
            usize_opt(t.max_unpinned_images),
            kpi(kpis, "portability_signals.unpinned_images"),
        ),
    ]
}

fn max_check(
    field: &'static str,
    metric: &'static str,
    limit: Option<f64>,
    actual: Option<f64>,
) -> ThresholdCheck {
    ThresholdCheck {
        field,
        metric,
        limit,
        actual,
        is_min: false,
    }
}

fn min_check(
    field: &'static str,
    metric: &'static str,
    limit: Option<f64>,
    actual: Option<f64>,
) -> ThresholdCheck {
    ThresholdCheck {
        field,
        metric,
        limit,
        actual,
        is_min: true,
    }
}

fn apply_check(out: &mut GoalAssessment, check: ThresholdCheck) {
    let Some(limit) = check.limit else {
        return;
    };
    let Some(actual) = check.actual else {
        out.gaps.push(format!(
            "Threshold {} could not be checked: {} was not measured.",
            check.field, check.metric
        ));
        return;
    };
    let breached = if check.is_min {
        actual < limit
    } else {
        actual > limit
    };
    if breached {
        let relation = if check.is_min {
            "below minimum"
        } else {
            "exceeds maximum"
        };
        out.threshold_breaches.push(GoalThresholdBreach {
            metric: check.metric.into(),
            actual,
            limit,
            message: format!(
                "{} ({actual}) {relation} {limit} ({}).",
                check.metric, check.field
            ),
        });
    }
}

fn usize_opt(value: Option<usize>) -> Option<f64> {
    value.map(|v| v as f64)
}

fn kpi(kpis: &[GoalKpi], name: &str) -> Option<f64> {
    kpis.iter()
        .find(|k| k.name == name && k.value.is_finite())
        .map(|k| k.value)
}

fn kpi_sum(kpis: &[GoalKpi], names: &[&str]) -> Option<f64> {
    let mut sum = 0.0;
    let mut seen = false;
    for name in names {
        if let Some(v) = kpi(kpis, name) {
            sum += v;
            seen = true;
        }
    }
    seen.then_some(sum)
}

fn kpi_max(kpis: &[GoalKpi], names: &[&str]) -> Option<f64> {
    names
        .iter()
        .filter_map(|name| kpi(kpis, name))
        .reduce(f64::max)
}
