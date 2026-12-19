//! Extended JSON classifiers and detail extractors for `json.rs`:
//! Synonyms API (`synonyms_set`), OpenSearch Search Pipelines (`search_pipeline`),
//! OpenSearch ML Commons (`ml_model`, `ml_connector`), Elasticsearch Query Rules
//! (`query_rules`), and sub-pipeline / enrich / nested processor references.
use crate::synonyms;
use serde_json::{Map, Value};
use svelo_core::{SearchIndexDetail, SearchReference};

pub(super) type Kind = &'static str;

/// Extra top-level body shapes beyond core index/template/policy/pipeline/endpoint.
pub(super) fn classify_extra(o: &Map<String, Value>) -> Option<(Kind, &'static str)> {
    synonyms_shape(o)
        .or_else(|| search_pipeline_shape(o))
        .or_else(|| query_rules_shape(o))
        .or_else(|| ml_connector_shape(o))
        .or_else(|| ml_model_shape(o))
}

fn synonyms_shape(o: &Map<String, Value>) -> Option<(Kind, &'static str)> {
    let items = o.get("synonyms_set")?.as_array()?;
    let ok = !items.is_empty()
        && items.iter().all(|v| {
            v.as_object()
                .is_some_and(|m| m.get("synonyms").is_some_and(Value::is_string))
        });
    ok.then_some(("synonyms_set", "synonyms_set"))
}

/// OpenSearch Search Pipeline: `request_processors`, `response_processors`, or
/// `phase_results_processors` holding processor objects.
fn search_pipeline_shape(o: &Map<String, Value>) -> Option<(Kind, &'static str)> {
    const KEYS: [&str; 3] = [
        "request_processors",
        "response_processors",
        "phase_results_processors",
    ];
    for key in KEYS {
        let Some(arr) = o.get(key).and_then(Value::as_array) else {
            continue;
        };
        if !arr.is_empty() && arr.iter().all(Value::is_object) {
            return Some(("search_pipeline", key));
        }
    }
    None
}

/// Elasticsearch Query Ruleset: `rules` array of objects with `criteria` and `actions`.
fn query_rules_shape(o: &Map<String, Value>) -> Option<(Kind, &'static str)> {
    let rules = o.get("rules")?.as_array()?;
    let ok = !rules.is_empty()
        && rules.iter().all(|r| {
            r.as_object().is_some_and(|m| {
                m.get("criteria").is_some_and(Value::is_array)
                    && m.get("actions").is_some_and(Value::is_array)
            })
        });
    ok.then_some(("query_rules", "rules"))
}

/// OpenSearch ML Commons connector: `protocol` + `actions` array.
fn ml_connector_shape(o: &Map<String, Value>) -> Option<(Kind, &'static str)> {
    let ok = o.get("protocol").is_some_and(Value::is_string)
        && o.get("actions").is_some_and(Value::is_array)
        && o.get("name").is_some_and(Value::is_string);
    ok.then_some(("ml_connector", "protocol"))
}

/// OpenSearch ML Commons model registration: `function_name` + (`model_format` or `connector_id`).
fn ml_model_shape(o: &Map<String, Value>) -> Option<(Kind, &'static str)> {
    let has_fn = o.get("function_name").is_some_and(Value::is_string);
    let has_target = o.get("model_format").is_some_and(Value::is_string)
        || o.get("connector_id").is_some_and(Value::is_string)
        || o.get("model_config").is_some_and(Value::is_object);
    (has_fn && has_target).then_some(("ml_model", "function_name"))
}

/// Populates detail, references, and flavor for extra kinds.
pub(super) fn build_extra(
    o: &Map<String, Value>,
    kind: Kind,
) -> (
    Option<SearchIndexDetail>,
    Vec<SearchReference>,
    &'static str,
) {
    match kind {
        "synonyms_set" => (Some(synonyms::set_detail(o)), vec![], ""),
        "search_pipeline" => {
            let (d, refs) = search_pipeline_detail(o);
            (Some(d), refs, "opensearch")
        }
        "query_rules" => (Some(query_rules_detail(o)), vec![], ""),
        "ml_connector" => (Some(ml_connector_detail(o)), vec![], "opensearch"),
        "ml_model" => {
            let (d, refs) = ml_model_detail(o);
            (Some(d), refs, "opensearch")
        }
        _ => (None, vec![], ""),
    }
}

