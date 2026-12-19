//! Correlates ODCS v3.x data contracts with `ServiceTopology.datastores`
//! (tables, nodes, accesses, shared tables) and computes static findings (ADR 0027).
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::{
    AccessMode, DataContract, DataContractFinding, DataContractObject, ServiceEvidence,
    ServiceTable, ServiceTopology, SharedDatastoreScope, SharedTableContract, schemas_match,
};

/// Run ODCS discovery + correlation and attach results to `report`.
pub(crate) fn augment(
    root: &std::path::Path,
    discovery: &svelo_flow_common::support::Discovery,
    report: &mut ServiceTopology,
) {
    crate::odcs_scan::scan(root, discovery, report);
    if !report.data_contracts.contracts.is_empty() {
        correlate(report);
    }
}

/// Re-run correlation and findings on an already populated `ServiceTopology`
/// (also used after merging a project set).
pub(crate) fn correlate(report: &mut ServiceTopology) {
    let has_any_table = !report.datastores.tables.is_empty();
    let mut findings = Vec::new();
    let mut table_contracts: BTreeMap<String, Vec<SharedTableContract>> = BTreeMap::new();
    for contract in &mut report.data_contracts.contracts {
        match_servers(contract, &report.datastores.nodes);
        let meta = ContractMeta::from(contract);
        for obj in &mut contract.objects {
            let table_name = normalized_table_name(obj);
            let matched = matching_tables(
                &table_name,
                obj.schema.as_deref(),
                &report.datastores.tables,
            );
            obj.matched_tables = matched
                .iter()
                .map(|t| format!("{}::{}", t.service, t.name))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let (writers, consumers) = matching_accesses(
                &table_name,
                obj.schema.as_deref(),
                &report.datastores.accesses,
            );
            obj.writers = writers;
            obj.consumers = consumers;
            record_shared_link(&mut table_contracts, &table_name, &meta);
            collect_object_findings(
                &meta,
                obj,
                &table_name,
                &matched,
                ObjFlags {
                    check_missing: meta.active && has_any_table,
                    deprecated: meta.deprecated || obj.deprecated,
                },
                &mut findings,
            );
        }
    }
    enrich_shared_datastores(report, &table_contracts);
    findings.sort_by(|a, b| {
        (&a.kind, &a.contract_id, &a.subject).cmp(&(&b.kind, &b.contract_id, &b.subject))
    });
    findings.dedup();
    report.data_contracts.findings = findings;
}

fn match_servers(contract: &mut DataContract, nodes: &[svelo_core::Datastore]) {
    for server in &mut contract.servers {
        let norm = normalize_engine(&server.kind);
        let matched = nodes.iter().find(|n| {
            n.engine
                .as_deref()
                .is_some_and(|e| normalize_engine(e) == norm)
        });
        server.matched_datastore = matched.map(|n| n.id.clone());
    }
}

fn normalize_engine(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" | "pg" => "postgresql".into(),
        "mssql" | "sqlserver" | "sql_server" | "tsql" => "mssql".into(),
        "mysql" | "mariadb" => "mysql".into(),
        "oracle" | "oracledb" => "oracle".into(),
        "sqlite" | "sqlite3" => "sqlite".into(),
        other => other.into(),
    }
}

pub(crate) fn normalized_table_name(obj: &DataContractObject) -> String {
    obj.physical_name
        .as_deref()
        .unwrap_or(&obj.name)
        .trim()
        .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
        .to_ascii_lowercase()
}

fn matching_tables<'a>(
    table_name: &str,
    schema: Option<&str>,
    tables: &'a [ServiceTable],
) -> Vec<&'a ServiceTable> {
    tables
        .iter()
        .filter(|t| t.name == table_name && schemas_match(t.schema.as_deref(), schema))
        .collect()
}

fn matching_accesses(
    table_name: &str,
    schema: Option<&str>,
    accesses: &[svelo_core::TableAccess],
) -> (Vec<String>, Vec<String>) {
    let mut writers = BTreeSet::new();
    let mut consumers = BTreeSet::new();
    for acc in accesses {
        if acc.table == table_name && schemas_match(acc.schema.as_deref(), schema) {
            match acc.mode {
                AccessMode::Write => {
                    writers.insert(acc.service.clone());
                }
                AccessMode::Read => {
                    consumers.insert(acc.service.clone());
                }
            }
        }
    }
    (
        writers.into_iter().collect(),
        consumers.into_iter().collect(),
    )
}

struct ContractMeta {
    id: String,
    name: String,
    status: String,
    file: String,
    service: Option<String>,
    allowed_writers: BTreeSet<String>,
    active: bool,
    deprecated: bool,
}

