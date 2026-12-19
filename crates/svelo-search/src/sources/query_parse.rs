//! Semantic, vector, hybrid and neural search query analysis (`_search` bodies and
//! `search_template` sources): `retriever` (`rrf`, `linear`, `knn`, `text_similarity_reranker`,
//! `rule`), `knn`, `semantic`, `text_expansion`, `neural`, `neural_sparse`, `hybrid`,
//! `rule_query`, and `?search_pipeline=`. Plain keyword queries yield `None`.
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use svelo_core::{SearchIndexDetail, SearchReference};

const MAX_DEPTH: u8 = 16;

/// Extracted semantic/neural retrieval metadata of a search request.
pub(crate) struct QuerySummary {
    pub(crate) detail: SearchIndexDetail,
    pub(crate) references: Vec<SearchReference>,
    pub(crate) flavor: &'static str,
}

#[derive(Default)]
struct Acc {
    modes: BTreeSet<&'static str>,
    fields: BTreeSet<String>,
    refs: Vec<SearchReference>,
    opensearch: bool,
}

impl Acc {
    fn add_ref(&mut self, kind: &str, name: &str) {
        if name.is_empty() {
            return;
        }
        let r = SearchReference {
            kind: kind.into(),
            name: name.into(),
        };
        if !self.refs.contains(&r) {
            self.refs.push(r);
        }
    }
}

/// Extended HTTP routes beyond core index/template/policy/pipeline routes.
pub(crate) fn extra_route<'a>(method: &str, segs: &[&'a str]) -> Option<(&'static str, &'a str)> {
    let write = matches!(method, "PUT" | "POST");
    match segs {
        ["_synonyms", n] | ["_synonyms", n, _] if method == "PUT" => Some(("synonyms_set", n)),
        ["_data_stream", n] if method == "PUT" => Some(("data_stream", n)),
        ["_query_rules", n] if method == "PUT" => Some(("query_rules", n)),
        ["_search", "pipeline", n] if write => Some(("search_pipeline", n)),
        ["_plugins", "_ml", "models", n] | ["_plugins", "_ml", "models", n, "_deploy"] if write => {
            Some(("ml_model", n))
        }
        ["_plugins", "_ml", "connectors", n] if write => Some(("ml_connector", n)),
        _ => None,
    }
}

/// Whether the HTTP request is a `_search` endpoint.
pub(crate) fn is_search_request(method: &str, segs: &[&str]) -> bool {
    matches!(method, "GET" | "POST") && segs.last() == Some(&"_search")
}

/// Whether `url` targets an Elastic Cloud Serverless host (`*.es.<region>.<csp>.elastic.cloud`).
pub(crate) fn is_serverless_url(url: &str) -> bool {
    let rest = ["http://", "https://"]
        .iter()
        .find_map(|s| url.strip_prefix(s))
        .unwrap_or(url);
    let host = rest
        .split(['/', ':', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    host.contains(".es.") && host.ends_with(".elastic.cloud")
}

/// Resolves the artifact flavor from the classifier and URL.
pub(crate) fn effective_flavor(base: &str, url: &str) -> String {
    if base.is_empty() && is_serverless_url(url) {
        "serverless".into()
    } else {
        base.into()
    }
}

/// Whether the HTTP request is an ML Commons `_register`/`_create` special endpoint.
pub(crate) fn is_ml_create(method: &str, segs: &[&str]) -> bool {
    method == "POST"
        && matches!(
            segs,
            ["_plugins", "_ml", "models", "_register"]
                | ["_plugins", "_ml", "connectors", "_create"]
        )
}

/// Extracts `search_pipeline=<name>` from a URL's query string, if present and literal.
pub(crate) fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let query = url.split_once('?')?.1.split('#').next()?;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key && !v.is_empty()).then_some(v)
    })
}

/// Inspects a `_search` JSON body and optional `?search_pipeline=` parameter.
/// Returns `None` for ordinary non-semantic/non-vector queries.
pub(crate) fn analyze_search_body(
    body: &Value,
    search_pipeline: Option<&str>,
) -> Option<QuerySummary> {
    let mut acc = Acc::default();
    if let Some(sp) = search_pipeline {
        acc.modes.insert("search_pipeline");
        acc.opensearch = true;
        acc.add_ref("search_pipeline", sp);
    }
    if let Some(o) = body.as_object() {
        inspect_root(o, &mut acc);
    }
    if acc.modes.is_empty() {
        return None;
    }
    let mut detail = SearchIndexDetail::default();
    detail.settings.insert(
        "modes".into(),
        acc.modes.into_iter().collect::<Vec<_>>().join(", "),
    );
    if !acc.fields.is_empty() {
        detail.settings.insert(
            "fields".into(),
            acc.fields.into_iter().collect::<Vec<_>>().join(", "),
        );
    }
    if let Some(sp) = search_pipeline {
        detail.settings.insert("search_pipeline".into(), sp.into());
    }
    Some(QuerySummary {
        detail,
        references: acc.refs,
        flavor: if acc.opensearch { "opensearch" } else { "" },
    })
}

