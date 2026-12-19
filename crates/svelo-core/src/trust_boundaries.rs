//! Static trust boundaries, two-tier data classification, PII data-lineage,
//! boundary rules, and `[security]` configuration (ADR 0033).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::model::Severity;
use crate::quality_goal::QualityAttribute;
use crate::service_evidence::{ServiceDiagnostic, ServiceEvidence};

/// Standard static-scope caveat emitted whenever no static auth evidence is observed.
pub const NO_STATIC_AUTH_CAVEAT: &str = "No static auth evidence found; gateway, reverse-proxy or runtime middleware auth is not ruled out.";

/// Static deployment trust zone of a service or datastore node.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TrustZone {
    PublicInternet,
    EdgeDmz,
    InternalService,
    Datastore,
    #[default]
    Unknown,
}

impl TrustZone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PublicInternet => "public_internet",
            Self::EdgeDmz => "edge_dmz",
            Self::InternalService => "internal_service",
            Self::Datastore => "datastore",
            Self::Unknown => "unknown",
        }
    }
}

/// Orthogonal exposure state for datastore nodes (whose zone stays [`TrustZone::Datastore`]).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DatastoreExposure {
    Public,
    Loopback,
    Internal,
    #[default]
    Unknown,
}

impl DatastoreExposure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Loopback => "loopback",
            Self::Internal => "internal",
            Self::Unknown => "unknown",
        }
    }
}

/// Static trust-zone assignment for one service or datastore node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceTrustZone {
    pub service: String,
    pub zone: TrustZone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datastore_exposure: Option<DatastoreExposure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ServiceEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Static authentication evidence state of an HTTP/RPC endpoint.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EndpointAuthState {
    DeclaredAuth,
    ExplicitlyOpen,
    #[default]
    NoStaticAuthEvidenceFound,
    Incomplete,
}

impl EndpointAuthState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DeclaredAuth => "declared_auth",
            Self::ExplicitlyOpen => "explicitly_open",
            Self::NoStaticAuthEvidenceFound => "no_static_auth_evidence_found",
            Self::Incomplete => "incomplete",
        }
    }
}

/// Correlated endpoint authentication summary for one service route.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointAuthSummary {
    pub service: String,
    pub method: String,
    pub path: String,
    pub state: EndpointAuthState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caveat: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ServiceEvidence>,
}

/// Strict two-tier classification provenance (ADR 0033 E8).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ClassificationEvidenceLevel {
    #[default]
    Declared,
    HeuristicCandidate,
}

impl ClassificationEvidenceLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::HeuristicCandidate => "heuristic_candidate",
        }
    }
}

/// Canonical data sensitivity levels.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DataSensitivity {
    Restricted,
    #[default]
    Pii,
    Confidential,
    Internal,
    Public,
}

impl DataSensitivity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Restricted => "restricted",
            Self::Pii => "pii",
            Self::Confidential => "confidential",
            Self::Internal => "internal",
            Self::Public => "public",
        }
    }

    /// True for sensitivity tiers tracked in PII/confidential lineage and findings.
    pub fn is_sensitive(self) -> bool {
        matches!(self, Self::Restricted | Self::Pii | Self::Confidential)
    }

    /// Parse canonical or common ODCS/annotation sensitivity tags case-insensitively.
    pub fn parse_tag(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "restricted" | "secret" | "highly_confidential" | "highly-confidential" => {
                Some(Self::Restricted)
            }
            "pii" | "personal" | "personal_data" | "personal-data" | "sensitive_pii" | "phi"
            | "pci" => Some(Self::Pii),
            "confidential" | "sensitive" | "sensitive_data" | "sensitive-data" => {
                Some(Self::Confidential)
            }
            "internal" | "private" => Some(Self::Internal),
            "public" | "open" => Some(Self::Public),
            _ => None,
        }
    }
}

/// Declared policy governing indexing of classified data in search engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchIndexingPolicy {
    Allowed,
    Redacted,
    Tokenized,
    Forbidden,
}

