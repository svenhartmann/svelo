//! Canonical pre-change / pre-PR risk report vocabulary (`svelo preflight`, F1).
//!
//! Pure L0 schema: deterministic serializable types bundling all six preflight
//! risk signals (`layers_and_rules`, `impact`, `tests`, `hotspots`, `reviewers`,
//! `security`) with explicit per-source evidence availability so unimported or
//! stale sources are never fabricated as clean or zero.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Current schema version for [`PreflightReport`] JSON payloads.
pub const PREFLIGHT_SCHEMA_VERSION: u32 = 1;

/// Overall deterministic risk tier for a preflight check (`Low < Medium < High < Critical`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreflightRiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

impl PreflightRiskLevel {
    /// Canonical lowercase name matching JSON serialization.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

/// Honest availability status of an evidence source contributing to a preflight section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreflightEvidenceStatus {
    Ready,
    Partial,
    Stale,
    NotImported,
    Unavailable,
}

impl PreflightEvidenceStatus {
    /// Canonical snake_case name matching JSON serialization.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Partial => "partial",
            Self::Stale => "stale",
            Self::NotImported => "not_imported",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Selected input scope of a preflight run (`targets`, `base`, or `staged`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightScope {
    /// Selection mode: `"targets"`, `"base"`, or `"staged"`.
    pub mode: String,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default)]
    pub staged: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_targets: Vec<String>,
}

/// One of the six bounded signal blocks inside a [`PreflightReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightSection {
    pub status: PreflightEvidenceStatus,
    pub summary: String,
    /// Measured count; `None` whenever the underlying evidence is unimported, stale, or unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    #[serde(default)]
    pub items: Vec<String>,
}

/// Complete bundled preflight report covering all six risk signals deterministically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub schema_version: u32,
    pub risk_level: PreflightRiskLevel,
    pub scope: PreflightScope,
    pub evidence_status: BTreeMap<String, PreflightEvidenceStatus>,
    pub layers_and_rules: PreflightSection,
    pub impact: PreflightSection,
    pub tests: PreflightSection,
    pub hotspots: PreflightSection,
    pub reviewers: PreflightSection,
    pub security: PreflightSection,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}
