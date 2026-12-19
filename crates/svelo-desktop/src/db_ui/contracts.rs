//! Dynamic `Data contracts` sub-tab in the Data view (ADR 0027):
//! renders discovered ODCS v3.x contracts, servers, schema objects/properties,
//! consumers/writers, read-only SLA/quality rules and drift findings as `DbRel` lines.
use std::collections::HashSet;

use svelo_engine::core::{DataContract, DataContractObject, ServiceTopology};

use super::objects::{Line, line};

/// Sub-item identifier in `DbModel.engines`.
pub const SUB_ITEM: &str = "data_contracts";

/// Build flat `DbRel` lines for the `Data contracts` sub-tab.
pub fn lines(t: &ServiceTopology, open: &HashSet<String>) -> Vec<Line> {
    let mut out = Vec::new();
    for c in &t.data_contracts.contracts {
        contract_block(c, open, &mut out);
    }
    for f in &t.data_contracts.findings {
        let services = if f.services.is_empty() {
            f.message.clone()
        } else {
            format!("{} ({})", f.message, f.services.join(", "))
        };
        out.push(line(3, &format!("{} · {}", f.kind, f.subject), &services));
    }
    out
}

/// Inline ODCS badge lines for a relational table, if covered by any contract.
pub fn table_badges(t: &ServiceTopology, table_name: &str, out: &mut Vec<Line>) {
    for c in &t.data_contracts.contracts {
        let covers = c.objects.iter().any(|o| {
            let physical = o.physical_name.as_deref().unwrap_or(&o.name);
            physical.eq_ignore_ascii_case(table_name)
        });
        if covers {
            let status = if c.status.is_empty() {
                "active"
            } else {
                &c.status
            };
            let ver = if c.version.is_empty() {
                status.to_string()
            } else {
                format!("v{} · {status}", c.version)
            };
            let owner = owner_label(c);
            out.push(Line {
                file: c.file.clone(),
                line: c.line as i32,
                clickable: !c.file.is_empty() && !c.file.contains(':'),
                ..line(10, &format!("ODCS {}", c.name), &format!("{ver} · {owner}"))
            });
        }
    }
}

fn contract_block(c: &DataContract, open: &HashSet<String>, out: &mut Vec<Line>) {
    let status = if c.status.is_empty() {
        "active"
    } else {
        &c.status
    };
    let head = if c.version.is_empty() {
        format!("{} · {status} ({})", c.name, c.api_version)
    } else {
        format!("{} v{} · {status} ({})", c.name, c.version, c.api_version)
    };
    out.push(line(0, &head, ""));
    let owner = owner_label(c);
    let mut meta = vec![format!("owner: {owner}")];
    if let Some(d) = &c.domain {
        meta.push(format!("domain: {d}"));
    }
    if !c.servers.is_empty() {
        let srv: Vec<String> = c
            .servers
            .iter()
            .map(|s| format!("{}[{}]", s.server, s.kind))
            .collect();
        meta.push(format!("servers: {}", srv.join(", ")));
    }
    out.push(line(1, &c.id, &meta.join(" · ")));
    if let Some(p) = &c.purpose {
        out.push(line(1, "purpose", p));
    }
    if let Some(ai) = &c.ai_context {
        out.push(line(1, "ai_context", ai));
    }
    for s in &c.sla {
        let val = match (&s.value, &s.unit) {
            (Some(v), Some(u)) => format!("{v} {u}"),
            (Some(v), None) => v.clone(),
            _ => s.description.clone().unwrap_or_default(),
        };
        out.push(line(1, &format!("SLA {}", s.property), &val));
    }
    for q in &c.quality {
        let detail = q
            .rule
            .as_deref()
            .or(q.description.as_deref())
            .unwrap_or_default();
        out.push(line(1, &format!("quality {}", q.kind), detail));
    }
    for obj in &c.objects {
        object_rows(c, obj, open, out);
    }
}

