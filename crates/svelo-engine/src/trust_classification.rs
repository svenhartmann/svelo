//! Engine-layer `[security.data_classification]` overlay (ADR 0033).
//!
//! Merges `svelo.toml` table/index declarations and custom annotations on top
//! of `svelo-services`'s config-free ODCS, built-in annotation, and heuristic
//! classifications, ensuring `Declared` always dominates `HeuristicCandidate`.

use std::path::Path;

use svelo_core::display::one_line;
use svelo_core::{
    ClassificationEvidenceLevel, ClassificationSource, DataClassification,
    DataClassificationConfig, IndexClassificationRule, ServiceEvidence, ServiceTopology,
    TableClassificationRule,
};

/// Applies `[security.data_classification]` from `svelo.toml` to `topology`.
pub fn apply_config_classifications(
    root: &Path,
    topology: &mut ServiceTopology,
    cfg: &DataClassificationConfig,
) {
    if !cfg.annotations.is_empty() {
        svelo_services::scan_custom_annotations(root, topology, &cfg.annotations);
    }
    let mut added = Vec::new();
    for table in &cfg.tables {
        push_table_rule(table, &mut added);
    }
    for index in &cfg.indices {
        push_index_rule(index, &mut added);
    }
    if !added.is_empty() {
        topology.trust_boundaries.classifications.extend(added);
    }
    if !cfg.heuristic_candidates {
        topology
            .trust_boundaries
            .classifications
            .retain(|c| c.evidence_level != ClassificationEvidenceLevel::HeuristicCandidate);
    }
    if !topology.trust_boundaries.is_empty() {
        svelo_services::finalize_classifications(topology);
    }
}

fn push_table_rule(rule: &TableClassificationRule, out: &mut Vec<DataClassification>) {
    let evidence = vec![ServiceEvidence {
        file: "svelo.toml".into(),
        pointer: format!("/security/data_classification/tables/{}", rule.table),
        line: None,
        description: one_line(&format!(
            "Declared in svelo.toml [security.data_classification.tables] as `{}`.",
            rule.classification.as_str()
        ))
        .into_owned(),
    }];
    if rule.columns.is_empty() {
        out.push(DataClassification {
            target: rule.table.clone(),
            target_kind: "table".into(),
            schema: rule.schema.clone(),
            field: None,
            service: rule.owner_service.clone(),
            classification: rule.classification,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::Config,
            contract_ref: rule.contract_ref.clone(),
            search_policy: rule.search_policy,
            evidence,
        });
        return;
    }
    for col in &rule.columns {
        out.push(DataClassification {
            target: rule.table.clone(),
            target_kind: "table".into(),
            schema: rule.schema.clone(),
            field: Some(col.clone()),
            service: rule.owner_service.clone(),
            classification: rule.classification,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::Config,
            contract_ref: rule.contract_ref.clone(),
            search_policy: rule.search_policy,
            evidence: evidence.clone(),
        });
    }
}

fn push_index_rule(rule: &IndexClassificationRule, out: &mut Vec<DataClassification>) {
    let evidence = vec![ServiceEvidence {
        file: "svelo.toml".into(),
        pointer: format!("/security/data_classification/indices/{}", rule.index),
        line: None,
        description: one_line(&format!(
            "Declared in svelo.toml [security.data_classification.indices] as `{}`.",
            rule.classification.as_str()
        ))
        .into_owned(),
    }];
    if rule.fields.is_empty() {
        out.push(DataClassification {
            target: rule.index.clone(),
            target_kind: "search_index".into(),
            schema: None,
            field: None,
            service: rule.owner_service.clone(),
            classification: rule.classification,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::Config,
            contract_ref: None,
            search_policy: rule.search_policy,
            evidence,
        });
        return;
    }
    for field in &rule.fields {
        out.push(DataClassification {
            target: rule.index.clone(),
            target_kind: "search_index".into(),
            schema: None,
            field: Some(field.clone()),
            service: rule.owner_service.clone(),
            classification: rule.classification,
            evidence_level: ClassificationEvidenceLevel::Declared,
            source: ClassificationSource::Config,
            contract_ref: None,
            search_policy: rule.search_policy,
            evidence: evidence.clone(),
        });
    }
}