/// Lightweight keyword scan for Mustache `search_template` files (not strict JSON).
pub(crate) fn template_modes(text: &str) -> Option<String> {
    const MARKERS: [(&str, &str); 8] = [
        ("\"retriever\"", "retriever"),
        ("\"rrf\"", "rrf"),
        ("\"text_similarity_reranker\"", "reranker"),
        ("\"knn\"", "knn"),
        ("\"semantic\"", "semantic"),
        ("\"text_expansion\"", "text_expansion"),
        ("\"neural\"", "neural"),
        ("\"rule_query\"", "rule_query"),
    ];
    let found: Vec<&str> = MARKERS
        .iter()
        .filter(|(needle, _)| text.contains(needle))
        .map(|(_, label)| *label)
        .collect();
    (!found.is_empty()).then(|| found.join(", "))
}

fn inspect_root(o: &Map<String, Value>, acc: &mut Acc) {
    if let Some(knn) = o.get("knn") {
        acc.modes.insert("knn");
        collect_knn_fields(knn, acc);
    }
    if o.get("rank").and_then(|r| r.get("rrf")).is_some() {
        acc.modes.insert("rrf");
    }
    if let Some(ret) = o.get("retriever") {
        walk_retriever(ret, MAX_DEPTH, acc);
    }
    if let Some(q) = o.get("query") {
        walk_query(q, MAX_DEPTH, acc);
    }
}

fn collect_knn_fields(v: &Value, acc: &mut Acc) {
    match v {
        Value::Object(m) => {
            if let Some(f) = m.get("field").and_then(Value::as_str) {
                acc.fields.insert(f.into());
            }
        }
        Value::Array(items) => items.iter().for_each(|i| collect_knn_fields(i, acc)),
        _ => {}
    }
}

fn walk_retriever(v: &Value, depth: u8, acc: &mut Acc) {
    let Some(next) = depth.checked_sub(1) else {
        return;
    };
    let Some(o) = v.as_object() else { return };
    for (k, val) in o {
        match k.as_str() {
            "rrf" => {
                acc.modes.insert("rrf");
                walk_children(val, next, acc);
            }
            "linear" => {
                acc.modes.insert("linear");
                walk_children(val, next, acc);
            }
            "knn" => {
                acc.modes.insert("knn");
                collect_knn_fields(val, acc);
            }
            "text_similarity_reranker" => {
                acc.modes.insert("reranker");
                if let Some(id) = val.get("inference_id").and_then(Value::as_str) {
                    acc.add_ref("inference_endpoint", id);
                }
                walk_children(val, next, acc);
            }
            "rule" => {
                acc.modes.insert("query_rules");
                collect_rulesets(val, acc);
                walk_children(val, next, acc);
            }
            "standard" => {
                if let Some(q) = val.get("query") {
                    walk_query(q, next, acc);
                }
            }
            _ => walk_children(val, next, acc),
        }
    }
}

fn walk_children(v: &Value, depth: u8, acc: &mut Acc) {
    let Some(o) = v.as_object() else { return };
    if let Some(r) = o.get("retriever") {
        walk_retriever(r, depth, acc);
    }
    if let Some(rs) = o.get("retrievers").and_then(Value::as_array) {
        for item in rs {
            walk_retriever(item, depth, acc);
        }
    }
}

fn walk_query(v: &Value, depth: u8, acc: &mut Acc) {
    let Some(next) = depth.checked_sub(1) else {
        return;
    };
    match v {
        Value::Array(arr) => arr.iter().for_each(|i| walk_query(i, next, acc)),
        Value::Object(o) => {
            for (k, val) in o {
                handle_query_key(k, val, next, acc);
            }
        }
        _ => {}
    }
}

fn handle_query_key(key: &str, val: &Value, depth: u8, acc: &mut Acc) {
    match key {
        "semantic" => {
            acc.modes.insert("semantic");
            if let Some(f) = val.get("field").and_then(Value::as_str) {
                acc.fields.insert(f.into());
            }
        }
        "text_expansion" => {
            acc.modes.insert("text_expansion");
            collect_field_and_model(val, "inference_endpoint", acc);
        }
        "neural" => {
            acc.modes.insert("neural");
            acc.opensearch = true;
            collect_field_and_model(val, "ml_model", acc);
        }
        "neural_sparse" => {
            acc.modes.insert("neural_sparse");
            acc.opensearch = true;
            collect_field_and_model(val, "ml_model", acc);
        }
        "hybrid" => {
            acc.modes.insert("hybrid");
            acc.opensearch = true;
            walk_query(val, depth, acc);
        }
        "knn" => {
            acc.modes.insert("knn");
            if let Some(o) = val.as_object() {
                o.keys().for_each(|f| {
                    acc.fields.insert(f.clone());
                });
            }
        }
        "rule_query" => {
            acc.modes.insert("query_rules");
            collect_rulesets(val, acc);
            walk_query(val, depth, acc);
        }
        _ => walk_query(val, depth, acc),
    }
}

fn collect_field_and_model(val: &Value, ref_kind: &str, acc: &mut Acc) {
    let Some(o) = val.as_object() else { return };
    for (field, cfg) in o {
        acc.fields.insert(field.clone());
        if let Some(id) = cfg.get("model_id").and_then(Value::as_str) {
            acc.add_ref(ref_kind, id);
        }
    }
}

fn collect_rulesets(val: &Value, acc: &mut Acc) {
    let Some(ids) = val.get("ruleset_ids").and_then(Value::as_array) else {
        return;
    };
    for id in ids.iter().filter_map(Value::as_str) {
        acc.add_ref("query_rules", id);
    }
}
