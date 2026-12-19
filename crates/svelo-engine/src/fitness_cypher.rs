//! Declarative read-only openCypher constraints (`[[rules.cypher]]`, ADR 0035).
//!
//! With `--features db`, synchronizes an ephemeral in-tempdir `LadybugStore`
//! (never touching `.svelo/graph.db`), runs each sanitized query under the
//! store's timeout and row budget, and emits deterministic
//! `FindingKind::FitnessRule` findings (`fitness:<rule_id>:<sha256>`).
//!
//! Without `--features db` (slim build), honors each rule's `on_unmeasured`
//! policy (`report` default -> non-suppressible `Info`, `fail` -> `Error`)
//! with ID `fitness-unmeasured:<rule_id>`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Map as JsonMap, Value as JsonValue};
use sha2::{Digest, Sha256};
#[cfg(not(feature = "db"))]
use svelo_core::OnUnmeasured;
use svelo_core::{Config, CypherRule, Finding, FindingKind, Graph, Ref, Report, SveloError};
#[cfg(feature = "db")]
use svelo_core::{Cut, aggregate};
use svelo_store::QueryResult;

#[cfg(feature = "db")]
use crate::store_rich::build_rich_graph_payload;

/// Maximum rows fetched per openCypher fitness rule (matches store row cap).
pub const CYPHER_RULE_ROW_LIMIT: usize = 1_000;

/// Evaluate all `[[rules.cypher]]` constraints for `check` and fitness gates.
///
/// Returns `Ok(Vec::new())` immediately with zero DB or scanner overhead when
/// `config.rules.cypher` is empty.
#[tracing::instrument(skip_all)]
pub fn evaluate_cypher_rules(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
    report: &Report,
) -> Result<Vec<Finding>, SveloError> {
    if config.rules.cypher.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(feature = "db")]
    {
        evaluate_with_db(root, config, file_graph, report)
    }
    #[cfg(not(feature = "db"))]
    {
        let _ = (root, file_graph, report);
        Ok(evaluate_without_db(&config.rules.cypher))
    }
}

/// Stable length-prefixed SHA-256 fingerprint for one Cypher constraint match:
/// `fitness:<rule_id>:<64-hex-sha256>`.
pub fn cypher_finding_id(rule_id: &str, canonical_row_json: &str) -> String {
    let mut digest = Sha256::new();
    for part in [rule_id, "cypher", canonical_row_json] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    format!("fitness:{rule_id}:{:x}", digest.finalize())
}

/// Convert a [`QueryResult`] for one [`CypherRule`] into deterministically
/// sorted, deduplicated [`Finding`] records.
pub fn findings_from_query_result(rule: &CypherRule, result: &QueryResult) -> Vec<Finding> {
    RowFindingBuilder::build(rule, result)
}

fn sort_and_dedup_findings(findings: &mut Vec<Finding>) {
    findings.sort_by(|left, right| {
        left.severity
            .cmp(&right.severity)
            .then_with(|| left.id.cmp(&right.id))
    });
    findings.dedup_by(|a, b| a.id == b.id);
}

#[cfg(feature = "db")]
fn evaluate_with_db(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
    report: &Report,
) -> Result<Vec<Finding>, SveloError> {
    let temp_dir = tempfile::tempdir()
        .map_err(|err| SveloError::Analysis(format!("cypher rules temp dir: {err}")))?;
    let db_path = temp_dir.path().join("cypher-rules.db");
    let mut store = svelo_store::LadybugStore::open(&db_path)?;
    let view_graph = aggregate(
        file_graph,
        &Cut::at_depth(file_graph, config.modules.depth as usize),
    );
    let needs_rich = config.rules.cypher.iter().any(|rule| rule.rich_graph);
    if needs_rich {
        let payload = build_rich_graph_payload(root, config, file_graph)?;
        store.sync_rich(&view_graph, report, &payload)?;
    } else {
        store.sync(&view_graph, report)?;
    }

    let mut findings = Vec::new();
    for rule in &config.rules.cypher {
        let result = store
            .query(&rule.query, CYPHER_RULE_ROW_LIMIT)
            .map_err(|err| SveloError::Analysis(format!("cypher rule '{}': {err}", rule.id)))?;
        findings.extend(findings_from_query_result(rule, &result));
    }
    sort_and_dedup_findings(&mut findings);
    Ok(findings)
}

#[cfg(not(feature = "db"))]
fn evaluate_without_db(rules: &[CypherRule]) -> Vec<Finding> {
    let mut findings: Vec<Finding> = rules
        .iter()
        .map(|rule| {
            let severity = rule.on_unmeasured.unwrap_or(OnUnmeasured::Report).severity();
            Finding {
                kind: FindingKind::FitnessRule,
                id: format!("fitness-unmeasured:{}", rule.id),
                severity,
                nodes: Vec::new(),
                edge_count: 0,
                cycles_sampled: 0,
                sampling: None,
                suggested_cuts: Vec::new(),
                evidence: Vec::new(),
                message: Some(format!(
                    "Cypher rule {:?} could not be evaluated: this build lacks '--features db' (LadybugDB store unavailable).",
                    rule.id
                )),
            }
        })
        .collect();
    sort_and_dedup_findings(&mut findings);
    findings
}

struct RowFindingBuilder;

impl RowFindingBuilder {
    fn build(rule: &CypherRule, result: &QueryResult) -> Vec<Finding> {
        if result.rows.is_empty() {
            return Vec::new();
        }
        let mut keyed: Vec<(String, &[JsonValue])> = result
            .rows
            .iter()
            .map(|row| {
                (
                    Self::canonical_row_json(&result.columns, row),
                    row.as_slice(),
                )
            })
            .collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        keyed.dedup_by(|a, b| a.0 == b.0);

        keyed
            .into_iter()
            .map(|(canonical, row)| Self::row_to_finding(rule, result, &canonical, row))
            .collect()
    }

