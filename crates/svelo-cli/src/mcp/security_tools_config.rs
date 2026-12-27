//! Configuration findings (connection strings with literal credentials) for `security_findings`.
use serde_json::{Value, json};
use svelo_engine::{ConfigurationFinding, SecurityReport};

fn matches(row: &ConfigurationFinding, severity: Option<&str>, query: &str) -> bool {
    severity.is_none_or(|severity| row.severity == severity)
        && (query.is_empty()
            || [&row.rule, &row.file, &row.key]
                .into_iter()
                .chain(row.engine.as_ref())
                .any(|text| text.to_lowercase().contains(query)))
}

/// Adds `configuration` rows within the first three quarters of the response budget, so
/// advisory findings keep the rest. Rows never carry a value or a user name.
pub(crate) fn add(
    reply: &mut Value,
    report: &SecurityReport,
    (severity, query): (Option<&str>, &str),
    (offset, limit): (Option<usize>, usize),
) {
    let offset = offset.unwrap_or(0);
    let rows: Vec<_> = report
        .configuration
        .iter()
        .filter(|row| matches(row, severity, query))
        .collect();
    reply["configuration_total"] = report.configuration.len().into();
    reply["configuration_matching"] = rows.len().into();
    reply["configuration"] = json!([]);
    reply["configuration_next_offset"] = Value::Null;
    let mut returned = 0;
    for (index, row) in rows.iter().enumerate().skip(offset).take(limit) {
        reply["configuration"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(row).expect("configuration finding serializes"));
        if serde_json::to_vec(reply).expect("plain JSON").len()
            > crate::mcp::tools::MAX_RESPONSE_BYTES / 4 * 3
        {
            reply["configuration"].as_array_mut().unwrap().pop();
            if returned > 0 {
                break;
            }
            // Same placeholder shape as oversized advisory findings; no row content.
            reply["configuration"].as_array_mut().unwrap().push(json!({
                "index":index,"omitted":true,"reason":"finding_exceeds_response_limit",
                "hint":"Run svelo security <path> for the complete configuration finding."
            }));
        }
        returned += 1;
    }
    let next = offset.saturating_add(returned);
    if next < rows.len() {
        reply["configuration_next_offset"] = next.into();
        reply["truncated"] = true.into();
    }
}
