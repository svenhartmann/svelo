//! Correlates Apache Ossie semantic models with ODCS data contracts and
//! `ServiceTopology.datastores.tables`, computing static findings (ADR 0027).
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use svelo_core::{
    DataContract, SemanticDataset, SemanticModel, SemanticModelFinding, ServiceEvidence,
    ServiceTable, ServiceTopology, schemas_match,
};

/// Run Apache Ossie discovery + correlation and attach results to `report`.
pub(crate) fn augment(
    root: &Path,
    discovery: &svelo_flow_common::support::Discovery,
    report: &mut ServiceTopology,
) {
    crate::ossie_scan::scan(root, discovery, report);
    if !report.semantic_models.models.is_empty() {
        correlate(report);
    }
}

/// Re-run correlation and findings on an already populated `ServiceTopology`.
pub(crate) fn correlate(report: &mut ServiceTopology) {
    let has_backing_evidence =
        !report.datastores.tables.is_empty() || !report.data_contracts.contracts.is_empty();
    let mut findings = Vec::new();
    for model in &mut report.semantic_models.models {
        correlate_datasets(
            model,
            &report.data_contracts.contracts,
            &report.datastores.tables,
            has_backing_evidence,
            &mut findings,
        );
        check_relationships(model, &mut findings);
    }
    findings.sort_by(|a, b| (&a.kind, &a.model, &a.subject).cmp(&(&b.kind, &b.model, &b.subject)));
    findings.dedup();
    report.semantic_models.findings = findings;
}

fn correlate_datasets(
    model: &mut SemanticModel,
    contracts: &[DataContract],
    tables: &[ServiceTable],
    has_backing_evidence: bool,
    findings: &mut Vec<SemanticModelFinding>,
) {
    let model_name = model.name.clone();
    let file = model.file.clone();
    for ds in &mut model.datasets {
        let (matched_contracts, deprecated_contracts) = match_dataset_contracts(ds, contracts);
        let matched_tables: BTreeSet<String> = tables
            .iter()
            .filter(|t| {
                t.name == ds.table && schemas_match(t.schema.as_deref(), ds.schema.as_deref())
            })
            .map(|t| format!("{}::{}", t.service, t.name))
            .collect();
        ds.matched_contracts = matched_contracts;
        ds.matched_tables = matched_tables.into_iter().collect();
        let ev = vec![evidence(&file, ds.line, &ds.name, "Apache Ossie dataset")];
        if has_backing_evidence && ds.matched_contracts.is_empty() && ds.matched_tables.is_empty() {
            findings.push(SemanticModelFinding {
                kind: "semantic_unresolved_source".into(),
                model: model_name.clone(),
                subject: ds.name.clone(),
                message: format!(
                    "Dataset `{}` source `{}` matches no known table or ODCS contract",
                    ds.name, ds.source
                ),
                evidence: ev.clone(),
            });
        }
        if !deprecated_contracts.is_empty() {
            findings.push(SemanticModelFinding {
                kind: "semantic_deprecated_source".into(),
                model: model_name.clone(),
                subject: ds.name.clone(),
                message: format!(
                    "Dataset `{}` targets deprecated ODCS contract(s): {}",
                    ds.name,
                    deprecated_contracts.join(", ")
                ),
                evidence: ev,
            });
        }
    }
}

fn match_dataset_contracts(
    ds: &SemanticDataset,
    contracts: &[DataContract],
) -> (Vec<String>, Vec<String>) {
    let mut matched = BTreeSet::new();
    let mut deprecated = BTreeSet::new();
    for c in contracts {
        let contract_dep = matches!(c.status.as_str(), "deprecated" | "retired");
        for obj in &c.objects {
            let tbl = crate::odcs_correlate::normalized_table_name(obj);
            if tbl == ds.table && schemas_match(obj.schema.as_deref(), ds.schema.as_deref()) {
                matched.insert(c.id.clone());
                if obj.deprecated || contract_dep {
                    deprecated.insert(c.id.clone());
                }
            }
        }
    }
    (
        matched.into_iter().collect(),
        deprecated.into_iter().collect(),
    )
}