impl SearchIndexingPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Redacted => "redacted",
            Self::Tokenized => "tokenized",
            Self::Forbidden => "forbidden",
        }
    }
}

/// Provenance of a [`DataClassification`] entry.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ClassificationSource {
    #[default]
    OdcsContract,
    Config,
    CodeAnnotation,
    HeuristicColumnName,
    HeuristicSearchField,
}

impl ClassificationSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OdcsContract => "odcs_contract",
            Self::Config => "config",
            Self::CodeAnnotation => "code_annotation",
            Self::HeuristicColumnName => "heuristic_column_name",
            Self::HeuristicSearchField => "heuristic_search_field",
        }
    }
}

/// One classified table, column, or search index field.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataClassification {
    pub target: String,
    /// `"table"` or `"search_index"`.
    #[serde(default = "default_table_kind")]
    pub target_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub classification: DataSensitivity,
    pub evidence_level: ClassificationEvidenceLevel,
    pub source: ClassificationSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_policy: Option<SearchIndexingPolicy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ServiceEvidence>,
}

fn default_table_kind() -> String {
    "table".to_string()
}

/// Kind of one hop along a static [`DataLineagePath`].
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum LineageHopKind {
    #[default]
    DatastoreTable,
    ServiceRead,
    ServiceWrite,
    ServiceDependency,
    SearchIndexWrite,
    PublicBoundary,
}

/// One step in a static PII/confidential data-lineage path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageHop {
    pub kind: LineageHopKind,
    pub node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ServiceEvidence>,
}

/// Cycle-safe static reachability path from a classified table to a boundary or search index.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataLineagePath {
    pub id: String,
    pub source_table: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    pub classification: DataSensitivity,
    pub evidence_level: ClassificationEvidenceLevel,
    pub hops: Vec<LineageHop>,
    pub boundary_zone: TrustZone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary_auth: Option<EndpointAuthState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caveat: Option<String>,
}

/// One deterministic static trust-boundary or lineage finding.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundaryFinding {
    pub id: String,
    pub rule: String,
    pub severity: String,
    pub evidence_level: ClassificationEvidenceLevel,
    pub subject: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caveat: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lineage: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ServiceEvidence>,
}

/// Aggregated counts over a [`TrustBoundaryModel`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustBoundarySummary {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub zone_counts: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub declared_classifications: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub heuristic_classifications: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub public_datastores: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lineage_paths: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub declared_findings: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub heuristic_findings: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl TrustBoundarySummary {
    pub fn is_empty(&self) -> bool {
        self.zone_counts.is_empty()
            && self.declared_classifications == 0
            && self.heuristic_classifications == 0
            && self.public_datastores == 0
            && self.lineage_paths == 0
            && self.declared_findings == 0
            && self.heuristic_findings == 0
    }
}

/// Static trust-boundaries, data-classification, and PII-lineage overlay on `ServiceTopology`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustBoundaryModel {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<ServiceTrustZone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<EndpointAuthSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classifications: Vec<DataClassification>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lineage: Vec<DataLineagePath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<BoundaryFinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<ServiceDiagnostic>,
    #[serde(default, skip_serializing_if = "TrustBoundarySummary::is_empty")]
    pub summary: TrustBoundarySummary,
}

