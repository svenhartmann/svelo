//! Leaf JSON wire-compaction helpers for compact MCP responses.
//!
//! Depends only on `std` and `serde_json` so it stays free of internal cycles.

use serde_json::{Value, json};

const COMPACT_CONTEXT_LIMITATIONS: &str =
    "Static graph & config evidence; intent is organization-supplied.";

/// Compact envelope noise, nulls, default flags, unrounded floats and raw whitespace.
pub(crate) fn compact_value(value: &mut Value) {
    let keep_budget = value.get("truncated").and_then(Value::as_bool) == Some(true);
    compact_node(value, None, keep_budget);
}

fn compact_node(value: &mut Value, key: Option<&str>, keep_budget: bool) {
    match value {
        Value::Object(map) => {
            map.retain(|k, v| !should_drop_entry(k, v, keep_budget));
            for (k, v) in map.iter_mut() {
                compact_node(v, Some(k), keep_budget);
            }
        }
        Value::Array(items) => {
            for item in items {
                compact_node(item, None, keep_budget);
            }
        }
        Value::Number(_) => round_float(value),
        Value::String(text) if key == Some("raw") => {
            let trimmed = text.trim();
            if trimmed.len() != text.len() {
                *text = trimmed.to_string();
            }
        }
        _ => {}
    }
}

fn should_drop_entry(key: &str, value: &Value, keep_budget: bool) -> bool {
    if value.is_null() {
        return true;
    }
    match key {
        "record_scope" => true,
        "budget" => !keep_budget,
        "omissions" | "omitted_metadata" | "omitted_sections" | "omitted_arrays" => {
            value.as_array().is_some_and(Vec::is_empty)
        }
        "metadata_truncated" | "truncated" | "accepted_by_baseline" => {
            value.as_bool() == Some(false)
        }
        "omitted_oversized" | "edge_count" => value.as_u64() == Some(0),
        _ => false,
    }
}

fn round_float(value: &mut Value) {
    let Some(v) = value.as_f64() else {
        return;
    };
    if !v.is_finite() || value.is_i64() || value.is_u64() {
        return;
    }
    let rounded = (v * 1000.0).round() / 1000.0;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    if normalized != v
        && let Some(num) = serde_json::Number::from_f64(normalized)
    {
        *value = Value::Number(num);
    }
}

fn matches_file_suffix(candidate: &str, target: &str) -> bool {
    target
        .strip_suffix(candidate)
        .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('/'))
}

fn trim_raw_field(obj: &mut serde_json::Map<String, Value>) {
    if let Some(Value::String(raw)) = obj.get_mut("raw") {
        let trimmed = raw.trim();
        if trimmed.len() != raw.len() {
            *raw = trimmed.to_string();
        }
    }
}

/// Strip redundant self-referential fields from a `change_context` item.
pub(crate) fn compact_change_item(item: &mut Value) {
    let item_file = item.get("file").and_then(Value::as_str).map(str::to_owned);
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    if let (Some(file), Some(node)) = (
        item_file.as_deref(),
        obj.get("node").and_then(Value::as_str),
    ) && matches_file_suffix(node, file)
    {
        obj.remove("node");
    }
    if obj.get("depth").and_then(Value::as_u64) == Some(0) {
        obj.remove("depth");
    }
    if obj
        .get("path")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        obj.remove("path");
    }
    if let Some(Value::Array(hops)) = obj.get_mut("path") {
        for hop in hops {
            compact_hop(hop, item_file.as_deref());
        }
    }
}

fn compact_hop(hop: &mut Value, item_file: Option<&str>) {
    let Some(obj) = hop.as_object_mut() else {
        return;
    };
    if let (Some(file), Some(from)) = (item_file, obj.get("from").and_then(Value::as_str))
        && matches_file_suffix(from, file)
    {
        obj.remove("from");
    }
    if obj.get("evidence_count_exact").and_then(Value::as_bool) == Some(true) {
        obj.remove("evidence_count_exact");
    }
    let Some(Value::Array(evidence)) = obj.get_mut("evidence") else {
        return;
    };
    let ev_len = evidence.len();
    for ev in evidence {
        compact_evidence(ev, item_file);
    }
    if obj.get("evidence_total").and_then(Value::as_u64) == Some(ev_len as u64) {
        obj.remove("evidence_total");
    }
}

fn compact_evidence(ev: &mut Value, item_file: Option<&str>) {
    let ev_file = ev.get("file").and_then(Value::as_str).map(str::to_owned);
    let Some(obj) = ev.as_object_mut() else {
        return;
    };
    if let (Some(file), Some(ref_file)) = (
        ev_file.as_deref(),
        obj.get("reference_file").and_then(Value::as_str),
    ) && matches_file_suffix(ref_file, file)
    {
        obj.remove("reference_file");
    }
    if let (Some(parent), Some(file)) = (item_file, ev_file.as_deref())
        && matches_file_suffix(file, parent)
    {
        obj.remove("file");
    }
    trim_raw_field(obj);
}

