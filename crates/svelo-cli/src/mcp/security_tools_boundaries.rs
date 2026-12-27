//! Static trust-boundary and PII-lineage findings for MCP `security_findings` (ADR 0033).

use serde_json::{Value, json};
use svelo_engine::SecurityReport;
use svelo_engine::core::BoundaryFinding;

fn matches(
    row: &BoundaryFinding,
    severity: Option<&str>,
    evidence_level: Option<&str>,
    query: &str,
) -> bool {
    severity.is_none_or(|sev| row.severity == sev)
        && evidence_level.is_none_or(|lvl| row.evidence_level.as_str() == lvl)
        && (query.is_empty()
            || [&row.rule, &row.subject, &row.message]
                .into_iter()
                .chain(row.services.iter())
                .any(|text| text.to_lowercase().contains(query)))
}

/// Adds paginated `boundary_findings` (and `trust_summary` when present) strictly
/// within the 4 KiB `MAX_RESPONSE_BYTES` budget. Oversized single entries are
/// explicitly replaced with an `omitted` placeholder while advancing the cursor.
pub(crate) fn add(
    reply: &mut Value,
    report: &SecurityReport,
    (severity, evidence_level, query): (Option<&str>, Option<&str>, &str),
    (offset, limit): (Option<usize>, usize),
) {
    let offset = offset.unwrap_or(0);
    let rows: Vec<_> = report
        .boundary_findings
        .iter()
        .filter(|row| matches(row, severity, evidence_level, query))
        .collect();
    if let Some(summary) = &report.trust_summary {
        let candidate = serde_json::to_value(summary).expect("trust summary serializes");
        reply["trust_summary"] = candidate;
        if json_size(reply) > crate::mcp::tools::MAX_RESPONSE_BYTES / 4 * 3 {
            reply.as_object_mut().unwrap().remove("trust_summary");
            reply["metadata_truncated"] = true.into();
        }
    }
    reply["boundary_total"] = report.boundary_findings.len().into();
    reply["boundary_matching"] = rows.len().into();
    reply["boundary_findings"] = json!([]);
    reply["boundary_next_offset"] = Value::Null;
    // Reserve space for advisory findings when advisories exist.
    let budget = if report.findings.is_empty() {
        crate::mcp::tools::MAX_RESPONSE_BYTES
    } else {
        crate::mcp::tools::MAX_RESPONSE_BYTES / 4 * 3
    };
    let mut returned = 0;
    let mut omitted_row = false;
    for (index, row) in rows.iter().enumerate().skip(offset).take(limit) {
        reply["boundary_findings"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(row).expect("boundary finding serializes"));
        if json_size(reply) > budget {
            reply["boundary_findings"].as_array_mut().unwrap().pop();
            if returned > 0 {
                break;
            }
            reply["boundary_findings"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "index": index,
                    "omitted": true,
                    "reason": "finding_exceeds_response_limit",
                    "hint": "Run svelo security <path> for the complete boundary finding."
                }));
            omitted_row = true;
        }
        returned += 1;
    }
    let next = offset.saturating_add(returned);
    if next < rows.len() {
        reply["boundary_next_offset"] = next.into();
        reply["truncated"] = true.into();
    } else if omitted_row {
        reply["truncated"] = true.into();
    }
}

fn json_size(value: &Value) -> usize {
    serde_json::to_vec(value).expect("plain JSON").len()
}

/// Enriches MCP `service_topology` JSON with trust-boundary totals and summary
/// counts (only when `topology.trust_boundaries` is non-empty). Keeps the fixed
/// `totals` map untouched so empty topologies and project-set comparisons stay
/// byte-identical.
pub(crate) fn enrich_topology(value: &mut Value, topology: &svelo_engine::core::ServiceTopology) {
    let tb = &topology.trust_boundaries;
    if tb.is_empty() {
        return;
    }
    value["trust_totals"] = json!({
        "trust_zones": tb.zones.len(),
        "trust_endpoints": tb.endpoints.len(),
        "data_classifications": tb.classifications.len(),
        "pii_lineage_paths": tb.lineage.len(),
        "boundary_findings": tb.findings.len(),
    });
    let s = &tb.summary;
    value["trust_zone_counts"] =
        serde_json::to_value(&s.zone_counts).expect("zone counts serialize");
    value["data_classification_counts"] = json!({
        "declared": s.declared_classifications,
        "heuristic_candidate": s.heuristic_classifications,
    });
}

const TRUST_SHRINK_POINTERS: [&str; 6] = [
    "/trust_boundaries/zones",
    "/trust_boundaries/endpoints",
    "/trust_boundaries/classifications",
    "/trust_boundaries/lineage",
    "/trust_boundaries/findings",
    "/trust_boundaries/diagnostics",
];

/// Drops detailed `hops` arrays first, then shrinks the largest sampled lists
/// until `value` fits within `MAX_RESPONSE_BYTES` while preserving exact `totals`.
pub(crate) fn shrink_topology(value: &mut Value, lists: &[(&str, &str)]) {
    if value.to_string().len() > crate::mcp::tools::MAX_RESPONSE_BYTES && drop_lineage_hops(value) {
        value["truncated"] = json!(true);
    }
    while value.to_string().len() > crate::mcp::tools::MAX_RESPONSE_BYTES {
        value["truncated"] = json!(true);
        value["sample_notice"] = json!(
            "Lists are partial samples; use totals for counts and the CLI services --format json for the full topology."
        );
        let largest = lists
            .iter()
            .map(|(_, pointer)| *pointer)
            .chain(TRUST_SHRINK_POINTERS)
            .filter_map(|pointer| {
                let items = value.pointer(pointer)?.as_array()?;
                (!items.is_empty()).then(|| (pointer, Value::from(items.clone()).to_string().len()))
            })
            .max_by_key(|(_, size)| *size);
        let Some((pointer, _)) = largest else { break };
        let items = value
            .pointer_mut(pointer)
            .and_then(Value::as_array_mut)
            .expect("topology lists");
        items.truncate(items.len() / 2);
    }
}

fn drop_lineage_hops(value: &mut Value) -> bool {
    let Some(items) = value
        .pointer_mut("/trust_boundaries/lineage")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut dropped = false;
    for path in items {
        if let Some(obj) = path.as_object_mut()
            && obj.remove("hops").is_some()
        {
            dropped = true;
        }
    }
    dropped
}
