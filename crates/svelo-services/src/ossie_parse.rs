//! Versioned parser for Apache Ossie (formerly OSI) semantic models (ADR 0027).
use crate::odcs_lines::LineMap;
use crate::odcs_parse::{get_any, str_any};
use serde_yaml_ng::{Mapping, Value};
use svelo_core::{
    SemanticDataset, SemanticField, SemanticJoinKey, SemanticMetric, SemanticModel,
    SemanticRelationship, ServiceDiagnostic,
};

/// Parse one Apache Ossie mapping into a `SemanticModel` plus diagnostics.
pub(crate) fn parse_model(
    map: &Mapping,
    file: &str,
    sha256: String,
    service: Option<String>,
    lines: &mut LineMap,
) -> (Option<SemanticModel>, Vec<ServiceDiagnostic>) {
    let mut diags = Vec::new();
    let version = str_any(map, &["version"]).unwrap_or_default();
    if !is_supported_version(&version) {
        let msg = if version.is_empty() {
            "Apache Ossie model is missing `version`".into()
        } else {
            format!("Unsupported Apache Ossie spec version `{version}`; expected 0.1.x–1.x")
        };
        diags.push(diag(file, &service, msg));
        return (None, diags);
    }
    let Some(name) = str_any(map, &["name"]) else {
        diags.push(diag(
            file,
            &service,
            "Apache Ossie model is missing `name`".into(),
        ));
        return (None, diags);
    };
    let line = lines.take_name_line(&name);
    let mut metrics = Vec::new();
    let datasets = parse_datasets(map, file, &service, lines, &mut metrics, &mut diags);
    let relationships = parse_relationships(map, file, &service, lines, &mut diags);
    metrics.extend(parse_metrics(get_any(map, &["metrics"]), "model", lines));
    let model = SemanticModel {
        name,
        version,
        description: str_any(map, &["description"]),
        ai_context: parse_ai_context(map),
        service,
        file: file.into(),
        line,
        sha256,
        datasets,
        relationships,
        metrics,
        origins: Vec::new(),
    };
    (Some(model), diags)
}

/// Pinned Apache Ossie spec versions (0.1.x, 0.2.x, 0.3.x, 1.x).
pub(crate) fn is_supported_version(version: &str) -> bool {
    let v = version.trim().trim_start_matches('v');
    v.starts_with("0.1")
        || v.starts_with("0.2")
        || v.starts_with("0.3")
        || v.starts_with("1.")
        || v == "1"
}