impl ContractMeta {
    fn from(c: &DataContract) -> Self {
        let allowed_writers = c
            .roles
            .iter()
            .filter(|r| {
                r.access
                    .as_deref()
                    .is_some_and(|a| a.to_ascii_lowercase().contains("write"))
            })
            .map(|r| r.role.to_ascii_lowercase())
            .collect();
        Self {
            id: c.id.clone(),
            name: c.name.clone(),
            status: c.status.clone(),
            file: c.file.clone(),
            service: c.service.clone(),
            allowed_writers,
            active: c.status.is_empty() || c.status == "active",
            deprecated: is_deprecated_status(&c.status),
        }
    }
}

fn record_shared_link(
    map: &mut BTreeMap<String, Vec<SharedTableContract>>,
    table_name: &str,
    meta: &ContractMeta,
) {
    let entry = SharedTableContract {
        table: table_name.into(),
        contract_id: meta.id.clone(),
        contract_name: meta.name.clone(),
        status: if meta.status.is_empty() {
            "active".into()
        } else {
            meta.status.clone()
        },
    };
    let list = map.entry(table_name.into()).or_default();
    if !list.contains(&entry) {
        list.push(entry);
    }
}

fn enrich_shared_datastores(
    report: &mut ServiceTopology,
    table_contracts: &BTreeMap<String, Vec<SharedTableContract>>,
) {
    for shared in &mut report.datastores.shared {
        if shared.scope != SharedDatastoreScope::Table {
            continue;
        }
        let mut links = BTreeSet::new();
        for table in &shared.tables {
            if let Some(found) = table_contracts.get(table) {
                for link in found {
                    links.insert(link.clone());
                }
            }
        }
        shared.contracts = links.into_iter().collect();
    }
}

struct ObjFlags {
    check_missing: bool,
    deprecated: bool,
}

fn collect_object_findings(
    meta: &ContractMeta,
    obj: &DataContractObject,
    table_name: &str,
    matched: &[&ServiceTable],
    flags: ObjFlags,
    findings: &mut Vec<DataContractFinding>,
) {
    let ev = vec![evidence(
        &meta.file,
        obj.line,
        &obj.name,
        "ODCS schema object",
    )];
    if flags.check_missing && matched.is_empty() {
        findings.push(DataContractFinding {
            kind: "contract_table_missing".into(),
            contract_id: meta.id.clone(),
            subject: table_name.into(),
            message: format!("Active ODCS object `{table_name}` matches no discovered table"),
            services: meta.service.iter().cloned().collect(),
            evidence: ev.clone(),
        });
    }
    check_column_drift(meta, obj, table_name, matched, findings);
    check_undeclared_writers(meta, obj, table_name, &ev, findings);
    if flags.deprecated && (!obj.writers.is_empty() || !obj.consumers.is_empty()) {
        let services: Vec<String> = obj
            .writers
            .iter()
            .chain(obj.consumers.iter())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        findings.push(DataContractFinding {
            kind: "contract_deprecated_usage".into(),
            contract_id: meta.id.clone(),
            subject: table_name.into(),
            message: format!("Deprecated ODCS object `{table_name}` is still accessed statically"),
            services,
            evidence: ev,
        });
    }
}

fn check_column_drift(
    meta: &ContractMeta,
    obj: &DataContractObject,
    table_name: &str,
    matched: &[&ServiceTable],
    findings: &mut Vec<DataContractFinding>,
) {
    let ddl_tables: Vec<&ServiceTable> = matched
        .iter()
        .copied()
        .filter(|t| !t.columns.is_empty())
        .collect();
    if ddl_tables.is_empty() {
        return;
    }
    for prop in &obj.properties {
        let pname = prop.name.to_ascii_lowercase();
        let found_cols: Vec<(&ServiceTable, &svelo_core::TableColumn)> = ddl_tables
            .iter()
            .copied()
            .filter_map(|t| {
                t.columns
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&pname))
                    .map(|c| (t, c))
            })
            .collect();
        let ev = vec![evidence(
            &meta.file,
            prop.line,
            &format!("{table_name}.{}", prop.name),
            "ODCS property",
        )];
        if found_cols.is_empty() {
            findings.push(DataContractFinding {
                kind: "contract_column_drift".into(),
                contract_id: meta.id.clone(),
                subject: format!("{table_name}.{}", prop.name),
                message: format!(
                    "ODCS property `{}` is missing from DDL table `{table_name}`",
                    prop.name
                ),
                services: ddl_tables
                    .iter()
                    .map(|t| t.service.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                evidence: ev,
            });
            continue;
        }
        check_column_constraints(meta, prop, table_name, &found_cols, &ev, findings);
    }
}

