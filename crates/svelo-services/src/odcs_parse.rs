//! Field-level parser for Bitol ODCS v3.x documents (ADR 0027).
use crate::odcs_lines::LineMap;
use serde_yaml_ng::{Mapping, Value};
use svelo_core::{
    DataContract, DataContractMember, DataContractObject, DataContractProperty,
    DataContractQuality, DataContractRole, DataContractServer, DataContractSla, DataContractTeam,
    ServiceDiagnostic,
};

/// Parse one top-level ODCS mapping into a `DataContract` plus diagnostics.
pub(crate) fn parse_document(
    map: &Mapping,
    file: &str,
    sha256: String,
    service: Option<String>,
    lines: &mut LineMap,
) -> (Option<DataContract>, Vec<ServiceDiagnostic>) {
    let mut diags = Vec::new();
    let api_version = str_any(map, &["apiVersion", "api_version"]).unwrap_or_default();
    if !is_supported_v3(&api_version) {
        let msg = if api_version.is_empty() {
            "ODCS DataContract is missing apiVersion; expected v3.x".into()
        } else {
            format!("Unsupported ODCS apiVersion `{api_version}`; only v3.x is read")
        };
        diags.push(diag(file, &service, msg));
        return (None, diags);
    }
    let id = match str_any(map, &["id"]) {
        Some(v) if !v.is_empty() => v,
        _ => {
            diags.push(diag(
                file,
                &service,
                "ODCS DataContract is missing `id`; using file path".into(),
            ));
            format!("file:{file}")
        }
    };
    let name = str_any(map, &["name"]).unwrap_or_else(|| id.clone());
    // Consume top-level contract name line so object/property lookups stay aligned.
    let _ = lines.take_name_line(&name);
    let servers = parse_servers(map, file, &service, &mut diags);
    let default_schema = servers.iter().find_map(|s| s.schema.clone());
    let mut quality = parse_quality_list(get_any(map, &["quality"]), None);
    let mut ctx = ObjCtx {
        file,
        service: &service,
        default_schema: &default_schema,
        lines,
        quality: &mut quality,
        diags: &mut diags,
    };
    let objects = parse_objects(map, &mut ctx);
    let contract = DataContract {
        id,
        name,
        version: str_any(map, &["version"]).unwrap_or_default(),
        api_version,
        status: str_any(map, &["status"])
            .unwrap_or_default()
            .to_ascii_lowercase(),
        domain: str_any(map, &["domain"]),
        purpose: parse_purpose(map),
        service,
        file: file.into(),
        line: lines.kind_line,
        sha256,
        servers,
        objects,
        team: parse_team(map),
        roles: parse_roles(map),
        quality,
        sla: parse_sla(map),
        ai_context: parse_ai_context(map),
        origins: Vec::new(),
    };
    (Some(contract), diags)
}

fn is_supported_v3(api_version: &str) -> bool {
    let v = api_version.trim();
    v.starts_with("v3.") || v == "v3" || v.starts_with("3.")
}

fn parse_purpose(map: &Mapping) -> Option<String> {
    match get_any(map, &["description"])? {
        Value::String(s) => non_empty(s),
        Value::Mapping(m) => str_any(m, &["purpose", "usage", "limitations"]),
        _ => None,
    }
}

fn parse_servers(
    map: &Mapping,
    file: &str,
    service: &Option<String>,
    diags: &mut Vec<ServiceDiagnostic>,
) -> Vec<DataContractServer> {
    let Some(val) = get_any(map, &["servers"]) else {
        return Vec::new();
    };
    let Some(seq) = val.as_sequence() else {
        diags.push(diag(file, service, "ODCS `servers` is not a list".into()));
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq {
        let Some(m) = item.as_mapping() else {
            diags.push(diag(
                file,
                service,
                "ODCS server entry is not an object".into(),
            ));
            continue;
        };
        let server = str_any(m, &["server", "name"]).unwrap_or_else(|| "unnamed".into());
        out.push(DataContractServer {
            server,
            kind: str_any(m, &["type", "kind"])
                .unwrap_or_default()
                .to_ascii_lowercase(),
            environment: str_any(m, &["environment"]),
            database: str_any(m, &["database", "catalog"]),
            schema: str_any(m, &["schema", "dataset"]).map(|s| s.to_ascii_lowercase()),
            matched_datastore: None,
        });
    }
    out
}

struct ObjCtx<'a> {
    file: &'a str,
    service: &'a Option<String>,
    default_schema: &'a Option<String>,
    lines: &'a mut LineMap,
    quality: &'a mut Vec<DataContractQuality>,
    diags: &'a mut Vec<ServiceDiagnostic>,
}

