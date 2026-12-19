//! Data-contract (ODCS) and semantic-model (Apache Ossie) impact enrichment
//! for `change_context` (ADR 0027).
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use svelo_core::{DataContract, DataContractObject, SemanticModel, ServiceTopology};

/// Prepend unresolved seeds and append ODCS impact items when targets touch
/// contracted tables or contract YAML files.
pub(crate) fn merge_items(
    root: &Path,
    targets: &[String],
    mut items: Vec<Value>,
    unresolved: Vec<Value>,
) -> Vec<Value> {
    items.splice(0..0, unresolved);
    if targets.is_empty() {
        return items;
    }
    if let Ok(topology) = svelo_services::analyze_services(root) {
        items.extend(impact_items(&topology, targets));
    }
    items
}

pub(crate) fn impact_items(topology: &ServiceTopology, targets: &[String]) -> Vec<Value> {
    if topology.data_contracts.contracts.is_empty() && topology.semantic_models.models.is_empty() {
        return Vec::new();
    }
    let touched_files: BTreeSet<String> = targets.iter().map(|t| norm(t)).collect();
    let touched_tables = tables_in_files(topology, &touched_files);
    let mut out = Vec::new();
    for contract in &topology.data_contracts.contracts {
        let direct = touched_files.contains(&norm(&contract.file));
        for obj in &contract.objects {
            let tbl = obj
                .physical_name
                .as_deref()
                .unwrap_or(&obj.name)
                .to_ascii_lowercase();
            if direct || touched_tables.contains(&tbl) {
                out.push(impact_record(contract, obj, &tbl, direct));
            }
        }
    }
    for model in &topology.semantic_models.models {
        append_semantic_impact(model, &touched_files, &touched_tables, &mut out);
    }
    out
}

fn append_semantic_impact(
    model: &SemanticModel,
    touched_files: &BTreeSet<String>,
    touched_tables: &BTreeSet<String>,
    out: &mut Vec<Value>,
) {
    let direct = touched_files.contains(&norm(&model.file));
    let metric_names: Vec<&str> = model.metrics.iter().map(|m| m.name.as_str()).collect();
    for ds in &model.datasets {
        if direct || touched_tables.contains(&ds.table) {
            out.push(json!({
                "kind": "semantic_model_impact",
                "model": model.name,
                "version": model.version,
                "dataset": ds.name,
                "source": ds.source,
                "table": ds.table,
                "direct_model_edit": direct,
                "metrics": metric_names,
                "ai_context": ds.ai_context.as_deref().or(model.ai_context.as_deref()),
                "file": model.file,
                "line": ds.line,
            }));
        }
    }
}

fn tables_in_files(topology: &ServiceTopology, files: &BTreeSet<String>) -> BTreeSet<String> {
    let mut tables = BTreeSet::new();
    for table in &topology.datastores.tables {
        if table
            .evidence
            .iter()
            .any(|e| files.contains(&norm(&e.file)))
        {
            tables.insert(table.name.clone());
        }
    }
    for acc in &topology.datastores.accesses {
        if acc.evidence.iter().any(|e| files.contains(&norm(&e.file))) {
            tables.insert(acc.table.clone());
        }
    }
    tables
}

fn impact_record(
    contract: &DataContract,
    obj: &DataContractObject,
    table: &str,
    direct_contract_edit: bool,
) -> Value {
    json!({
        "kind": "data_contract_impact",
        "contract_id": contract.id,
        "contract_name": contract.name,
        "status": contract.status,
        "owner": contract.team.as_ref().and_then(|t| t.name.as_deref()).or(contract.service.as_deref()),
        "table": table,
        "direct_contract_edit": direct_contract_edit,
        "consumers": obj.consumers,
        "writers": obj.writers,
        "ai_context": contract.ai_context,
        "file": contract.file,
        "line": obj.line,
    })
}

fn norm(path: &str) -> String {
    path.trim_start_matches("./").replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::{DataContractTeam, ServiceEvidence, ServiceTable};

    #[test]
    fn emits_impact_for_table_source_and_contract_file() {
        let mut topo = ServiceTopology::default();
        topo.datastores.tables.push(ServiceTable {
            service: "orders".into(),
            name: "orders".into(),
            evidence: vec![ServiceEvidence {
                file: "orders/V1.sql".into(),
                pointer: "CREATE TABLE".into(),
                line: Some(1),
                description: "DDL".into(),
            }],
            ..Default::default()
        });
        topo.data_contracts.contracts.push(DataContract {
            id: "urn:dc:orders".into(),
            name: "orders_contract".into(),
            status: "active".into(),
            file: "orders/orders.odcs.yaml".into(),
            line: 2,
            team: Some(DataContractTeam {
                name: Some("checkout".into()),
                ..Default::default()
            }),
            objects: vec![DataContractObject {
                name: "orders".into(),
                line: 10,
                consumers: vec!["billing".into()],
                ..Default::default()
            }],
            ..Default::default()
        });
        let items = impact_items(&topo, &["orders/V1.sql".into()]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["kind"], "data_contract_impact");
        assert_eq!(items[0]["contract_id"], "urn:dc:orders");
        assert_eq!(items[0]["consumers"][0], "billing");
    }
}