impl TrustBoundaryModel {
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
            && self.endpoints.is_empty()
            && self.classifications.is_empty()
            && self.lineage.is_empty()
            && self.findings.is_empty()
            && self.diagnostics.is_empty()
            && self.summary.is_empty()
    }

    /// Recomputes [`Self::summary`] deterministically from the model collections.
    pub fn recompute_summary(&mut self) {
        let mut zone_counts = BTreeMap::new();
        let mut public_datastores = 0;
        for z in &self.zones {
            *zone_counts.entry(z.zone.as_str().to_string()).or_insert(0) += 1;
            if z.zone == TrustZone::Datastore
                && z.datastore_exposure == Some(DatastoreExposure::Public)
            {
                public_datastores += 1;
            }
        }
        let declared_classifications = self
            .classifications
            .iter()
            .filter(|c| c.evidence_level == ClassificationEvidenceLevel::Declared)
            .count();
        let heuristic_classifications = self.classifications.len() - declared_classifications;
        let declared_findings = self
            .findings
            .iter()
            .filter(|f| f.evidence_level == ClassificationEvidenceLevel::Declared)
            .count();
        let heuristic_findings = self.findings.len() - declared_findings;
        self.summary = TrustBoundarySummary {
            zone_counts,
            declared_classifications,
            heuristic_classifications,
            public_datastores,
            lineage_paths: self.lineage.len(),
            declared_findings,
            heuristic_findings,
        };
    }
}

/// Static rule metadata for trust-boundary and PII-lineage findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundaryRule {
    pub id: &'static str,
    pub declared_severity: &'static str,
    pub heuristic_severity: &'static str,
    pub gate_severity: Severity,
    pub attribute: QualityAttribute,
    pub title: &'static str,
}

/// The four canonical ADR 0033 trust-boundary and lineage rules.
pub const BOUNDARY_RULES: &[BoundaryRule] = &[
    BoundaryRule {
        id: "public_datastore_exposure",
        declared_severity: "critical",
        heuristic_severity: "high",
        gate_severity: Severity::Warning,
        attribute: QualityAttribute::Security,
        title: "Datastore exposed to public network",
    },
    BoundaryRule {
        id: "public_endpoint_reaches_classified_store_without_auth_evidence",
        declared_severity: "high",
        heuristic_severity: "medium",
        gate_severity: Severity::Warning,
        attribute: QualityAttribute::Security,
        title: "Public endpoint reaches classified store without static auth evidence",
    },
    BoundaryRule {
        id: "classified_data_crosses_service_boundary_uncontracted",
        declared_severity: "medium",
        heuristic_severity: "low",
        gate_severity: Severity::Warning,
        attribute: QualityAttribute::Security,
        title: "Classified data crosses service boundary without an active contract",
    },
    BoundaryRule {
        id: "classified_table_indexed_in_search_without_policy",
        declared_severity: "high",
        heuristic_severity: "medium",
        gate_severity: Severity::Warning,
        attribute: QualityAttribute::Security,
        title: "Classified data indexed in search without a redaction or indexing policy",
    },
];

/// Look up a canonical trust-boundary rule by id.
pub fn boundary_rule(id: &str) -> Option<&'static BoundaryRule> {
    BOUNDARY_RULES.iter().find(|r| r.id == id)
}

// ------------------------------------------------------------------ `[security]`

/// `[security]`: opt-in trust-boundary gate and data-classification declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecurityConfig {
    #[serde(skip_serializing_if = "TrustBoundariesConfig::is_default")]
    pub trust_boundaries: TrustBoundariesConfig,
    #[serde(skip_serializing_if = "DataClassificationConfig::is_default")]
    pub data_classification: DataClassificationConfig,
}

impl SecurityConfig {
    pub fn is_default(&self) -> bool {
        self.trust_boundaries.is_default() && self.data_classification.is_default()
    }

    pub fn validate(&self) -> Result<(), String> {
        self.trust_boundaries.validate()?;
        self.data_classification.validate()
    }
}

/// `[security.trust_boundaries]`: opt-in CI gate and rule toggles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawTrustBoundariesConfig")]
pub struct TrustBoundariesConfig {
    pub check: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled: Vec<String>,
    pub include_heuristic_in_gate: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawTrustBoundariesConfig {
    check: bool,
    errors: Vec<String>,
    disabled: Vec<String>,
    include_heuristic_in_gate: bool,
}

impl TryFrom<RawTrustBoundariesConfig> for TrustBoundariesConfig {
    type Error = String;

