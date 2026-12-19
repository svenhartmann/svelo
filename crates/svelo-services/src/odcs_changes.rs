//! Explicit ODCS baseline persistence and breaking-change comparison (ADR 0027).
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use svelo_core::{
    CanonicalPath, DataContract, DataContractChange, DataContractComparisonReport,
    DataContractObject, DataContractProperty, ServiceTopology, SveloError,
};
use svelo_flow_common::project_files;

const BASELINE_FILE: &str = "odcs-contracts.json";
const BASELINE: &str = ".svelo/odcs-contracts.json";
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Baseline {
    schema_version: u32,
    contracts: Vec<DataContract>,
}

/// Save the current ODCS contracts as `.svelo/odcs-contracts.json`.
pub fn save_odcs_baseline(
    root: &Path,
    topology: &ServiceTopology,
) -> Result<DataContractComparisonReport, SveloError> {
    let canonical = root.canonical()?;
    let payload = Baseline {
        schema_version: 1,
        contracts: topology.data_contracts.contracts.clone(),
    };
    let mut bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|e| SveloError::Analysis(format!("Could not serialize ODCS baseline: {e}")))?;
    bytes.push(b'\n');
    project_files::write_project_file(&canonical, Path::new(BASELINE_FILE), &bytes, true)
        .map_err(|e| SveloError::Analysis(format!("Could not write ODCS baseline: {e}")))?;
    Ok(compare_odcs_baseline(root, topology))
}

/// Compare current ODCS contracts in `topology` against `.svelo/odcs-contracts.json`.
pub fn compare_odcs_baseline(
    root: &Path,
    topology: &ServiceTopology,
) -> DataContractComparisonReport {
    let contracts = topology.data_contracts.contracts.clone();
    let findings = topology.data_contracts.findings.clone();
    let mut diagnostics: Vec<String> = topology
        .data_contracts
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.file, d.message))
        .collect();
    let canonical = match root.canonical() {
        Ok(c) => c,
        Err(e) => {
            diagnostics.push(format!("Could not resolve project root: {e}"));
            return report(
                contracts,
                findings,
                "invalid_baseline",
                Vec::new(),
                diagnostics,
            );
        }
    };
    let bytes = match project_files::read_repo_file(&canonical, Path::new(BASELINE), MAX_BYTES) {
        Ok(b) => b,
        Err(_) => return report(contracts, findings, "no_baseline", Vec::new(), diagnostics),
    };
    let baseline: Baseline = match serde_json::from_slice::<Baseline>(&bytes) {
        Ok(b) if b.schema_version == 1 => b,
        _ => {
            diagnostics
                .push("Invalid ODCS baseline; run `svelo contracts --odcs-baseline` again.".into());
            return report(
                contracts,
                findings,
                "invalid_baseline",
                Vec::new(),
                diagnostics,
            );
        }
    };
    let changes = diff_contracts(&baseline.contracts, &contracts);
    let status = if changes.is_empty() {
        "unchanged"
    } else {
        "changed"
    };
    report(contracts, findings, status, changes, diagnostics)
}

fn report(
    contracts: Vec<DataContract>,
    findings: Vec<svelo_core::DataContractFinding>,
    status: &str,
    changes: Vec<DataContractChange>,
    diagnostics: Vec<String>,
) -> DataContractComparisonReport {
    DataContractComparisonReport {
        contracts,
        findings,
        comparison_status: status.into(),
        changes,
        diagnostics,
    }
}

fn diff_contracts(old: &[DataContract], cur: &[DataContract]) -> Vec<DataContractChange> {
    let old_map: BTreeMap<&str, &DataContract> = old.iter().map(|c| (c.id.as_str(), c)).collect();
    let cur_map: BTreeMap<&str, &DataContract> = cur.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut changes = Vec::new();
    for (id, prev) in &old_map {
        match cur_map.get(id) {
            None => changes.push(DataContractChange {
                contract_id: (*id).into(),
                object: "*".into(),
                property: None,
                kind: "removed_contract".into(),
                severity: "breaking".into(),
                message: format!("ODCS contract `{id}` was removed"),
                consumers: all_consumers(prev),
            }),
            Some(now) => diff_one_contract(prev, now, &mut changes),
        }
    }
    changes.sort_by(|a, b| {
        (&a.contract_id, &a.object, &a.property, &a.kind).cmp(&(
            &b.contract_id,
            &b.object,
            &b.property,
            &b.kind,
        ))
    });
    changes
}

fn diff_one_contract(prev: &DataContract, now: &DataContract, out: &mut Vec<DataContractChange>) {
    if prev.status != now.status {
        let sev = if matches!(now.status.as_str(), "deprecated" | "retired") {
            "review"
        } else {
            "info"
        };
        out.push(DataContractChange {
            contract_id: now.id.clone(),
            object: "*".into(),
            property: None,
            kind: "status_changed".into(),
            severity: sev.into(),
            message: format!("Status changed from `{}` to `{}`", prev.status, now.status),
            consumers: all_consumers(now),
        });
    }
    if prev.sla != now.sla {
        out.push(DataContractChange {
            contract_id: now.id.clone(),
            object: "*".into(),
            property: None,
            kind: "sla_changed".into(),
            severity: "review".into(),
            message: "SLA properties changed".into(),
            consumers: all_consumers(now),
        });
    }
    diff_objects(&now.id, &prev.objects, &now.objects, out);
}