fn check_column_constraints(
    meta: &ContractMeta,
    prop: &svelo_core::DataContractProperty,
    table_name: &str,
    found_cols: &[(&ServiceTable, &svelo_core::TableColumn)],
    ev: &[ServiceEvidence],
    findings: &mut Vec<DataContractFinding>,
) {
    let pname = prop.name.to_ascii_lowercase();
    if prop.primary_key
        && !found_cols
            .iter()
            .any(|(t, _)| t.primary_key.iter().any(|k| k.eq_ignore_ascii_case(&pname)))
    {
        findings.push(DataContractFinding {
            kind: "contract_column_drift".into(),
            contract_id: meta.id.clone(),
            subject: format!("{table_name}.{}", prop.name),
            message: format!(
                "ODCS primary key `{}` is not a primary key in DDL table `{table_name}`",
                prop.name
            ),
            services: found_cols
                .iter()
                .map(|(t, _)| t.service.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            evidence: ev.to_vec(),
        });
    }
    if prop.nullable == Some(false) && found_cols.iter().all(|(_, c)| c.nullable) {
        findings.push(DataContractFinding {
            kind: "contract_column_drift".into(),
            contract_id: meta.id.clone(),
            subject: format!("{table_name}.{}", prop.name),
            message: format!(
                "ODCS non-nullable property `{}` is nullable in DDL table `{table_name}`",
                prop.name
            ),
            services: found_cols
                .iter()
                .map(|(t, _)| t.service.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            evidence: ev.to_vec(),
        });
    }
}

fn check_undeclared_writers(
    meta: &ContractMeta,
    obj: &DataContractObject,
    table_name: &str,
    ev: &[ServiceEvidence],
    findings: &mut Vec<DataContractFinding>,
) {
    let Some(owner) = meta.service.as_deref() else {
        return;
    };
    let unauthorized: Vec<String> = obj
        .writers
        .iter()
        .filter(|w| w.as_str() != owner && !meta.allowed_writers.contains(&w.to_ascii_lowercase()))
        .cloned()
        .collect();
    if !unauthorized.is_empty() {
        findings.push(DataContractFinding {
            kind: "contract_undeclared_writer".into(),
            contract_id: meta.id.clone(),
            subject: table_name.into(),
            message: format!(
                "Table `{table_name}` owned by `{owner}` has undeclared static writer(s): {}",
                unauthorized.join(", ")
            ),
            services: unauthorized,
            evidence: ev.to_vec(),
        });
    }
}

fn is_deprecated_status(status: &str) -> bool {
    matches!(status, "deprecated" | "retired")
}

fn evidence(file: &str, line: usize, pointer: &str, description: &str) -> ServiceEvidence {
    ServiceEvidence {
        file: file.into(),
        line: u32::try_from(line).ok(),
        pointer: pointer.into(),
        description: description.into(),
    }
}

/// Merge ODCS contracts from secondary project-set roots into `base` and re-correlate (ADR 0024/0027).
pub(crate) fn merge_project_set(base: &mut ServiceTopology, roots: &[std::path::PathBuf]) {
    if roots.len() <= 1 {
        return;
    }
    let primary = project_name(&roots[0]);
    for c in &mut base.data_contracts.contracts {
        if c.origins.is_empty() {
            c.origins.push(primary.clone());
        }
    }
    for root in &roots[1..] {
        let name = project_name(root);
        let mut temp = ServiceTopology::default();
        if let Ok(canonical) = svelo_core::CanonicalPath::canonical(root.as_path())
            && let Ok(disc) = svelo_flow_common::support::Discovery::new(&canonical, &mut temp)
        {
            crate::odcs_scan::scan(&canonical, &disc, &mut temp);
            for mut c in temp.data_contracts.contracts {
                c.file = format!("{name}/{}", c.file);
                c.origins.push(name.clone());
                base.data_contracts.contracts.push(c);
            }
            for mut d in temp.data_contracts.diagnostics {
                d.file = format!("{name}/{}", d.file);
                base.data_contracts.diagnostics.push(d);
            }
        }
    }
    base.data_contracts
        .contracts
        .sort_by(|a, b| (&a.id, &a.file).cmp(&(&b.id, &b.file)));
    base.data_contracts.diagnostics.sort();
    base.data_contracts.diagnostics.dedup();
    if !base.data_contracts.contracts.is_empty() {
        correlate(base);
    }
}

fn project_name(root: &std::path::Path) -> String {
    root.file_name()
        .map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned())
}