    fn try_from(raw: RawTrustBoundariesConfig) -> Result<Self, String> {
        let cfg = Self {
            check: raw.check,
            errors: raw.errors,
            disabled: raw.disabled,
            include_heuristic_in_gate: raw.include_heuristic_in_gate,
        };
        cfg.validate()?;
        Ok(cfg)
    }
}

impl TrustBoundariesConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        for (field, ids) in [("errors", &self.errors), ("disabled", &self.disabled)] {
            for id in ids {
                if boundary_rule(id).is_none() {
                    let known: Vec<&str> = BOUNDARY_RULES.iter().map(|r| r.id).collect();
                    return Err(format!(
                        "security.trust_boundaries.{field}: unknown rule `{id}` (expected one of: {})",
                        known.join(", ")
                    ));
                }
            }
        }
        Ok(())
    }
}

/// `[security.data_classification]`: heuristic switch, custom annotations, and declared tables/indices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DataClassificationConfig {
    pub heuristic_candidates: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<TableClassificationRule>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub indices: Vec<IndexClassificationRule>,
}

impl Default for DataClassificationConfig {
    fn default() -> Self {
        Self {
            heuristic_candidates: true,
            annotations: Vec::new(),
            tables: Vec::new(),
            indices: Vec::new(),
        }
    }
}

impl DataClassificationConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        for (idx, t) in self.tables.iter().enumerate() {
            if t.table.trim().is_empty() {
                return Err(format!(
                    "security.data_classification.tables[{idx}].table must not be empty"
                ));
            }
        }
        for (idx, i) in self.indices.iter().enumerate() {
            if i.index.trim().is_empty() {
                return Err(format!(
                    "security.data_classification.indices[{idx}].index must not be empty"
                ));
            }
        }
        Ok(())
    }
}

/// One `[[security.data_classification.tables]]` declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawTableClassificationRule")]
pub struct TableClassificationRule {
    pub table: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    pub classification: DataSensitivity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_policy: Option<SearchIndexingPolicy>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTableClassificationRule {
    table: String,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    columns: Vec<String>,
    classification: DataSensitivity,
    #[serde(default)]
    owner_service: Option<String>,
    #[serde(default)]
    contract_ref: Option<String>,
    #[serde(default)]
    search_policy: Option<SearchIndexingPolicy>,
}

impl TryFrom<RawTableClassificationRule> for TableClassificationRule {
    type Error = String;

    fn try_from(raw: RawTableClassificationRule) -> Result<Self, String> {
        if raw.table.trim().is_empty() {
            return Err("security.data_classification.tables[].table must not be empty".into());
        }
        Ok(Self {
            table: raw.table,
            schema: raw.schema,
            columns: raw.columns,
            classification: raw.classification,
            owner_service: raw.owner_service,
            contract_ref: raw.contract_ref,
            search_policy: raw.search_policy,
        })
    }
}

/// One `[[security.data_classification.indices]]` declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawIndexClassificationRule")]
pub struct IndexClassificationRule {
    pub index: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    pub classification: DataSensitivity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_policy: Option<SearchIndexingPolicy>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIndexClassificationRule {
    index: String,
    #[serde(default)]
    fields: Vec<String>,
    classification: DataSensitivity,
    #[serde(default)]
    owner_service: Option<String>,
    #[serde(default)]
    search_policy: Option<SearchIndexingPolicy>,
}

impl TryFrom<RawIndexClassificationRule> for IndexClassificationRule {
    type Error = String;

    fn try_from(raw: RawIndexClassificationRule) -> Result<Self, String> {
        if raw.index.trim().is_empty() {
            return Err("security.data_classification.indices[].index must not be empty".into());
        }
        Ok(Self {
            index: raw.index,
            fields: raw.fields,
            classification: raw.classification,
            owner_service: raw.owner_service,
            search_policy: raw.search_policy,
        })
    }
}