fn object_rows(
    c: &DataContract,
    obj: &DataContractObject,
    open: &HashSet<String>,
    out: &mut Vec<Line>,
) {
    let key = format!("odcs\u{1}{}\u{1}{}", c.id, obj.name);
    let expandable = !obj.properties.is_empty();
    let is_open = expandable && open.contains(&key);
    let label = match (&obj.physical_name, obj.deprecated) {
        (Some(p), true) if p != &obj.name => format!("{} ({p}) [deprecated]", obj.name),
        (Some(p), false) if p != &obj.name => format!("{} ({p})", obj.name),
        (_, true) => format!("{} [deprecated]", obj.name),
        _ => obj.name.clone(),
    };
    out.push(Line {
        file: c.file.clone(),
        line: obj.line as i32,
        clickable: !c.file.is_empty() && !c.file.contains(':'),
        expandable,
        open: is_open,
        key,
        ..line(2, &label, "")
    });
    if !obj.consumers.is_empty() || !obj.writers.is_empty() {
        out.push(Line {
            file: obj.writers.join(", "),
            flags: obj.writers.len() as i32,
            ..line(11, &obj.name, &obj.consumers.join(", "))
        });
    }
    if !is_open {
        return;
    }
    for p in &obj.properties {
        let mut ty = p
            .physical_type
            .as_deref()
            .or(p.logical_type.as_deref())
            .unwrap_or("any")
            .to_string();
        if let Some(cl) = &p.classification {
            ty.push_str(&format!(" · {cl}"));
        }
        if p.deprecated {
            ty.push_str(" · deprecated");
        }
        let nullable = p.nullable.unwrap_or(!p.primary_key);
        out.push(Line {
            flags: i32::from(p.primary_key) | (i32::from(nullable) << 1),
            ..line(7, &p.name, &ty)
        });
    }
}

fn owner_label(c: &DataContract) -> &str {
    c.team
        .as_ref()
        .and_then(|t| t.name.as_deref())
        .or(c.service.as_deref())
        .unwrap_or("unowned")
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{DataContractFinding, DataContractProperty, DataContractTeam};

    #[test]
    fn renders_contract_objects_properties_and_findings() {
        let mut t = ServiceTopology::default();
        t.data_contracts.contracts.push(DataContract {
            id: "urn:dc:orders".into(),
            name: "orders".into(),
            version: "1.0.0".into(),
            api_version: "v3.2.0".into(),
            status: "active".into(),
            file: "contracts/orders.yaml".into(),
            line: 2,
            team: Some(DataContractTeam {
                name: Some("checkout".into()),
                ..Default::default()
            }),
            objects: vec![DataContractObject {
                name: "orders".into(),
                line: 10,
                consumers: vec!["billing".into()],
                properties: vec![DataContractProperty {
                    name: "order_id".into(),
                    logical_type: Some("string".into()),
                    primary_key: true,
                    nullable: Some(false),
                    line: 12,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        });
        t.data_contracts.findings.push(DataContractFinding {
            kind: "contract_column_drift".into(),
            contract_id: "urn:dc:orders".into(),
            subject: "orders.total".into(),
            message: "missing".into(),
            services: vec![],
            evidence: vec![],
        });
        let mut open = HashSet::new();
        open.insert("odcs\u{1}urn:dc:orders\u{1}orders".into());
        let rows = lines(&t, &open);
        assert!(
            rows.iter()
                .any(|r| r.kind == 0 && r.text.contains("orders v1.0.0"))
        );
        assert!(
            rows.iter()
                .any(|r| r.kind == 2 && r.clickable && r.line == 10)
        );
        assert!(
            rows.iter()
                .any(|r| r.kind == 7 && r.text == "order_id" && r.flags == 1)
        );
        assert!(
            rows.iter()
                .any(|r| r.kind == 3 && r.text.contains("contract_column_drift"))
        );
    }
}