    fn row_to_finding(
        rule: &CypherRule,
        result: &QueryResult,
        canonical_json: &str,
        row: &[JsonValue],
    ) -> Finding {
        let summary = Self::format_row_summary(&result.columns, row);
        let nodes = Self::extract_nodes(row);
        let evidence = Self::extract_evidence(&result.columns, row, &summary);
        let message = Self::format_message(rule, &summary, result.truncated);
        Finding {
            kind: FindingKind::FitnessRule,
            id: cypher_finding_id(&rule.id, canonical_json),
            severity: rule.severity.into(),
            nodes,
            edge_count: 0,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
            evidence,
            message: Some(message),
        }
    }

    fn canonical_row_json(columns: &[String], row: &[JsonValue]) -> String {
        let mut map = BTreeMap::new();
        for (idx, val) in row.iter().enumerate() {
            let key = columns
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("col_{idx}"));
            map.insert(key, Self::canonicalize_json(val));
        }
        serde_json::to_string(&map).unwrap_or_else(|_| "{}".into())
    }

    fn canonicalize_json(value: &JsonValue) -> JsonValue {
        match value {
            JsonValue::Array(items) => {
                JsonValue::Array(items.iter().map(Self::canonicalize_json).collect())
            }
            JsonValue::Object(entries) => {
                let mut sorted: Vec<(&String, &JsonValue)> = entries.iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(b.0));
                let mut out = JsonMap::with_capacity(sorted.len());
                for (k, v) in sorted {
                    out.insert(k.clone(), Self::canonicalize_json(v));
                }
                JsonValue::Object(out)
            }
            other => other.clone(),
        }
    }

    fn format_row_summary(columns: &[String], row: &[JsonValue]) -> String {
        row.iter()
            .enumerate()
            .map(|(idx, val)| {
                let col = columns.get(idx).map(String::as_str).unwrap_or("value");
                format!("{col}={}", Self::render_cell(val))
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn render_cell(val: &JsonValue) -> String {
        match val {
            JsonValue::String(s) => s.clone(),
            JsonValue::Null => "null".into(),
            other => other.to_string(),
        }
    }

    fn format_message(rule: &CypherRule, summary: &str, truncated: bool) -> String {
        let mut msg = if rule.message.trim().is_empty() {
            format!("Cypher rule {:?} matched violation", rule.id)
        } else {
            rule.message.trim().to_string()
        };
        if !summary.is_empty() {
            msg.push_str(&format!(" ({summary})"));
        }
        if truncated {
            msg.push_str(&format!(" [truncated at {CYPHER_RULE_ROW_LIMIT} rows]"));
        }
        msg
    }

    fn extract_nodes(row: &[JsonValue]) -> Vec<String> {
        let mut nodes = BTreeSet::new();
        for cell in row {
            match cell {
                JsonValue::String(text) if !text.trim().is_empty() => {
                    nodes.insert(text.clone());
                }
                JsonValue::Object(map) => {
                    for key in ["name", "path", "id"] {
                        if let Some(JsonValue::String(text)) = map.get(key)
                            && !text.trim().is_empty()
                        {
                            nodes.insert(text.clone());
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        nodes.into_iter().collect()
    }

    fn extract_evidence(columns: &[String], row: &[JsonValue], summary: &str) -> Vec<Ref> {
        let mut file: Option<String> = None;
        let mut line: Option<u32> = None;
        for (idx, cell) in row.iter().enumerate() {
            let col = columns
                .get(idx)
                .map(|c| c.to_ascii_lowercase())
                .unwrap_or_default();
            Self::inspect_evidence_cell(&col, cell, &mut file, &mut line);
        }
        file.map(|path| {
            vec![Ref {
                file: path,
                line: line.unwrap_or(1).max(1),
                raw: summary.to_string(),
            }]
        })
        .unwrap_or_default()
    }

    fn inspect_evidence_cell(
        col: &str,
        cell: &JsonValue,
        file: &mut Option<String>,
        line: &mut Option<u32>,
    ) {
        if file.is_none()
            && Self::is_file_column(col)
            && let JsonValue::String(path) = cell
            && !path.trim().is_empty()
        {
            *file = Some(path.clone());
        } else if line.is_none()
            && Self::is_line_column(col)
            && let Some(n) = cell.as_u64().and_then(|v| u32::try_from(v).ok())
        {
            *line = Some(n);
        } else if let JsonValue::Object(map) = cell {
            Self::inspect_evidence_object(map, file, line);
        }
    }

    fn inspect_evidence_object(
        map: &JsonMap<String, JsonValue>,
        file: &mut Option<String>,
        line: &mut Option<u32>,
    ) {
        if file.is_none() {
            for key in ["file", "path"] {
                if let Some(JsonValue::String(path)) = map.get(key)
                    && !path.trim().is_empty()
                {
                    *file = Some(path.clone());
                    break;
                }
            }
        }
        if line.is_none()
            && let Some(n) = map
                .get("line")
                .and_then(JsonValue::as_u64)
                .and_then(|v| u32::try_from(v).ok())
        {
            *line = Some(n);
        }
    }

    fn is_file_column(col: &str) -> bool {
        matches!(col, "file" | "path") || col.ends_with(".file") || col.ends_with(".path")
    }

    fn is_line_column(col: &str) -> bool {
        col == "line" || col.ends_with(".line")
    }
}