fn diff_objects(
    contract_id: &str,
    prev: &[DataContractObject],
    now: &[DataContractObject],
    out: &mut Vec<DataContractChange>,
) {
    let old_map: BTreeMap<&str, &DataContractObject> =
        prev.iter().map(|o| (o.name.as_str(), o)).collect();
    let cur_map: BTreeMap<&str, &DataContractObject> =
        now.iter().map(|o| (o.name.as_str(), o)).collect();
    for (name, p) in &old_map {
        match cur_map.get(name) {
            None => out.push(DataContractChange {
                contract_id: contract_id.into(),
                object: (*name).into(),
                property: None,
                kind: "removed_object".into(),
                severity: "breaking".into(),
                message: format!("Schema object `{name}` was removed"),
                consumers: p.consumers.clone(),
            }),
            Some(c) => diff_properties(contract_id, name, p, c, out),
        }
    }
    for name in cur_map.keys() {
        if !old_map.contains_key(name) {
            out.push(DataContractChange {
                contract_id: contract_id.into(),
                object: (*name).into(),
                property: None,
                kind: "added_object".into(),
                severity: "info".into(),
                message: format!("Schema object `{name}` was added"),
                consumers: Vec::new(),
            });
        }
    }
}

fn diff_properties(
    contract_id: &str,
    obj_name: &str,
    prev: &DataContractObject,
    now: &DataContractObject,
    out: &mut Vec<DataContractChange>,
) {
    let old_map: BTreeMap<&str, &DataContractProperty> = prev
        .properties
        .iter()
        .map(|p| (p.name.as_str(), p))
        .collect();
    let cur_map: BTreeMap<&str, &DataContractProperty> = now
        .properties
        .iter()
        .map(|p| (p.name.as_str(), p))
        .collect();
    for (pname, p) in &old_map {
        match cur_map.get(pname) {
            None => out.push(DataContractChange {
                contract_id: contract_id.into(),
                object: obj_name.into(),
                property: Some((*pname).into()),
                kind: "removed_property".into(),
                severity: "breaking".into(),
                message: format!("Property `{obj_name}.{pname}` was removed"),
                consumers: now.consumers.clone(),
            }),
            Some(c) => diff_one_property(contract_id, obj_name, p, c, &now.consumers, out),
        }
    }
    for (pname, c) in &cur_map {
        if !old_map.contains_key(pname) {
            let breaking = c.nullable == Some(false) || c.primary_key;
            out.push(DataContractChange {
                contract_id: contract_id.into(),
                object: obj_name.into(),
                property: Some((*pname).into()),
                kind: if breaking {
                    "required_added"
                } else {
                    "added_property"
                }
                .into(),
                severity: if breaking { "breaking" } else { "info" }.into(),
                message: format!("Property `{obj_name}.{pname}` was added"),
                consumers: if breaking {
                    now.consumers.clone()
                } else {
                    Vec::new()
                },
            });
        }
    }
}

fn diff_one_property(
    contract_id: &str,
    obj_name: &str,
    prev: &DataContractProperty,
    now: &DataContractProperty,
    consumers: &[String],
    out: &mut Vec<DataContractChange>,
) {
    if prev.nullable != Some(false) && now.nullable == Some(false) {
        out.push(DataContractChange {
            contract_id: contract_id.into(),
            object: obj_name.into(),
            property: Some(now.name.clone()),
            kind: "required_added".into(),
            severity: "breaking".into(),
            message: format!("Property `{obj_name}.{}` became non-nullable", now.name),
            consumers: consumers.to_vec(),
        });
    }
    if prev.primary_key != now.primary_key {
        out.push(DataContractChange {
            contract_id: contract_id.into(),
            object: obj_name.into(),
            property: Some(now.name.clone()),
            kind: "pk_changed".into(),
            severity: "breaking".into(),
            message: format!("Primary key flag changed on `{obj_name}.{}`", now.name),
            consumers: consumers.to_vec(),
        });
    }
    if prev.logical_type != now.logical_type || prev.physical_type != now.physical_type {
        out.push(DataContractChange {
            contract_id: contract_id.into(),
            object: obj_name.into(),
            property: Some(now.name.clone()),
            kind: "type_changed".into(),
            severity: "review".into(),
            message: format!("Type changed on `{obj_name}.{}`", now.name),
            consumers: consumers.to_vec(),
        });
    }
}

fn all_consumers(contract: &DataContract) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for obj in &contract.objects {
        set.extend(obj.consumers.iter().cloned());
    }
    set.into_iter().collect()
}
