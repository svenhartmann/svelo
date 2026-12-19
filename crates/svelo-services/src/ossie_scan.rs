//! Static discovery of Apache Ossie (formerly OSI) semantic models (ADR 0027).
//! Rejects OpenAPI, AsyncAPI, ODCS, Kubernetes, Compose and dbt lookalikes.
use crate::odcs_lines::LineMap;
use crate::odcs_parse::{get_any, str_any};
use crate::ossie_parse::parse_model;
use crate::yaml_guarded;
use serde_yaml_ng::{Mapping, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use svelo_core::{SemanticModel, ServiceDiagnostic, ServiceTopology};
use svelo_flow_common::repo_file::read_repo_file;
use svelo_flow_common::support::{Discovery, diagnostic, owners, test_path};

const MAX_BYTES: u64 = 1 << 20;
const MAX_ENTRIES: usize = 50_000;
const MAX_FILES: usize = 500;
const EXTS: [&str; 3] = ["yaml", "yml", "json"];

pub(crate) fn scan(root: &Path, discovery: &Discovery, report: &mut ServiceTopology) {
    let mut visited = 0usize;
    let mut matched = 0usize;
    let mut models = Vec::new();
    let mut diags = Vec::new();
    for entry in discovery.walk_cached(root).entries.iter() {
        if !entry.is_file {
            continue;
        }
        visited += 1;
        if visited > MAX_ENTRIES {
            push_diag(
                report,
                &mut diags,
                ".",
                None,
                format!("Apache Ossie scan stopped after {MAX_ENTRIES} files"),
            );
            break;
        }
        let Some(ext) = entry.path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !EXTS.iter().any(|e| e.eq_ignore_ascii_case(ext)) || test_path(&entry.rel) {
            continue;
        }
        let Ok(bytes) = read_repo_file(root, Path::new(&entry.rel), MAX_BYTES) else {
            continue;
        };
        if !looks_like_ossie(&bytes) {
            continue;
        }
        matched += 1;
        if matched > MAX_FILES {
            push_diag(
                report,
                &mut diags,
                &entry.rel,
                None,
                format!("Apache Ossie scan stopped after {MAX_FILES} files"),
            );
            break;
        }
        process_file(&entry.rel, &bytes, report, &mut models, &mut diags);
    }
    models.sort_by(|a, b| (&a.name, &a.file).cmp(&(&b.name, &b.file)));
    diags.sort();
    diags.dedup();
    report.semantic_models.models = models;
    report.semantic_models.diagnostics = diags;
}

/// Cheap pre-filter: only parse files mentioning `datasets` or `ossie`.
fn looks_like_ossie(bytes: &[u8]) -> bool {
    bytes.windows(8).any(|w| w == b"datasets") || bytes.windows(5).any(|w| w == b"ossie")
}

fn process_file(
    rel: &str,
    bytes: &[u8],
    report: &mut ServiceTopology,
    models: &mut Vec<SemanticModel>,
    diags: &mut Vec<ServiceDiagnostic>,
) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let owner = single_owner(report, rel);
    let has_schema_hint = has_ossie_schema_comment(text);
    let value: Value = match yaml_guarded::from_slice(bytes) {
        Ok(v) => v,
        Err(err) => {
            if has_schema_hint {
                push_diag(
                    report,
                    diags,
                    rel,
                    owner,
                    format!("Apache Ossie file could not be parsed: {err}"),
                );
            }
            return;
        }
    };
    let Some(map) = value.as_mapping() else {
        return;
    };
    if !is_ossie_document(map, has_schema_hint) {
        return;
    }
    let sha256 = format!("{:x}", Sha256::digest(bytes));
    let mut lines = LineMap::scan(text);
    let (parsed, file_diags) = parse_model(map, rel, sha256, owner, &mut lines);
    for d in file_diags {
        push_diag(report, diags, &d.file, d.service, d.message);
    }
    if let Some(m) = parsed {
        models.push(m);
    }
}

fn has_ossie_schema_comment(text: &str) -> bool {
    text.lines().take(5).any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("$schema")
            && (lower.contains("ossie") || lower.contains("open-semantic-interchange"))
    })
}

fn is_ossie_document(map: &Mapping, schema_hint: bool) -> bool {
    if is_known_non_ossie(map) {
        return false;
    }
    if schema_hint
        || str_any(map, &["$schema"]).is_some_and(|s| {
            let l = s.to_ascii_lowercase();
            l.contains("ossie") || l.contains("open-semantic-interchange")
        })
    {
        return true;
    }
    if str_any(map, &["name"]).is_none() || str_any(map, &["version"]).is_none() {
        return false;
    }
    let Some(seq) = get_any(map, &["datasets"]).and_then(Value::as_sequence) else {
        return false;
    };
    !seq.is_empty()
        && seq
            .iter()
            .filter_map(Value::as_mapping)
            .any(|d| str_any(d, &["name"]).is_some() && str_any(d, &["source"]).is_some())
}

fn is_known_non_ossie(map: &Mapping) -> bool {
    str_any(
        map,
        &["openapi", "swagger", "asyncapi", "apiVersion", "kind"],
    )
    .is_some()
        || get_any(map, &["services", "models", "sources"]).is_some()
}

fn single_owner(report: &ServiceTopology, rel: &str) -> Option<String> {
    let list = owners(report, rel);
    if list.len() == 1 {
        list.into_iter().next()
    } else {
        None
    }
}

fn push_diag(
    report: &mut ServiceTopology,
    diags: &mut Vec<ServiceDiagnostic>,
    file: &str,
    service: Option<String>,
    message: String,
) {
    diagnostic(report, file, service.as_deref(), &message);
    diags.push(ServiceDiagnostic {
        file: file.into(),
        service,
        message,
    });
}
