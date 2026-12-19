//! Declarative data contracts (Bitol ODCS v3.x) discovered statically from
//! repositories (ADR 0027). Runtime data quality checks are never executed.
use crate::service_evidence::{ServiceDiagnostic, ServiceEvidence};
use serde::{Deserialize, Serialize};

/// Static ODCS v3.x view: discovered contracts, datastore/code correlation
/// findings, and contract-specific diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractReport {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<DataContract>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<DataContractFinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<ServiceDiagnostic>,
}

impl DataContractReport {
    pub fn is_empty(&self) -> bool {
        self.contracts.is_empty() && self.findings.is_empty() && self.diagnostics.is_empty()
    }
}

/// One ODCS v3.x `kind: DataContract` document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContract {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    pub api_version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// Owning service from deepest build-context/project scope, if unambiguous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub file: String,
    pub line: usize,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<DataContractServer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<DataContractObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<DataContractTeam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<DataContractRole>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quality: Vec<DataContractQuality>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sla: Vec<DataContractSla>,
    /// Declarative AI guidance from ODCS v3.2+ `ai_context` / `aiContext`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_context: Option<String>,
    /// Project names in a project set (ADR 0024); empty outside a set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<String>,
}

/// One physical server binding declared in an ODCS contract (`servers[]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractServer {
    pub server: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Matched datastore id from `ServiceDatastores::nodes`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_datastore: Option<String>,
}

/// One dataset, table or topic declared in `schema[]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractObject {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deprecated: bool,
    pub line: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<DataContractProperty>,
    /// Matched `service::table` identifiers from `datastores.tables`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_tables: Vec<String>,
    /// Services with static `write` access to this object's table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writers: Vec<String>,
    /// Services with static `read` access to this object's table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumers: Vec<String>,
}

/// One column/field declared in `schema[].properties[]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractProperty {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_type: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nullable: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deprecated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractTeam {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<DataContractMember>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractMember {
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractRole {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractQuality {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractSla {
    pub property: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Static finding comparing an ODCS contract with discovered tables/accesses.
/// `kind` is `contract_table_missing`, `contract_column_drift`,
/// `contract_undeclared_writer` or `contract_deprecated_usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractFinding {
    pub kind: String,
    pub contract_id: String,
    pub subject: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ServiceEvidence>,
}

/// Link from a shared table in `SharedDatastore` to its governing ODCS contract.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SharedTableContract {
    pub table: String,
    pub contract_id: String,
    pub contract_name: String,
    pub status: String,
}

/// One change between the current ODCS contracts and `.svelo/odcs-contracts.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractChange {
    pub contract_id: String,
    pub object: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    pub kind: String,
    /// `breaking`, `review` or `info`.
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumers: Vec<String>,
}

/// ODCS contracts plus comparison against the explicit baseline (ADR 0027).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContractComparisonReport {
    pub contracts: Vec<DataContract>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<DataContractFinding>,
    pub comparison_status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<DataContractChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_report_is_empty_and_filled_report_round_trips() {
        let mut r = DataContractReport::default();
        assert!(r.is_empty());
        r.contracts.push(DataContract {
            id: "urn:datacontract:shop:orders".into(),
            name: "orders".into(),
            version: "1.0.0".into(),
            api_version: "v3.2.0".into(),
            status: "active".into(),
            file: "contracts/orders.odcs.yaml".into(),
            line: 1,
            sha256: "abc".into(),
            ..Default::default()
        });
        assert!(!r.is_empty());
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(
            serde_json::from_str::<DataContractReport>(&json).unwrap(),
            r
        );
    }
}