fn search_pipeline_detail(o: &Map<String, Value>) -> (SearchIndexDetail, Vec<SearchReference>) {
    let mut d = SearchIndexDetail::default();
    let mut refs = Vec::new();
    let mut names = Vec::new();
    let keys = [
        "request_processors",
        "response_processors",
        "phase_results_processors",
    ];
    for proc_val in keys
        .iter()
        .filter_map(|k| o.get(*k).and_then(Value::as_array))
        .flatten()
    {
        let Some(m) = proc_val.as_object() else {
            continue;
        };
        for (pname, body) in m {
            names.push(pname.clone());
            search_pipeline_proc(pname, body, &mut d, &mut refs);
        }
    }
    if !names.is_empty() {
        d.settings.insert("processors".into(), names.join(", "));
    }
    (d, refs)
}

fn search_pipeline_proc(
    pname: &str,
    body: &Value,
    d: &mut SearchIndexDetail,
    refs: &mut Vec<SearchReference>,
) {
    if let Some(id) = body
        .as_object()
        .and_then(|b| b.get("default_model_id").or_else(|| b.get("model_id")))
        .and_then(Value::as_str)
    {
        refs.push(SearchReference {
            kind: "ml_model".into(),
            name: id.into(),
        });
    }
    if pname != "normalization-processor" {
        return;
    }
    if let Some(tech) = body
        .get("normalization")
        .and_then(|n| n.get("technique"))
        .and_then(Value::as_str)
    {
        d.settings.insert("normalization".into(), tech.into());
    }
    if let Some(tech) = body
        .get("combination")
        .and_then(|c| c.get("technique"))
        .and_then(Value::as_str)
    {
        d.settings.insert("combination".into(), tech.into());
    }
}

fn query_rules_detail(o: &Map<String, Value>) -> SearchIndexDetail {
    let mut d = SearchIndexDetail::default();
    if let Some(rules) = o.get("rules").and_then(Value::as_array) {
        d.settings
            .insert("rule_count".into(), rules.len().to_string());
    }
    d
}

fn ml_connector_detail(o: &Map<String, Value>) -> SearchIndexDetail {
    let mut d = SearchIndexDetail::default();
    for k in ["protocol", "version", "description"] {
        if let Some(v) = o.get(k).and_then(Value::as_str) {
            d.settings.insert(k.into(), v.into());
        }
    }
    if let Some(model) = o
        .get("parameters")
        .and_then(Value::as_object)
        .and_then(|p| p.get("model"))
        .and_then(Value::as_str)
    {
        d.settings.insert("model".into(), model.into());
    }
    d
}

fn ml_model_detail(o: &Map<String, Value>) -> (SearchIndexDetail, Vec<SearchReference>) {
    let mut d = SearchIndexDetail::default();
    let mut refs = Vec::new();
    for k in ["function_name", "model_format", "version", "connector_id"] {
        if let Some(v) = o.get(k).and_then(Value::as_str) {
            d.settings.insert(k.into(), v.into());
        }
    }
    if let Some(cid) = o.get("connector_id").and_then(Value::as_str) {
        refs.push(SearchReference {
            kind: "ml_connector".into(),
            name: cid.into(),
        });
    }
    (d, refs)
}

