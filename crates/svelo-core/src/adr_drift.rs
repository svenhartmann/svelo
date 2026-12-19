//! ADR-to-code drift data model (F3).
//!
//! Represents the deterministic enforcement assessment of declared
//! [`crate::ArchitectureDecision`] records against active layer,
//! dependency-rule, custom fitness-rule, and openCypher guards.

use serde::{Deserialize, Serialize};

/// Schema version for [`AdrDriftReport`] JSON output.
pub const ADR_DRIFT_SCHEMA_VERSION: u32 = 1;

/// Overall enforcement status of one architecture decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdrDriftStatus {
    /// Every declared guard exists and has zero active violations or unmeasured gaps.
    Enforced,
    /// At least one guard is violated or references a missing/invalid rule.
    Drifted,
    /// Active decision without any declared executable guard.
    PaperAdr,
    /// All guards exist and have no violations, but at least one could not be measured.
    Unmeasured,
    /// Inactive decision (`superseded`, `deprecated`, or `rejected`); never raises drift alarms.
    Superseded,
}

/// Evaluation outcome of a single ADR guard reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdrGuardStatus {
    /// Target rule exists and produced no violations or unmeasured diagnostics.
    Enforced,
    /// Target rule exists and has one or more active violation findings.
    Violated,
    /// Target rule exists and has no violations, but produced an unmeasured diagnostic.
    Unmeasured,
    /// Guard syntax is invalid or references a rule/layer not present in config.
    MissingRule,
}

/// Parsed prefix category of an ADR guard string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdrGuardKind {
    /// `layer:<name>` referencing `[[layers]]`.
    Layer,
    /// `dep:<name>` referencing `[[dependency_rules]]`.
    DependencyRule,
    /// `rule:<id>` referencing `[[rules.custom]]` or an active built-in rule pack.
    FitnessRule,
    /// `cypher:<id>` referencing `[[rules.cypher]]`.
    CypherRule,
    /// Unrecognized prefix or empty target.
    Invalid,
}

/// Evaluation result for one guard entry on an ADR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdrGuardAssessment {
    pub guard: String,
    pub kind: AdrGuardKind,
    pub target: String,
    pub status: AdrGuardStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finding_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Drift assessment for one [`crate::ArchitectureDecision`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdrAssessment {
    pub id: String,
    pub title: String,
    pub decision_status: String,
    pub status: AdrDriftStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guards: Vec<AdrGuardAssessment>,
}

/// Aggregate counts across all evaluated ADRs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdrDriftSummary {
    pub total: usize,
    pub enforced: usize,
    pub drifted: usize,
    pub paper_adr: usize,
    pub unmeasured: usize,
    pub superseded: usize,
}

/// Complete deterministic ADR-to-code drift report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdrDriftReport {
    pub schema_version: u32,
    pub summary: AdrDriftSummary,
    #[serde(default)]
    pub decisions: Vec<AdrAssessment>,
}
