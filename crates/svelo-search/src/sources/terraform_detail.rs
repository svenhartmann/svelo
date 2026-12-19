//! Literal mapping, settings and analysis of an `elasticstack_elasticsearch_index` (ADR 0023).
//! All or nothing per attribute: one non-literal part and the attribute is not read.
use super::terraform_eval::value;
pub(super) use super::terraform_eval::{Json, json_attr};
use super::terraform_scope::Scope;
use hcl_edit::expr::Expression;
use hcl_edit::structure::Body;
use std::collections::BTreeMap;
use svelo_core::{SearchAnalysis, SearchField, SearchIndexDetail};
use svelo_terraform::hcl::attr;

/// Scalar and set attributes of provider elasticstack v0.11.13 that are index settings:
/// the documented ones minus name, alias, mappings, deletion_protection, master_timeout,
/// timeout, wait_for_active_shards, settings_raw, elasticsearch_connection and the list
/// `sort_order`; the deprecated `settings` block is no attribute.
const SETTINGS: &[&str] = &[
    "analyze_max_token_count",
    "auto_expand_replicas",
    "blocks_metadata",
    "blocks_read",
    "blocks_read_only",
    "blocks_read_only_allow_delete",
    "blocks_write",
    "codec",
    "default_pipeline",
    "final_pipeline",
    "gc_deletes",
    "highlight_max_analyzed_offset",
    "indexing_slowlog_level",
    "indexing_slowlog_source",
    "indexing_slowlog_threshold_index_debug",
    "indexing_slowlog_threshold_index_info",
    "indexing_slowlog_threshold_index_trace",
    "indexing_slowlog_threshold_index_warn",
    "load_fixed_bitset_filters_eagerly",
    "mapping_coerce",
    "mapping_total_fields_limit",
    "max_docvalue_fields_search",
    "max_inner_result_window",
    "max_ngram_diff",
    "max_refresh_listeners",
    "max_regex_length",
    "max_rescore_window",
    "max_result_window",
    "max_script_fields",
    "max_shingle_diff",
    "max_terms_count",
    "number_of_replicas",
    "number_of_routing_shards",
    "number_of_shards",
    "query_default_field",
    "refresh_interval",
    "routing_allocation_enable",
    "routing_partition_size",
    "routing_rebalance_enable",
    "search_idle_after",
    "search_slowlog_level",
    "search_slowlog_threshold_fetch_debug",
    "search_slowlog_threshold_fetch_info",
    "search_slowlog_threshold_fetch_trace",
    "search_slowlog_threshold_fetch_warn",
    "search_slowlog_threshold_query_debug",
    "search_slowlog_threshold_query_info",
    "search_slowlog_threshold_query_trace",
    "search_slowlog_threshold_query_warn",
    "shard_check_on_startup",
    "sort_field",
    "unassigned_node_left_delayed_timeout",
];

/// Attribute and the analysis kind it defines.
const ANALYSIS: &[(&str, &str)] = &[
    ("analysis_analyzer", "analyzer"),
    ("analysis_char_filter", "char_filter"),
    ("analysis_filter", "filter"),
    ("analysis_normalizer", "normalizer"),
    ("analysis_tokenizer", "tokenizer"),
];

fn setting(e: &Expression, ctx: Option<&Scope>) -> Option<String> {
    match value(e, ctx)? {
        Json::Str(s) => Some(s),
        Json::Null | Json::Obj(_) => None,
        other => Some(other.compact()),
    }
}

/// Vector field types, from the Elasticsearch reference "Field data types"
/// (https://www.elastic.co/docs/reference/elasticsearch/mapping-reference/field-data-types)
/// plus OpenSearch `knn_vector`.
const VECTOR_TYPES: &[&str] = &[
    "dense_vector",
    "sparse_vector",
    "semantic_text",
    "rank_vectors",
    "knn_vector",
];
const NOT_PARAMS: &[&str] = &[
    "type",
    "fields",
    "properties",
    "analyzer",
    "search_analyzer",
    "normalizer",
];

fn vector_params(kind: &str, def: &Json) -> BTreeMap<String, String> {
    let Json::Obj(o) = def else {
        return Default::default();
    };
    let is_vec = VECTOR_TYPES.contains(&kind);
    let mut out = BTreeMap::new();
    for (k, v) in o {
        let keep = if is_vec {
            !NOT_PARAMS.contains(&k.as_str())
        } else {
            matches!(k.as_str(), "copy_to" | "relations") || (kind == "alias" && k == "path")
        };
        if keep {
            let val = match v {
                Json::Str(s) => s.clone(),
                other => other.clone().sorted().compact(),
            };
            out.insert(k.clone(), val);
        }
    }
    out
}

pub(super) fn fields(props: &Json, prefix: &str, out: &mut Vec<SearchField>) {
    let Json::Obj(props) = props else { return };
    for (name, def) in props {
        let path = format!("{prefix}{name}");
        let kind = def.str("type").unwrap_or_else(|| "object".into());
        out.push(SearchField {
            path: path.clone(),
            params: vector_params(&kind, def),
            kind,
            analyzer: def.str("analyzer"),
            search_analyzer: def.str("search_analyzer"),
            normalizer: def.str("normalizer"),
        });
        for sub in ["fields", "properties"] {
            if let Some(children) = def.get(sub) {
                fields(children, &format!("{path}."), out);
            }
        }
    }
}