/// Collects references from ingest processors recursively (`foreach`, `on_failure`,
/// `inference`, `text_embedding`, `sparse_encoding`, `pipeline`, `enrich`).
pub(super) fn collect_processor_refs(processors: &[Value], out: &mut Vec<SearchReference>) {
    for p in processors {
        let Some(m) = p.as_object() else { continue };
        for (name, body) in m {
            let Some(b) = body.as_object() else { continue };
            match name.as_str() {
                "inference" => push_str_ref(b, "model_id", "inference_endpoint", out),
                "text_embedding" | "sparse_encoding" => {
                    push_str_ref(b, "model_id", "ml_model", out);
                }
                "pipeline" => push_str_ref(b, "name", "ingest_pipeline", out),
                "enrich" => push_str_ref(b, "policy_name", "enrich_policy", out),
                "foreach" => {
                    if let Some(inner) = b.get("processor") {
                        collect_processor_refs(std::slice::from_ref(inner), out);
                    }
                }
                _ => {}
            }
            if let Some(fail) = b.get("on_failure").and_then(Value::as_array) {
                collect_processor_refs(fail, out);
            }
        }
    }
}

fn push_str_ref(obj: &Map<String, Value>, key: &str, kind: &str, out: &mut Vec<SearchReference>) {
    if let Some(name) = obj
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let r = SearchReference {
            kind: kind.into(),
            name: name.into(),
        };
        if !out.contains(&r) {
            out.push(r);
        }
    }
}

/// Extracts declaration attributes (`dynamic`, `_source.enabled`, `priority`, `data_stream`,
/// `lifecycle`, `dynamic_templates`, `runtime`) from JSON mappings/templates into `detail.declared`.
pub(super) fn extract_declared(
    top: &Map<String, Value>,
    body: &Map<String, Value>,
    mappings: Option<&Value>,
    detail: &mut SearchIndexDetail,
) {
    if let Some(prio) = top.get("priority")
        && let Some(n) = prio.as_i64().or_else(|| prio.as_u64().map(|u| u as i64))
    {
        detail.declared.insert("priority".into(), n.to_string());
    }
    if top.get("data_stream").is_some_and(Value::is_object) {
        detail.declared.insert("data_stream".into(), "true".into());
    }
    if let Some(lc) = body.get("lifecycle").and_then(Value::as_object)
        && !lc.is_empty()
    {
        detail
            .declared
            .insert("lifecycle".into(), Value::Object(lc.clone()).to_string());
    }
    if let Some(m) = mappings.and_then(Value::as_object) {
        extract_mapping_declared(m, detail);
    }
}

fn extract_mapping_declared(m: &Map<String, Value>, detail: &mut SearchIndexDetail) {
    if let Some(dyn_val) = m.get("dynamic") {
        let text = match dyn_val {
            Value::Bool(b) => b.to_string(),
            Value::String(s) => s.clone(),
            _ => String::new(),
        };
        if !text.is_empty() {
            detail.declared.insert("dynamic".into(), text);
        }
    }
    if let Some(enabled) = m
        .get("_source")
        .and_then(Value::as_object)
        .and_then(|s| s.get("enabled"))
        .and_then(Value::as_bool)
    {
        detail
            .declared
            .insert("_source.enabled".into(), enabled.to_string());
    }
    if let Some(dts) = m.get("dynamic_templates").and_then(Value::as_array)
        && !dts.is_empty()
    {
        detail
            .declared
            .insert("dynamic_templates".into(), dts.len().to_string());
    }
    if let Some(rt) = m.get("runtime").and_then(Value::as_object) {
        extract_runtime_fields(rt, detail);
    }
}

fn extract_runtime_fields(rt: &Map<String, Value>, detail: &mut SearchIndexDetail) {
    for (name, def) in rt {
        let Some(obj) = def.as_object() else { continue };
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("runtime");
        let mut params = std::collections::BTreeMap::new();
        params.insert("runtime".into(), "true".into());
        if let Some(script) = obj.get("script") {
            let s = match script {
                Value::String(text) => text.clone(),
                Value::Object(so) => so
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| script.to_string()),
                _ => script.to_string(),
            };
            params.insert("script".into(), s);
        }
        detail.fields.push(svelo_core::SearchField {
            path: name.clone(),
            kind: kind.into(),
            params,
            ..Default::default()
        });
    }
}
