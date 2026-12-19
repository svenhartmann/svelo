//! Static discovery and parsing of Bitol ODCS v3.x data contracts (ADR 0027).
//! Strict top-level signature (`kind: DataContract`) rejects Kubernetes, OpenAPI,
//! AsyncAPI and Compose lookalikes.
use crate::odcs_lines::LineMap;
use crate::odcs_parse::{parse_document, str_any};
use crate::yaml_guarded;
use serde_yaml_ng::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use svelo_core::{DataContract, ServiceDiagnostic, ServiceTopology};
use svelo_flow_common::repo_file::read_repo_file;
use svelo_flow_common::support::{Discovery, diagnostic, owners, test_path};

const MAX_BYTES: u64 = 1 << 20;
const MAX_ENTRIES: usize = 50_000;
const MAX_FILES: usize = 500;
const EXTS: [&str; 3] = ["yaml", "yml", "json"];

pub(crate) fn scan(root: &Path, discovery: &Discovery, report: &mut ServiceTopology) {
    let mut visited = 0usize;
    let mut matched_files = 0usize;
    let mut contracts = Vec::new();
    let mut diags = Vec::new();
    for entry in discovery.walk_cached(root).entries.iter() {
        if !entry.is_file {
            continue;
        }
        visited += 1;
        if visited > MAX_ENTRIES {
            let msg = format!("ODCS scan stopped after {MAX_ENTRIES} files");
            push_diag(report, &mut diags, ".", None, msg);
            break;
        }
        let Some(ext) = entry.path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !EXTS.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            continue;
        }
        let rel = entry.rel.as_str();
        if test_path(rel) {
            continue;
        }
        let Some(bytes) = read_bytes(root, rel, report, &mut diags) else {
            continue;
        };
        if !looks_like_odcs(&bytes) {
            continue;
        }
        matched_files += 1;
        if matched_files > MAX_FILES {
            let msg = format!("ODCS scan stopped after {MAX_FILES} contract files");
            push_diag(report, &mut diags, rel, None, msg);
            break;
        }
        process_file(rel, &bytes, report, &mut contracts, &mut diags);
    }
    contracts.sort_by(|a, b| (&a.id, &a.file).cmp(&(&b.id, &b.file)));
    diags.sort();
    diags.dedup();
    report.data_contracts.contracts = contracts;
    report.data_contracts.diagnostics = diags;
}

fn read_bytes(
    root: &Path,
    rel: &str,
    report: &mut ServiceTopology,
    diags: &mut Vec<ServiceDiagnostic>,
) -> Option<Vec<u8>> {
    match read_repo_file(root, Path::new(rel), MAX_BYTES) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            if rel.contains("contract") || rel.contains("odcs") {
                push_diag(
                    report,
                    diags,
                    rel,
                    None,
                    format!("ODCS file not read: {err}"),
                );
            }
            None
        }
    }
}

/// Fast byte-level pre-filter: only files mentioning `DataContract` are parsed.
fn looks_like_odcs(bytes: &[u8]) -> bool {
    bytes.windows(12).any(|w| w == b"DataContract")
}

fn process_file(
    rel: &str,
    bytes: &[u8],
    report: &mut ServiceTopology,
    contracts: &mut Vec<DataContract>,
    diags: &mut Vec<ServiceDiagnostic>,
) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        push_diag(
            report,
            diags,
            rel,
            None,
            "ODCS candidate is not valid UTF-8".into(),
        );
        return;
    };
    let owner = single_owner(report, rel);
    let value: Value = match yaml_guarded::from_slice(bytes) {
        Ok(v) => v,
        Err(err) => {
            if has_top_level_datacontract(text) {
                push_diag(
                    report,
                    diags,
                    rel,
                    owner,
                    format!("ODCS file could not be parsed: {err}"),
                );
            }
            return;
        }
    };
    let Some(map) = value.as_mapping() else {
        return;
    };
    if str_any(map, &["kind"]).as_deref() != Some("DataContract") {
        return;
    }
    // Reject OpenAPI/AsyncAPI/Compose documents that happen to use `kind` oddly.
    if str_any(map, &["openapi", "asyncapi", "swagger"]).is_some() {
        return;
    }
    let sha256 = format!("{:x}", Sha256::digest(bytes));
    let mut lines = LineMap::scan(text);
    let (parsed, file_diags) = parse_document(map, rel, sha256, owner, &mut lines);
    for d in file_diags {
        push_diag(report, diags, &d.file, d.service, d.message);
    }
    if let Some(c) = parsed {
        contracts.push(c);
    }
}

fn has_top_level_datacontract(text: &str) -> bool {
    text.lines().any(|line| {
        let t = line.trim_end();
        !t.starts_with([' ', '\t']) && t.contains("kind") && t.contains("DataContract")
    })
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