/// Reads `mappings` into `detail.fields`; true when read.
fn mapping(
    body: &Body,
    ctx: Option<&Scope>,
    detail: &mut SearchIndexDetail,
    missed: &mut Vec<&'static str>,
) -> bool {
    let Some(e) = attr(body, "mappings") else {
        return false;
    };
    let Some(m) = json_attr(e, ctx) else {
        missed.push("mappings");
        return false;
    };
    m.get("properties")
        .iter()
        .for_each(|p| fields(p, "", &mut detail.fields));
    mapping_declared(&m, detail);
    true
}

fn mapping_declared(m: &Json, detail: &mut SearchIndexDetail) {
    if let Some(dyn_val) = m.get("dynamic") {
        let text = match dyn_val {
            Json::Bool(b) => b.to_string(),
            Json::Str(s) => s.clone(),
            _ => String::new(),
        };
        if !text.is_empty() {
            detail.declared.insert("dynamic".into(), text);
        }
    }
    if let Some(Json::Bool(b)) = m.get("_source").and_then(|s| s.get("enabled")) {
        detail
            .declared
            .insert("_source.enabled".into(), b.to_string());
    }
    if let Some(Json::Arr(dts)) = m.get("dynamic_templates")
        && !dts.is_empty()
    {
        detail
            .declared
            .insert("dynamic_templates".into(), dts.len().to_string());
    }
    if let Some(Json::Obj(rt)) = m.get("runtime") {
        runtime_fields(rt, detail);
    }
}

fn runtime_fields(rt: &[(String, Json)], detail: &mut SearchIndexDetail) {
    for (name, def) in rt {
        let kind = def.str("type").unwrap_or_else(|| "runtime".into());
        let mut params = BTreeMap::new();
        params.insert("runtime".into(), "true".into());
        if let Some(sc) = def.get("script") {
            let s = sc
                .str("source")
                .or_else(|| match sc {
                    Json::Str(t) => Some(t.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| sc.compact());
            params.insert("script".into(), s);
        }
        detail.fields.push(SearchField {
            path: name.clone(),
            kind,
            params,
            ..Default::default()
        });
    }
}

/// Template-level declaration attributes (`priority`, `data_stream`, `lifecycle`).
pub(super) fn template_declared(outer: &Body, detail: &mut Option<SearchIndexDetail>) {
    let mut extra = BTreeMap::new();
    if let Some(val) = attr(outer, "priority").and_then(|e| setting(e, None)) {
        extra.insert("priority".into(), val);
    }
    if outer.get_blocks("data_stream").next().is_some() {
        extra.insert("data_stream".into(), "true".into());
    }
    if let Some(t) = svelo_terraform::hcl::block(outer, "template")
        && t.get_blocks("lifecycle").next().is_some()
    {
        extra.insert("lifecycle".into(), "true".into());
    }
    if !extra.is_empty() {
        detail.get_or_insert_default().declared.extend(extra);
    }
}

/// Settings object of a template flattened to dotted keys without `index.`; `analysis` becomes
/// analysis entries. Arrays and numbers keep their compact JSON, nulls are dropped.
pub(super) fn flatten(prefix: &str, o: &[(String, Json)], d: &mut SearchIndexDetail) {
    for (k, v) in o {
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        let key = path.strip_prefix("index.").unwrap_or(&path);
        match (v, key) {
            (Json::Obj(kinds), "analysis") => {
                for (kind, names) in kinds {
                    let Json::Obj(names) = names else { continue };
                    d.analysis
                        .extend(names.iter().map(|(name, def)| SearchAnalysis {
                            kind: kind.clone(),
                            name: name.clone(),
                            definition: def.compact(),
                        }));
                }
            }
            (Json::Obj(inner), _) => flatten(&path, inner, d),
            (Json::Null, _) => {}
            (Json::Str(s), _) => {
                d.settings.insert(key.into(), s.clone());
            }
            (other, _) => {
                d.settings.insert(key.into(), other.compact());
            }
        }
    }
}

/// The detail of a `template { mappings, settings }` block and the attributes not read.
pub(super) fn read_template(body: &Body) -> (Option<SearchIndexDetail>, Vec<&'static str>) {
    let (mut detail, mut missed) = (SearchIndexDetail::default(), vec![]);
    let mut any = mapping(body, None, &mut detail, &mut missed);
    if let Some(e) = attr(body, "settings") {
        match json_attr(e, None) {
            Some(Json::Obj(o)) => {
                any = true;
                flatten("", &o, &mut detail);
            }
            _ => missed.push("settings"),
        }
    }
    (any.then_some(detail), missed)
}

/// The detail of an index body and the attributes that were present but not read.
pub(super) fn read(body: &Body, ctx: &Scope) -> (Option<SearchIndexDetail>, Vec<&'static str>) {
    let (mut detail, mut missed, mut any) = (SearchIndexDetail::default(), vec![], false);
    any |= mapping(body, Some(ctx), &mut detail, &mut missed);
    for (key, kind) in ANALYSIS {
        let Some(e) = attr(body, key) else { continue };
        match json_attr(e, Some(ctx)) {
            Some(Json::Obj(items)) => {
                any = true;
                detail
                    .analysis
                    .extend(items.iter().map(|(name, def)| SearchAnalysis {
                        kind: (*kind).into(),
                        name: name.clone(),
                        definition: def.compact(),
                    }));
            }
            _ => missed.push(key),
        }
    }
    for key in SETTINGS {
        let Some(e) = attr(body, key) else { continue };
        match setting(e, Some(ctx)) {
            Some(v) => {
                any = true;
                detail.settings.insert((*key).into(), v);
            }
            None => missed.push(key),
        }
    }
    if let Some(e) = attr(body, "deletion_protection")
        && let Some(v) = setting(e, Some(ctx))
    {
        any = true;
        detail.declared.insert("deletion_protection".into(), v);
    }
    (any.then_some(detail), missed)
}