fn parse_datasets(
    map: &Mapping,
    file: &str,
    service: &Option<String>,
    lines: &mut LineMap,
    metrics: &mut Vec<SemanticMetric>,
    diags: &mut Vec<ServiceDiagnostic>,
) -> Vec<SemanticDataset> {
    let Some(val) = get_any(map, &["datasets"]) else {
        return Vec::new();
    };
    let Some(seq) = val.as_sequence() else {
        diags.push(diag(
            file,
            service,
            "Apache Ossie `datasets` is not a list".into(),
        ));
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq {
        let Some(m) = item.as_mapping() else {
            diags.push(diag(
                file,
                service,
                "Apache Ossie dataset entry is not an object".into(),
            ));
            continue;
        };
        let Some(name) = str_any(m, &["name"]) else {
            diags.push(diag(
                file,
                service,
                "Apache Ossie dataset is missing `name`".into(),
            ));
            continue;
        };
        let Some(source) = str_any(m, &["source"]) else {
            diags.push(diag(
                file,
                service,
                format!("Apache Ossie dataset `{name}` is missing `source`"),
            ));
            continue;
        };
        let line = lines.take_name_line(&name);
        let (schema, table) = split_source(&source);
        let fields = parse_fields(m, lines);
        metrics.extend(parse_metrics(get_any(m, &["metrics"]), &name, lines));
        out.push(SemanticDataset {
            name,
            source,
            schema,
            table,
            primary_key: str_list(m, &["primary_key", "primaryKey"]),
            description: str_any(m, &["description"]),
            ai_context: parse_ai_context(m),
            line,
            fields,
            matched_contracts: Vec::new(),
            matched_tables: Vec::new(),
        });
    }
    out
}

fn parse_fields(dataset: &Mapping, lines: &mut LineMap) -> Vec<SemanticField> {
    let Some(seq) = get_any(dataset, &["fields"]).and_then(Value::as_sequence) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq {
        let Some(m) = item.as_mapping() else { continue };
        let Some(name) = str_any(m, &["name"]) else {
            continue;
        };
        let line = lines.take_name_line(&name);
        let is_time_dimension = get_any(m, &["dimension"])
            .and_then(Value::as_mapping)
            .and_then(|d| get_any(d, &["is_time", "isTime"]))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(SemanticField {
            name,
            datatype: str_any(m, &["datatype", "data_type", "type"]),
            expression_sql: parse_expression_sql(m),
            is_time_dimension,
            description: str_any(m, &["description"]),
            ai_context: parse_ai_context(m),
            line,
        });
    }
    out
}

fn parse_relationships(
    map: &Mapping,
    file: &str,
    service: &Option<String>,
    lines: &mut LineMap,
    diags: &mut Vec<ServiceDiagnostic>,
) -> Vec<SemanticRelationship> {
    let Some(val) = get_any(map, &["relationships"]) else {
        return Vec::new();
    };
    let Some(seq) = val.as_sequence() else {
        diags.push(diag(
            file,
            service,
            "Apache Ossie `relationships` is not a list".into(),
        ));
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq {
        let Some(m) = item.as_mapping() else { continue };
        let name = str_any(m, &["name"]).unwrap_or_else(|| "unnamed".into());
        let (Some(left), Some(right)) = (
            str_any(m, &["left_dataset", "from", "left"]),
            str_any(m, &["right_dataset", "to", "right"]),
        ) else {
            diags.push(diag(
                file,
                service,
                format!("Apache Ossie relationship `{name}` is missing datasets"),
            ));
            continue;
        };
        let line = lines.take_name_line(&name);
        out.push(SemanticRelationship {
            name,
            left_dataset: left,
            right_dataset: right,
            keys: parse_join_keys(m),
            cardinality: str_any(m, &["cardinality"]),
            line,
        });
    }
    out
}

fn parse_join_keys(rel: &Mapping) -> Vec<SemanticJoinKey> {
    let Some(seq) = get_any(rel, &["keys"]).and_then(Value::as_sequence) else {
        return Vec::new();
    };
    seq.iter()
        .filter_map(Value::as_mapping)
        .filter_map(|m| {
            Some(SemanticJoinKey {
                left_field: str_any(m, &["left_field", "left"])?,
                right_field: str_any(m, &["right_field", "right"])?,
            })
        })
        .collect()
}

fn parse_metrics(val: Option<&Value>, scope: &str, lines: &mut LineMap) -> Vec<SemanticMetric> {
    let Some(seq) = val.and_then(Value::as_sequence) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq {
        let Some(m) = item.as_mapping() else { continue };
        let Some(name) = str_any(m, &["name"]) else {
            continue;
        };
        let line = lines.take_name_line(&name);
        out.push(SemanticMetric {
            name,
            scope: scope.into(),
            datatype: str_any(m, &["datatype", "data_type", "type"]),
            expression_sql: parse_expression_sql(m),
            description: str_any(m, &["description"]),
            ai_context: parse_ai_context(m),
            line,
        });
    }
    out
}

fn parse_expression_sql(map: &Mapping) -> Option<String> {
    match get_any(map, &["expression"])? {
        Value::String(s) => non_empty(s),
        Value::Mapping(m) => str_any(m, &["sql", "ansi", "default"]).or_else(|| {
            get_any(m, &["dialects"])
                .and_then(Value::as_sequence)
                .and_then(|seq| {
                    seq.iter()
                        .filter_map(Value::as_mapping)
                        .find_map(|d| str_any(d, &["expression", "sql"]))
                })
        }),
        _ => None,
    }
}

fn parse_ai_context(map: &Mapping) -> Option<String> {
    match get_any(map, &["ai_context", "aiContext"])? {
        Value::String(s) => non_empty(s),
        Value::Mapping(m) => str_any(m, &["instructions", "summary", "description"])
            .or_else(|| serde_json::to_string(m).ok()),
        _ => None,
    }
}

fn split_source(source: &str) -> (Option<String>, String) {
    let parts: Vec<&str> = source
        .split('.')
        .map(|s| {
            s.trim()
                .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
        })
        .filter(|s| !s.is_empty())
        .collect();
    match parts.as_slice() {
        [] => (None, String::new()),
        [table] => (None, table.to_ascii_lowercase()),
        [.., schema, table] => (
            Some(schema.to_ascii_lowercase()),
            table.to_ascii_lowercase(),
        ),
    }
}

fn str_list(map: &Mapping, keys: &[&str]) -> Vec<String> {
    get_any(map, keys)
        .and_then(Value::as_sequence)
        .map(|seq| {
            seq.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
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
