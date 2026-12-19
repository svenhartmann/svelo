//! Declarative semantic models (Apache Ossie / formerly Open Semantic
//! Interchange) discovered statically from repositories (ADR 0027).
use crate::service_evidence::{ServiceDiagnostic, ServiceEvidence};
use serde::{Deserialize, Serialize};

/// Static Apache Ossie view: discovered semantic models, correlation findings
/// against physical tables/ODCS contracts, and parser diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticModelReport {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<SemanticModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<SemanticModelFinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<ServiceDiagnostic>,
}

impl SemanticModelReport {
    pub fn is_empty(&self) -> bool {
        self.models.is_empty() && self.findings.is_empty() && self.diagnostics.is_empty()
    }
}

/// One Apache Ossie semantic model YAML/JSON document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticModel {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub file: String,
    pub line: usize,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datasets: Vec<SemanticDataset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relationships: Vec<SemanticRelationship>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metrics: Vec<SemanticMetric>,
    /// Project names in a project set (ADR 0024); empty outside a set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<String>,
}

/// One logical dataset backed by a physical table/view (`source`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticDataset {
    pub name: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub table: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub primary_key: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_context: Option<String>,
    pub line: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<SemanticField>,
    /// Matched ODCS contract IDs covering this dataset's source table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_contracts: Vec<String>,
    /// Matched `service::table` entries from `datastores.tables`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_tables: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticField {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression_sql: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_time_dimension: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_context: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticRelationship {
    pub name: String,
    pub left_dataset: String,
    pub right_dataset: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<SemanticJoinKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cardinality: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticJoinKey {
    pub left_field: String,
    pub right_field: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticMetric {
    pub name: String,
    /// `"model"` for model-scoped metrics, or the owning dataset name.
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression_sql: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_context: Option<String>,
    pub line: usize,
}

/// Static finding on an Apache Ossie model: `semantic_unresolved_source`,
/// `semantic_broken_relationship` or `semantic_deprecated_source`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticModelFinding {
    pub kind: String,
    pub model: String,
    pub subject: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ServiceEvidence>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_report_is_empty_and_filled_model_round_trips() {
        let mut r = SemanticModelReport::default();
        assert!(r.is_empty());
        r.models.push(SemanticModel {
            name: "sales_analytics".into(),
            version: "0.3.0.dev0".into(),
            file: "osi/sales.yaml".into(),
            line: 2,
            sha256: "abc".into(),
            ..Default::default()
        });
        assert!(!r.is_empty());
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(
            serde_json::from_str::<SemanticModelReport>(&json).unwrap(),
            r
        );
    }
}