/// Drop default-valued metadata from an `architecture_atlas` row.
pub(crate) fn compact_atlas_row(row: &mut Value) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    if obj.get("cyclic").and_then(Value::as_bool) == Some(false) {
        obj.remove("cyclic");
    }
    for key in ["external_incoming", "external_outgoing", "symbolic_files"] {
        if obj.get(key).and_then(Value::as_u64) == Some(0) {
            obj.remove(key);
        }
    }
    if obj.get("node_kind").and_then(Value::as_str) == Some("module") {
        obj.remove("node_kind");
    }
}

fn is_empty_array_field(obj: &serde_json::Map<String, Value>, key: &str) -> bool {
    obj.get(key)
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
}

fn compact_rules(rules: &mut Value) {
    let Some(obj) = rules.as_object_mut() else {
        return;
    };
    for key in ["max_acd", "max_instability_core"] {
        if obj.get(key).and_then(Value::as_f64) == Some(0.0) {
            obj.remove(key);
        }
    }
    if is_empty_array_field(obj, "cypher") {
        obj.remove("cypher");
    }
}

/// Compact `architecture_context` JSON before 4 KiB budget truncation runs.
pub(crate) fn compact_architecture_context(doc: &mut Value) {
    if let Some(obj) = doc.as_object_mut() {
        let empty_intent = obj
            .get("intent")
            .and_then(Value::as_object)
            .is_some_and(|i| {
                is_empty_array_field(i, "goals")
                    && is_empty_array_field(i, "constraints")
                    && is_empty_array_field(i, "decisions")
            });
        if empty_intent {
            obj.insert("intent".into(), json!({"declared": false}));
            obj.remove("questions");
        }
        if is_empty_array_field(obj, "goal_assessment") {
            obj.remove("goal_assessment");
        }
        obj.insert("limitations".into(), json!(COMPACT_CONTEXT_LIMITATIONS));
    }
    if let Some(obs) = doc.get_mut("observed").and_then(Value::as_object_mut) {
        for key in ["goal_assessment", "ownership_rules", "findings"] {
            if is_empty_array_field(obs, key) {
                obs.remove(key);
            }
        }
        if let Some(rules) = obs.get_mut("rules") {
            compact_rules(rules);
        }
    }
    compact_value(doc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_value_drops_noise_rounds_floats_and_keeps_domain_arrays() {
        let mut doc = json!({
            "truncated": false,
            "metadata_truncated": false,
            "accepted_by_baseline": false,
            "record_scope": "boilerplate",
            "omissions": [],
            "omitted_metadata": [],
            "omitted_sections": [],
            "omitted_arrays": [],
            "omitted_oversized": 0,
            "edge_count": 0,
            "next_offset": null,
            "budget": {"max_bytes": 4096, "used_bytes": 100},
            "acd": 5.8076923076923075,
            "neg_zero": -0.0001,
            "items": [],
            "findings": [],
            "unmeasured_dimensions": [],
            "attributed_shared_libraries": [],
            "target_invariants": {},
            "raw": "  import a from 'b';  "
        });
        compact_value(&mut doc);
        for dropped in [
            "truncated",
            "metadata_truncated",
            "accepted_by_baseline",
            "record_scope",
            "omissions",
            "omitted_metadata",
            "omitted_sections",
            "omitted_arrays",
            "omitted_oversized",
            "edge_count",
            "next_offset",
            "budget",
        ] {
            assert!(doc.get(dropped).is_none(), "expected `{dropped}` removed");
        }
        assert_eq!(doc["acd"], 5.808);
        assert_eq!(doc["neg_zero"], 0.0);
        assert_eq!(doc["raw"], "import a from 'b';");
        for kept in [
            "items",
            "findings",
            "unmeasured_dimensions",
            "attributed_shared_libraries",
            "target_invariants",
        ] {
            assert!(doc.get(kept).is_some(), "domain key `{kept}` must stay");
        }
        let mut trunc =
            json!({"truncated": true, "budget": {"max_bytes": 4096, "used_bytes": 4090}});
        compact_value(&mut trunc);
        assert!(trunc.get("budget").is_some());
    }

    #[test]
    fn compact_change_item_and_atlas_row_strip_redundancy() {
        let mut item = json!({
            "file": "crates/foo/src/a.rs",
            "node": "foo/src/a.rs",
            "depth": 0,
            "path": [{
                "from": "foo/src/a.rs",
                "to": "foo/src/b.rs",
                "evidence_count_exact": true,
                "evidence_total": 1,
                "evidence": [{
                    "file": "crates/foo/src/a.rs",
                    "reference_file": "crates/foo/src/a.rs",
                    "line": 3,
                    "raw": "  use crate::b;  "
                }]
            }]
        });
        compact_change_item(&mut item);
        assert!(item.get("node").is_none());
        assert!(item.get("depth").is_none());
        let hop = &item["path"][0];
        assert!(hop.get("from").is_none());
        assert!(hop.get("evidence_count_exact").is_none());
        assert!(hop.get("evidence_total").is_none());
        assert!(hop["evidence"][0].get("file").is_none());
        assert!(hop["evidence"][0].get("reference_file").is_none());
        assert_eq!(hop["evidence"][0]["raw"], "use crate::b;");

        let mut row = json!({
            "name": "core",
            "node_kind": "module",
            "cyclic": false,
            "external_incoming": 0,
            "external_outgoing": 2,
            "symbolic_files": 0
        });
        compact_atlas_row(&mut row);
        assert!(row.get("node_kind").is_none());
        assert!(row.get("cyclic").is_none());
        assert!(row.get("external_incoming").is_none());
        assert!(row.get("symbolic_files").is_none());
        assert_eq!(row["external_outgoing"], 2);
    }

    #[test]
    fn matches_file_suffix_respects_path_boundaries() {
        assert!(!matches_file_suffix(
            "foo/src/a.rs",
            "crates/my-foo/src/a.rs"
        ));
        assert!(matches_file_suffix("foo/src/a.rs", "crates/foo/src/a.rs"));
        assert!(matches_file_suffix("foo/src/a.rs", "foo/src/a.rs"));

        let mut non_boundary = json!({
            "file": "crates/my-foo/src/a.rs",
            "node": "foo/src/a.rs",
            "path": [{
                "from": "foo/src/a.rs",
                "to": "crates/bar/src/b.rs",
                "evidence": [
                    {
                        "file": "foo/src/a.rs",
                        "line": 1,
                        "raw": "use crate::b;"
                    },
                    {
                        "file": "crates/my-foo/src/a.rs",
                        "reference_file": "foo/src/a.rs",
                        "line": 2,
                        "raw": "use crate::b;"
                    }
                ]
            }]
        });
        compact_change_item(&mut non_boundary);
        assert_eq!(non_boundary["node"], "foo/src/a.rs");
        assert_eq!(non_boundary["path"][0]["from"], "foo/src/a.rs");
        assert_eq!(
            non_boundary["path"][0]["evidence"][0]["file"],
            "foo/src/a.rs"
        );
        assert_eq!(
            non_boundary["path"][0]["evidence"][1]["reference_file"],
            "foo/src/a.rs"
        );

        let mut boundary = json!({
            "file": "crates/foo/src/a.rs",
            "node": "foo/src/a.rs",
            "path": [{
                "from": "foo/src/a.rs",
                "to": "crates/bar/src/b.rs",
                "evidence": [
                    {
                        "file": "foo/src/a.rs",
                        "line": 1,
                        "raw": "use crate::b;"
                    },
                    {
                        "file": "crates/foo/src/a.rs",
                        "reference_file": "foo/src/a.rs",
                        "line": 2,
                        "raw": "use crate::b;"
                    }
                ]
            }]
        });
        compact_change_item(&mut boundary);
        assert!(boundary.get("node").is_none());
        assert!(boundary["path"][0].get("from").is_none());
        assert!(boundary["path"][0]["evidence"][0].get("file").is_none());
        assert!(
            boundary["path"][0]["evidence"][1]
                .get("reference_file")
                .is_none()
        );
    }

    #[test]
    fn compact_architecture_context_collapses_empty_intent_and_disabled_rules() {
        let mut doc = json!({
            "intent": {"goals": [], "constraints": [], "decisions": []},
            "questions": ["q1", "q2"],
            "goal_assessment": [],
            "observed": {
                "ownership_rules": [],
                "findings": [],
                "findings_total": 3,
                "rules": {"max_acd": 0.0, "max_instability_core": 0.0, "cypher": [], "deny_cycles": "module"}
            },
            "limitations": ["long 1", "long 2"]
        });
        compact_architecture_context(&mut doc);
        assert_eq!(doc["intent"], json!({"declared": false}));
        assert!(doc.get("questions").is_none());
        assert!(doc.get("goal_assessment").is_none());
        assert!(doc["observed"].get("ownership_rules").is_none());
        assert!(doc["observed"].get("findings").is_none());
        assert_eq!(doc["observed"]["findings_total"], 3);
        assert!(doc["observed"]["rules"].get("max_acd").is_none());
        assert!(
            doc["observed"]["rules"]
                .get("max_instability_core")
                .is_none()
        );
        assert!(doc["observed"]["rules"].get("cypher").is_none());
        assert_eq!(doc["observed"]["rules"]["deny_cycles"], "module");
        assert_eq!(doc["limitations"], COMPACT_CONTEXT_LIMITATIONS);
    }
}
