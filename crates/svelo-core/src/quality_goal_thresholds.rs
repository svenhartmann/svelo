//! Quantitative thresholds and observed breaches for declared quality goals.
use crate::model::SveloError;
use serde::{Deserialize, Serialize};

/// Optional quantitative limits evaluated against collected goal evidence.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalThresholds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_findings: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_failed_tests: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_flaky_test_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_coverage_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_mutation_killed_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_p95_latency_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_n_plus_one: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_breaking_changes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_propagation_cost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tangledness: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_bus_factor_1_hotspots: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_unpinned_images: Option<usize>,
}

impl GoalThresholds {
    /// Returns true when no threshold is configured.
    pub fn is_empty(&self) -> bool {
        let counts = [
            self.max_findings,
            self.max_failed_tests,
            self.max_n_plus_one,
            self.max_breaking_changes,
            self.max_bus_factor_1_hotspots,
            self.max_unpinned_images,
        ];
        let floats = [
            self.max_flaky_test_percent,
            self.min_coverage_percent,
            self.min_mutation_killed_percent,
            self.max_p95_latency_ms,
            self.max_propagation_cost,
            self.max_tangledness,
        ];
        counts.iter().all(Option::is_none) && floats.iter().all(Option::is_none)
    }

    /// Validates numeric ranges and finiteness for all configured float limits.
    pub fn validate(&self, prefix: &str) -> Result<(), SveloError> {
        let bounded = [
            ("max_flaky_test_percent", self.max_flaky_test_percent, 100.0),
            ("min_coverage_percent", self.min_coverage_percent, 100.0),
            (
                "min_mutation_killed_percent",
                self.min_mutation_killed_percent,
                100.0,
            ),
            ("max_propagation_cost", self.max_propagation_cost, 1.0),
            ("max_tangledness", self.max_tangledness, 1.0),
        ];
        for (field, value, upper) in bounded {
            if let Some(v) = value
                && (!v.is_finite() || !(0.0..=upper).contains(&v))
            {
                return Err(SveloError::Config(format!(
                    "{prefix}.{field}: must be finite and between 0 and {upper}"
                )));
            }
        }
        if let Some(v) = self.max_p95_latency_ms
            && (!v.is_finite() || v < 0.0)
        {
            return Err(SveloError::Config(format!(
                "{prefix}.max_p95_latency_ms: must be finite and not negative"
            )));
        }
        Ok(())
    }
}

/// One threshold violation observed for a declared quality goal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoalThresholdBreach {
    pub metric: String,
    pub actual: f64,
    pub limit: f64,
    pub message: String,
}