fn parse_objects(map: &Mapping, ctx: &mut ObjCtx<'_>) -> Vec<DataContractObject> {
    let Some(val) = get_any(map, &["schema"]) else {
        return Vec::new();
    };
    let Some(seq) = val.as_sequence() else {
        ctx.diags.push(diag(
            ctx.file,
            ctx.service,
            "ODCS `schema` is not a list".into(),
        ));
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq {
        let Some(m) = item.as_mapping() else {
            ctx.diags.push(diag(
                ctx.file,
                ctx.service,
                "ODCS schema entry is not an object".into(),
            ));
            continue;
        };
        let Some(name) = str_any(m, &["name"]) else {
            ctx.diags.push(diag(
                ctx.file,
                ctx.service,
                "ODCS schema object is missing `name`".into(),
            ));
            continue;
        };
        let line = ctx.lines.take_name_line(&name);
        ctx.quality
            .extend(parse_quality_list(get_any(m, &["quality"]), Some(&name)));
        let (schema, physical_name) = split_physical(
            str_any(m, &["physicalName", "physical_name"]),
            ctx.default_schema,
        );
        let properties = parse_properties(m, &name, ctx.lines, ctx.quality);
        out.push(DataContractObject {
            name,
            physical_name,
            physical_type: str_any(m, &["physicalType", "physical_type"]),
            schema,
            description: str_any(m, &["description"]),
            deprecated: bool_any(m, &["deprecated"]).unwrap_or(false),
            line,
            properties,
            matched_tables: Vec::new(),
            writers: Vec::new(),
            consumers: Vec::new(),
        });
    }
    out
}

fn parse_properties(
    obj: &Mapping,
    obj_name: &str,
    lines: &mut LineMap,
    quality: &mut Vec<DataContractQuality>,
) -> Vec<DataContractProperty> {
    let Some(seq) = get_any(obj, &["properties"]).and_then(Value::as_sequence) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq {
        let Some(m) = item.as_mapping() else { continue };
        let Some(name) = str_any(m, &["name"]) else {
            continue;
        };
        let line = lines.take_name_line(&name);
        let col_ref = format!("{obj_name}.{name}");
        quality.extend(parse_quality_list(get_any(m, &["quality"]), Some(&col_ref)));
        let primary_key = bool_any(m, &["primaryKey", "primary_key"]).unwrap_or(false);
        let nullable =
            bool_any(m, &["nullable"]).or_else(|| bool_any(m, &["required"]).map(|r| !r));
        out.push(DataContractProperty {
            name,
            logical_type: str_any(m, &["logicalType", "logical_type"]),
            physical_type: str_any(m, &["physicalType", "physical_type"]),
            primary_key,
            nullable,
            deprecated: bool_any(m, &["deprecated"]).unwrap_or(false),
            classification: str_any(m, &["classification"]),
            semantic_role: str_any(m, &["semanticRole", "semantic_role", "role"]),
            description: str_any(m, &["description"]),
            line,
        });
    }
    out
}

fn split_physical(
    raw: Option<String>,
    default_schema: &Option<String>,
) -> (Option<String>, Option<String>) {
    let Some(p) = raw else {
        return (default_schema.clone(), None);
    };
    if let Some((left, right)) = p.rsplit_once('.') {
        let schema = left
            .rsplit('.')
            .next()
            .unwrap_or(left)
            .trim()
            .to_ascii_lowercase();
        let table = right.trim().to_string();
        return (non_empty(&schema), non_empty(&table));
    }
    (default_schema.clone(), Some(p))
}

fn parse_team(map: &Mapping) -> Option<DataContractTeam> {
    match get_any(map, &["team"])? {
        Value::Mapping(m) => Some(DataContractTeam {
            name: str_any(m, &["name"]),
            description: str_any(m, &["description"]),
            members: parse_members(get_any(m, &["members"])),
        }),
        Value::Sequence(seq) => Some(DataContractTeam {
            name: None,
            description: None,
            members: parse_members(Some(&Value::Sequence(seq.clone()))),
        }),
        _ => None,
    }
}

fn parse_members(val: Option<&Value>) -> Vec<DataContractMember> {
    let Some(seq) = val.and_then(Value::as_sequence) else {
        return Vec::new();
    };
    seq.iter()
        .filter_map(Value::as_mapping)
        .filter_map(|m| {
            let username = str_any(m, &["username", "name", "email"])?;
            Some(DataContractMember {
                username,
                role: str_any(m, &["role"]),
            })
        })
        .collect()
}

fn parse_roles(map: &Mapping) -> Vec<DataContractRole> {
    let Some(seq) = get_any(map, &["roles"]).and_then(Value::as_sequence) else {
        return Vec::new();
    };
    seq.iter()
        .filter_map(Value::as_mapping)
        .filter_map(|m| {
            let role = str_any(m, &["role", "name"])?;
            Some(DataContractRole {
                role,
                access: str_any(m, &["access"]),
                description: str_any(m, &["description"]),
            })
        })
        .collect()
}

fn parse_quality_list(val: Option<&Value>, column: Option<&str>) -> Vec<DataContractQuality> {
    let Some(seq) = val.and_then(Value::as_sequence) else {
        return Vec::new();
    };
    seq.iter()
        .filter_map(Value::as_mapping)
        .map(|m| DataContractQuality {
            kind: str_any(m, &["type", "metric", "rule"]).unwrap_or_else(|| "custom".into()),
            description: str_any(m, &["description"]),
            rule: str_any(
                m,
                &["query", "mustBe", "mustBeLessThan", "mustBeGreaterThan"],
            ),
            column: column.map(str::to_owned),
        })
        .collect()
}

fn parse_sla(map: &Mapping) -> Vec<DataContractSla> {
    let Some(seq) = get_any(map, &["slaProperties", "sla_properties"]).and_then(Value::as_sequence)
    else {
        return Vec::new();
    };
    seq.iter()
        .filter_map(Value::as_mapping)
        .filter_map(|m| {
            let property = str_any(m, &["property", "name"])?;
            Some(DataContractSla {
                property,
                value: scalar_any(m, &["value"]),
                unit: str_any(m, &["unit"]),
                description: str_any(m, &["description"]),
            })
        })
        .collect()
}

fn parse_ai_context(map: &Mapping) -> Option<String> {
    match get_any(map, &["ai_context", "aiContext"])? {
        Value::String(s) => non_empty(s),
        Value::Mapping(m) => str_any(m, &["instructions", "summary", "description"])
            .or_else(|| serde_json::to_string(m).ok()),
        _ => None,
    }
}

pub(crate) fn get_any<'a>(map: &'a Mapping, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|k| map.get(Value::String((*k).into())))
}

pub(crate) fn str_any(map: &Mapping, keys: &[&str]) -> Option<String> {
    let v = get_any(map, keys)?;
    match v {
        Value::String(s) => non_empty(s),
        _ => None,
    }
}

fn scalar_any(map: &Mapping, keys: &[&str]) -> Option<String> {
    match get_any(map, keys)? {
        Value::String(s) => non_empty(s),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn bool_any(map: &Mapping, keys: &[&str]) -> Option<bool> {
    get_any(map, keys).and_then(Value::as_bool)
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_owned())
    }
}

fn diag(file: &str, service: &Option<String>, message: String) -> ServiceDiagnostic {
    ServiceDiagnostic {
        file: file.into(),
        service: service.clone(),
        message,
    }
}
