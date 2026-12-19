//! Shared static evidence and diagnostic records for service, datastore,
//! data-contract and semantic-model analyses (L0 sink inside `svelo-core`).
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ServiceEvidence {
    pub file: String,
    /// Pointer into the parsed document (including merged YAML keys).
    pub pointer: String,
    pub line: Option<u32>,
    /// Sanitized explanation; no raw environment values or URL credentials.
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ServiceDiagnostic {
    pub file: String,
    pub service: Option<String>,
    pub message: String,
}
