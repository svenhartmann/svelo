//! Security, API contract, service topology, and search quality evidence.
use super::model::{
    EvidenceRow, ImportedFinding, ReviewFinding, error, file_fingerprint, hash, imported_finding,
};
use serde_json::json;
use std::path::Path;
use svelo_core::{Config, SearchQualityConfig, ServiceTopology, SveloError};

pub(super) struct ServiceFingerprints {
    pub(super) security: String,
    pub(super) security_snapshot: String,
    pub(super) contracts: String,
}

pub(super) fn analyze_services(root: &Path) -> Result<ServiceTopology, SveloError> {
    svelo_services::analyze_services(root)
}

pub(super) fn service_fingerprints(
    root: &Path,
    config: &Config,
) -> Result<ServiceFingerprints, SveloError> {
    Ok(ServiceFingerprints {
        security: crate::security::security_fingerprint(root, config)?,
        security_snapshot: file_fingerprint(root, ".svelo/security.json"),
        contracts: crate::api_contracts::api_contracts_fingerprint(root),
    })
}

pub(super) struct ServiceEvidence {
    security: crate::security::SecurityReport,
    pub(super) services: ServiceTopology,
    contracts: crate::api_contracts::ApiContractReport,
    search_quality: SearchQualityConfig,
}

impl ServiceEvidence {
    pub(super) fn read(root: &Path, config: &Config, services: ServiceTopology) -> Self {
        let security = crate::security::read_security(root, config);
        let contracts = crate::api_contracts::read_api_contracts(root, &services);
        Self {
            security,
            services,
            contracts,
            search_quality: config.search_quality.clone(),
        }
    }

    pub(super) fn security_row(&self) -> EvidenceRow<'_> {
        EvidenceRow {
            source: "security",
            status: &self.security.status,
            unverified: false,
            count: self.security.findings.len(),
            diagnostics: &self.security.diagnostics,
        }
    }

    pub(super) fn contracts_row(&self) -> EvidenceRow<'_> {
        EvidenceRow {
            source: "contracts",
            status: &self.contracts.status,
            unverified: true,
            count: self.contracts.contracts.len(),
            diagnostics: &self.contracts.diagnostics,
        }
    }

    pub(super) fn security_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let identity = |f: &crate::security::SecurityFinding| {
            hash(&(
                f.id.as_str(),
                f.package.as_str(),
                f.installed_version.as_str(),
                f.ecosystem.as_str(),
                &f.targets,
            ))
        };
        self.security
            .findings
            .iter()
            .map(|f| {
                let id = identity(f)?;
                imported_finding(ImportedFinding {
                    category: "security",
                    id: &id,
                    severity: &f.severity,
                    title: &f.title,
                    nodes: vec![],
                    status: &self.security.status,
                    details: serde_json::to_value(f).map_err(error)?,
                })
            })
            .collect()
    }

    pub(super) fn contract_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        self.contracts
            .contracts
            .iter()
            .flat_map(|contract| {
                contract
                    .changes
                    .iter()
                    .map(move |change| (contract, change))
            })
            .map(|(contract, change)| {
                let id = hash(&(&contract.provider, &change.operation, &change.kind))?;
                imported_finding(ImportedFinding {
                    category: "contract",
                    id: &id,
                    severity: &change.severity,
                    title: &change.message,
                    nodes: vec![],
                    status: &contract.source_status,
                    details: json!({
                        "provider": contract.provider,
                        "change": change,
                        "comparison_status": contract.comparison_status,
                        "compared_with": "previous_explicit_import",
                    }),
                })
            })
            .collect()
    }

    pub(super) fn search_findings(&self) -> Vec<ReviewFinding> {
        if self.services.elasticsearch.artifacts.is_empty() {
            return Vec::new();
        }
        let cfg = &self.search_quality;
        svelo_search::search_quality(&self.services, cfg)
            .findings
            .iter()
            .map(|f| {
                let id = crate::search_quality::finding_id(f);
                let sev = crate::search_quality::severity_str(crate::search_quality::severity_of(
                    &f.rule, cfg,
                ));
                ReviewFinding {
                    id: id.clone(),
                    fingerprint: id,
                    category: "architecture".into(),
                    severity: sev.into(),
                    title: crate::search_quality::format_message(f),
                    nodes: Vec::new(),
                    change: "not_compared".into(),
                    source_status: "ready".into(),
                    evidence: json!({
                        "finding_kind": "search_quality",
                        "rule": f.rule,
                        "scope": f.scope,
                        "subject": f.subject,
                        "services": f.services,
                        "diff": f.diff,
                        "evidence": f.evidence,
                    }),
                    suggested_owners: Vec::new(),
                    disposition: "open".into(),
                    decision: None,
                }
            })
            .collect()
    }
}
