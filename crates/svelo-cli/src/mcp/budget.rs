//! Hard JSON response-size budget enforcement for MCP tool replies.

use serde_json::{Value, json};

fn size_of(value: &Value) -> usize {
    serde_json::to_string(value)
        .expect("JSON values always serialize")
        .len()
}

/// Shrink `doc` in place so its compact JSON serialization fits within `max_bytes`.
pub(crate) fn enforce(doc: &mut Value, max_bytes: usize) {
    if size_of(doc) <= max_bytes {
        return;
    }
    if let Value::Object(map) = doc {
        map.insert("truncated".to_string(), json!(true));
    }
    if let Value::Array(items) = doc {
        shrink_array_root(items, max_bytes);
        return;
    }
    shrink_object_arrays(doc, max_bytes);
    if size_of(doc) > max_bytes {
        shrink_largest_string(doc, max_bytes);
    }
}

fn shrink_array_root(items: &mut Vec<Value>, max_bytes: usize) {
    let full = std::mem::take(items);
    let (mut lo, mut hi) = (0usize, full.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if size_of(&Value::Array(full[..mid].to_vec())) <= max_bytes {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    *items = full[..lo].to_vec();
}

fn shrink_object_arrays(doc: &mut Value, max_bytes: usize) {
    if matches!(doc.get("rows"), Some(Value::Array(a)) if !a.is_empty()) {
        shrink_object_array(doc, "rows", max_bytes, 0);
    }
    for min_len in [1usize, 0usize] {
        while size_of(doc) > max_bytes {
            let Some(key) = next_array_key(doc, min_len) else {
                break;
            };
            shrink_object_array(doc, &key, max_bytes, min_len);
        }
    }
}

fn next_array_key(doc: &Value, min_len: usize) -> Option<String> {
    let Value::Object(map) = doc else {
        return None;
    };
    let has_longer = |k: &str| matches!(map.get(k), Some(Value::Array(a)) if a.len() > min_len);
    if min_len == 0 && has_longer("limitations") {
        return Some("limitations".to_string());
    }
    let defer_new = has_longer("new_findings") && has_longer("resolved_findings");
    let non_column = map
        .iter()
        .filter(|(k, v)| {
            *k != "columns"
                && !(defer_new && *k == "new_findings")
                && matches!(v, Value::Array(a) if a.len() > min_len)
        })
        .max_by_key(|(_, v)| size_of(v))
        .map(|(k, _)| k.clone());
    non_column.or_else(|| (min_len == 0 && has_longer("columns")).then(|| "columns".to_string()))
}

fn shrink_object_array(doc: &mut Value, key: &str, max_bytes: usize, min_len: usize) {
    let full: Vec<Value> = match doc {
        Value::Object(map) => map
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default(),
        _ => return,
    };
    let (mut lo, mut hi) = (min_len.min(full.len()), full.len().saturating_sub(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if let Value::Object(map) = doc
            && let Some(slot) = map.get_mut(key)
        {
            *slot = Value::Array(full[..mid].to_vec());
        }
        if size_of(doc) <= max_bytes {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if let Value::Object(map) = doc
        && let Some(slot) = map.get_mut(key)
    {
        *slot = Value::Array(full[..lo].to_vec());
    }
}

fn shrink_largest_string(doc: &mut Value, max_bytes: usize) {
    for _ in 0..8 {
        if size_of(doc) <= max_bytes {
            return;
        }
        let Some((outer, inner)) = find_largest_string_path(doc) else {
            return;
        };
        let orig = extract_string_clone(doc, &outer, inner.as_deref());
        let (mut lo, mut hi) = (0usize, orig.len());
        while lo < hi {
            let mut mid = (lo + hi).div_ceil(2);
            while mid > lo && !orig.is_char_boundary(mid) {
                mid -= 1;
            }
            if mid == lo {
                break;
            }
            set_string(doc, &outer, inner.as_deref(), format!("{}…", &orig[..mid]));
            if size_of(doc) <= max_bytes {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        set_string(doc, &outer, inner.as_deref(), format!("{}…", &orig[..lo]));
    }
}

fn find_largest_string_path(doc: &Value) -> Option<(String, Option<String>)> {
    let Value::Object(map) = doc else {
        return None;
    };
    let mut best: Option<(usize, String, Option<String>)> = None;
    for (k, v) in map {
        if let Value::String(s) = v
            && s.len() > 32
            && best.as_ref().is_none_or(|b| s.len() > b.0)
        {
            best = Some((s.len(), k.clone(), None));
        } else if let Value::Object(sub) = v {
            for (sk, sv) in sub {
                if let Value::String(s) = sv
                    && s.len() > 32
                    && best.as_ref().is_none_or(|b| s.len() > b.0)
                {
                    best = Some((s.len(), k.clone(), Some(sk.clone())));
                }
            }
        }
    }
    best.map(|(_, k, sk)| (k, sk))
}

fn extract_string_clone(doc: &Value, outer: &str, inner: Option<&str>) -> String {
    match (doc.get(outer), inner) {
        (Some(Value::String(s)), None) => s.clone(),
        (Some(Value::Object(sub)), Some(sk)) => sub
            .get(sk)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

fn set_string(doc: &mut Value, outer: &str, inner: Option<&str>, val: String) {
    match (doc.get_mut(outer), inner) {
        (Some(slot @ Value::String(_)), None) => *slot = Value::String(val),
        (Some(Value::Object(sub)), Some(sk)) => {
            if let Some(slot @ Value::String(_)) = sub.get_mut(sk) {
                *slot = Value::String(val);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(id: &str, nodes: &[&str], pad: usize) -> Value {
        json!({
            "id": id,
            "kind": "cycle",
            "nodes": nodes,
            "reason": "x".repeat(pad),
        })
    }

    #[test]
    fn compare_like_response_keeps_new_and_resolved_findings_non_empty() {
        let mut doc = json!({
            "base_ref": "HEAD",
            "limitations": [
                "a".repeat(180),
                "b".repeat(180),
                "c".repeat(180),
                "d".repeat(180),
            ],
            "new_findings": [
                finding("file-scc-1", &["A.ts", "B.ts", "entry/index.ts"], 950),
                finding("metric-max-scc-size-scc-1", &["A.ts", "B.ts", "entry/index.ts"], 180),
                finding("scc-1", &["A.ts", "B.ts", "entry/index.ts"], 950),
            ],
            "resolved_findings": [
                finding("file-scc-1", &["A.ts", "B.ts"], 850),
                finding("metric-max-scc-size-scc-1", &["A.ts", "B.ts"], 150),
                finding("scc-1", &["A.ts", "B.ts"], 850),
            ],
        });
        assert!(size_of(&doc) > 4096, "fixture must exceed 4 KiB budget");
        enforce(&mut doc, 4096);
        assert!(size_of(&doc) <= 4096, "size={}", size_of(&doc));
        assert_eq!(doc["truncated"], json!(true));
        let new_f = doc["new_findings"].as_array().unwrap();
        let res_f = doc["resolved_findings"].as_array().unwrap();
        assert!(!new_f.is_empty(), "new_findings must not be starved: {doc}");
        assert!(
            !res_f.is_empty(),
            "resolved_findings must not be starved: {doc}"
        );
        assert!(
            new_f.len() >= res_f.len(),
            "regressions (new_findings) should be prioritized over resolved_findings: {doc}"
        );
    }

    #[test]
    fn extreme_compare_keeps_new_finding_over_limitations_and_resolved() {
        let mut doc = json!({
            "limitations": ["l".repeat(300)],
            "new_findings": [finding("new-1", &["A.ts", "B.ts"], 2200)],
            "resolved_findings": [finding("res-1", &["A.ts", "B.ts"], 1800)],
        });
        enforce(&mut doc, 4096);
        assert!(size_of(&doc) <= 4096, "size={}", size_of(&doc));
        assert_eq!(doc["truncated"], json!(true));
        assert_eq!(doc["new_findings"].as_array().unwrap().len(), 1);
        assert!(doc["resolved_findings"].as_array().unwrap().is_empty());
        assert!(doc["limitations"].as_array().unwrap().is_empty());
    }
}