fn check_relationships(model: &SemanticModel, findings: &mut Vec<SemanticModelFinding>) {
    let datasets: BTreeMap<&str, &SemanticDataset> = model
        .datasets
        .iter()
        .map(|d| (d.name.as_str(), d))
        .collect();
    for rel in &model.relationships {
        let ev = vec![evidence(
            &model.file,
            rel.line,
            &rel.name,
            "Apache Ossie relationship",
        )];
        let left = datasets.get(rel.left_dataset.as_str());
        let right = datasets.get(rel.right_dataset.as_str());
        if left.is_none() || right.is_none() {
            findings.push(SemanticModelFinding {
                kind: "semantic_broken_relationship".into(),
                model: model.name.clone(),
                subject: rel.name.clone(),
                message: format!(
                    "Relationship `{}` references unknown dataset (`{}` -> `{}`)",
                    rel.name, rel.left_dataset, rel.right_dataset
                ),
                evidence: ev,
            });
            continue;
        }
        check_join_keys(model, rel, left.unwrap(), right.unwrap(), &ev, findings);
    }
}

fn check_join_keys(
    model: &SemanticModel,
    rel: &svelo_core::SemanticRelationship,
    left: &SemanticDataset,
    right: &SemanticDataset,
    ev: &[ServiceEvidence],
    findings: &mut Vec<SemanticModelFinding>,
) {
    for key in &rel.keys {
        let missing_left =
            !left.fields.is_empty() && !left.fields.iter().any(|f| f.name == key.left_field);
        let missing_right =
            !right.fields.is_empty() && !right.fields.iter().any(|f| f.name == key.right_field);
        if missing_left || missing_right {
            findings.push(SemanticModelFinding {
                kind: "semantic_broken_relationship".into(),
                model: model.name.clone(),
                subject: rel.name.clone(),
                message: format!(
                    "Relationship `{}` join key `{}.{}` = `{}.{}` references an undeclared field",
                    rel.name, left.name, key.left_field, right.name, key.right_field
                ),
                evidence: ev.to_vec(),
            });
        }
    }
}

/// Merge Apache Ossie semantic models from secondary project-set roots into `base` (ADR 0024/0027).
pub(crate) fn merge_project_set(base: &mut ServiceTopology, roots: &[PathBuf]) {
    if roots.len() <= 1 {
        return;
    }
    let primary = project_name(&roots[0]);
    for m in &mut base.semantic_models.models {
        if m.origins.is_empty() {
            m.origins.push(primary.clone());
        }
    }
    for root in &roots[1..] {
        let name = project_name(root);
        let mut temp = ServiceTopology::default();
        if let Ok(canonical) = svelo_core::CanonicalPath::canonical(root.as_path())
            && let Ok(disc) = svelo_flow_common::support::Discovery::new(&canonical, &mut temp)
        {
            crate::ossie_scan::scan(&canonical, &disc, &mut temp);
            for mut m in temp.semantic_models.models {
                m.file = format!("{name}/{}", m.file);
                m.origins.push(name.clone());
                base.semantic_models.models.push(m);
            }
            for mut d in temp.semantic_models.diagnostics {
                d.file = format!("{name}/{}", d.file);
                base.semantic_models.diagnostics.push(d);
            }
        }
    }
    base.semantic_models
        .models
        .sort_by(|a, b| (&a.name, &a.file).cmp(&(&b.name, &b.file)));
    base.semantic_models.diagnostics.sort();
    base.semantic_models.diagnostics.dedup();
    if !base.semantic_models.models.is_empty() {
        correlate(base);
    }
}

fn project_name(root: &Path) -> String {
    root.file_name()
        .map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned())
}

fn evidence(file: &str, line: usize, pointer: &str, description: &str) -> ServiceEvidence {
    ServiceEvidence {
        file: file.into(),
        line: u32::try_from(line).ok(),
        pointer: pointer.into(),
        description: description.into(),
    }
}
