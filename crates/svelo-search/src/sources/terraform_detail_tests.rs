//! Unit tests for `terraform_detail`: index mappings, settings flattening, analysis, and gaps.
use super::terraform_detail::{Json, fields, flatten, read, read_template, template_declared};
use super::terraform_scope::Scope;
use hcl_edit::parser;
use hcl_edit::structure::Body;
use std::path::Path;
use svelo_core::{SearchIndexDetail, ServiceTopology};
use svelo_flow_common::support::Discovery;

fn parse_body(hcl: &str) -> Body {
    parser::parse_body(hcl).expect("valid HCL body")
}

fn with_index_scope<R>(hcl: &str, f: impl FnOnce(&Body, &Scope) -> R) -> R {
    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::write(tmp.path().join("main.tf"), hcl).expect("write tf");
    let mut report = ServiceTopology::default();
    let discovery = Discovery::new(tmp.path(), &mut report).expect("discovery");
    let read_file = |_: &Path, p: &Path| std::fs::read_to_string(p).ok();
    let mut out = None;
    let mut f = Some(f);
    svelo_terraform::module::walk(
        tmp.path(),
        &discovery,
        &mut report,
        &read_file,
        &mut |_rep, _scope, resources| {
            if let Some(r) = resources.iter().find(|r| r.name == "idx")
                && let Some(cb) = f.take()
            {
                let scope = Scope::of(r, tmp.path(), &read_file);
                out = Some(cb(&r.block.body, &scope));
            }
        },
    );
    out.expect("resource idx found")
}

// SPEC: R7
#[test]
fn fields_recurses_properties_subfields_and_defaults_missing_type() {
    let props = Json::Obj(vec![(
        "user".into(),
        Json::Obj(vec![(
            "properties".into(),
            Json::Obj(vec![(
                "name".into(),
                Json::Obj(vec![
                    ("type".into(), Json::Str("text".into())),
                    ("analyzer".into(), Json::Str("de_std".into())),
                    ("search_analyzer".into(), Json::Str("de_search".into())),
                    (
                        "fields".into(),
                        Json::Obj(vec![(
                            "raw".into(),
                            Json::Obj(vec![
                                ("type".into(), Json::Str("keyword".into())),
                                ("normalizer".into(), Json::Str("lower".into())),
                            ]),
                        )]),
                    ),
                ]),
            )]),
        )]),
    )]);
    let mut out = vec![];
    fields(&Json::Null, "", &mut out);
    assert!(out.is_empty());

    fields(&props, "", &mut out);
    assert_eq!(out.len(), 3);
    assert_eq!(
        (out[0].path.as_str(), out[0].kind.as_str()),
        ("user", "object")
    );
    assert_eq!(
        (
            out[1].path.as_str(),
            out[1].kind.as_str(),
            out[1].analyzer.as_deref(),
            out[1].search_analyzer.as_deref(),
        ),
        ("user.name", "text", Some("de_std"), Some("de_search"))
    );
    assert_eq!(
        (
            out[2].path.as_str(),
            out[2].kind.as_str(),
            out[2].normalizer.as_deref(),
        ),
        ("user.name.raw", "keyword", Some("lower"))
    );
}

// SPEC: R7
#[test]
fn fields_extracts_vector_and_non_vector_params() {
    let props = Json::Obj(vec![
        (
            "emb".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("dense_vector".into())),
                ("dims".into(), Json::Num("384".into())),
                ("similarity".into(), Json::Str("cosine".into())),
                (
                    "index_options".into(),
                    Json::Obj(vec![
                        ("m".into(), Json::Num("16".into())),
                        ("ef_construction".into(), Json::Num("100".into())),
                    ]),
                ),
                ("analyzer".into(), Json::Str("ignored_in_params".into())),
            ]),
        ),
        (
            "body".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("text".into())),
                ("copy_to".into(), Json::Str("all_text".into())),
                ("path".into(), Json::Str("dropped_for_non_alias".into())),
            ]),
        ),
        (
            "legacy_title".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("alias".into())),
                ("path".into(), Json::Str("body".into())),
            ]),
        ),
        (
            "rel".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("join".into())),
                (
                    "relations".into(),
                    Json::Obj(vec![("parent".into(), Json::Str("child".into()))]),
                ),
            ]),
        ),
    ]);
    let mut out = vec![];
    fields(&props, "", &mut out);
    assert_eq!(out[0].params.get("dims").map(String::as_str), Some("384"));
    assert_eq!(
        out[0].params.get("similarity").map(String::as_str),
        Some("cosine")
    );
    assert_eq!(
        out[0].params.get("index_options").map(String::as_str),
        Some(r#"{"ef_construction":100,"m":16}"#)
    );
    assert!(!out[0].params.contains_key("analyzer"));
    assert_eq!(
        out[1].params.get("copy_to").map(String::as_str),
        Some("all_text")
    );
    assert!(!out[1].params.contains_key("path"));
    assert_eq!(out[2].params.get("path").map(String::as_str), Some("body"));
    assert_eq!(
        out[3].params.get("relations").map(String::as_str),
        Some(r#"{"parent":"child"}"#)
    );
}

// SPEC: R7
#[test]
fn flatten_strips_index_prefix_drops_nulls_and_extracts_analysis() {
    let settings = vec![(
        "index".into(),
        Json::Obj(vec![
            ("number_of_shards".into(), Json::Num("3".into())),
            ("refresh_interval".into(), Json::Str("5s".into())),
            ("empty_val".into(), Json::Null),
            (
                "routing".into(),
                Json::Obj(vec![(
                    "allocation".into(),
                    Json::Obj(vec![("enable".into(), Json::Str("all".into()))]),
                )]),
            ),
            (
                "analysis".into(),
                Json::Obj(vec![
                    (
                        "analyzer".into(),
                        Json::Obj(vec![(
                            "my_de".into(),
                            Json::Obj(vec![("type".into(), Json::Str("german".into()))]),
                        )]),
                    ),
                    ("bad_kind".into(), Json::Str("ignored".into())),
                ]),
            ),
        ]),
    )];
    let mut detail = SearchIndexDetail::default();
    flatten("", &settings, &mut detail);

    assert_eq!(
        detail.settings.get("number_of_shards").map(String::as_str),
        Some("3")
    );
    assert_eq!(
        detail.settings.get("refresh_interval").map(String::as_str),
        Some("5s")
    );
    assert_eq!(
        detail
            .settings
            .get("routing.allocation.enable")
            .map(String::as_str),
        Some("all")
    );
    assert!(!detail.settings.contains_key("empty_val"));
    assert_eq!(detail.analysis.len(), 1);
    assert_eq!(detail.analysis[0].kind, "analyzer");
    assert_eq!(detail.analysis[0].name, "my_de");
    assert_eq!(detail.analysis[0].definition, r#"{"type":"german"}"#);
}

// SPEC: R7
#[test]
fn template_declared_reads_priority_data_stream_and_nested_lifecycle() {
    let empty = parse_body(r#"name = "plain""#);
    let mut detail = None;
    template_declared(&empty, &mut detail);
    assert!(detail.is_none());

    let full = parse_body(
        r#"
priority = 200
data_stream {}
template {
  lifecycle {
    data_retention = "30d"
  }
}
"#,
    );
    template_declared(&full, &mut detail);
    let d = detail.expect("declared populated");
    assert_eq!(d.declared.get("priority").map(String::as_str), Some("200"));
    assert_eq!(
        d.declared.get("data_stream").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        d.declared.get("lifecycle").map(String::as_str),
        Some("true")
    );
}

// SPEC: R7
#[test]
fn read_template_parses_mappings_settings_dynamic_source_and_runtime() {
    let body = parse_body(
        r#"
mappings = jsonencode({
  dynamic = "strict"
  _source = { enabled = false }
  dynamic_templates = [{ strings = { match_mapping_type = "string" } }]
  properties = {
    id = { type = "keyword" }
  }
  runtime = {
    day = {
      type = "keyword"
      script = { source = "emit('mon')" }
    }
    raw_script = {
      script = "emit(1)"
    }
  }
})
settings = jsonencode({
  index = { number_of_replicas = 2 }
})
"#,
    );
    let (detail, missed) = read_template(&body);
    assert!(missed.is_empty());
    let d = detail.expect("template detail");
    assert_eq!(
        d.declared.get("dynamic").map(String::as_str),
        Some("strict")
    );
    assert_eq!(
        d.declared.get("_source.enabled").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        d.declared.get("dynamic_templates").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        d.settings.get("number_of_replicas").map(String::as_str),
        Some("2")
    );
    assert_eq!(d.fields.len(), 3);
    assert_eq!(d.fields[1].path, "day");
    assert_eq!(
        d.fields[1].params.get("runtime").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        d.fields[1].params.get("script").map(String::as_str),
        Some("emit('mon')")
    );
    assert_eq!(
        (d.fields[2].path.as_str(), d.fields[2].kind.as_str()),
        ("raw_script", "runtime")
    );
    assert_eq!(
        d.fields[2].params.get("script").map(String::as_str),
        Some("emit(1)")
    );
}

// SPEC: R7
#[test]
fn read_template_handles_missing_and_non_literal_or_wrong_shape_attrs() {
    let (empty_detail, empty_missed) = read_template(&parse_body(""));
    assert!(empty_detail.is_none());
    assert!(empty_missed.is_empty());

    let bad = parse_body(
        r#"
mappings = var.dynamic_mappings
settings = jsonencode(["not", "an", "object"])
"#,
    );
    let (detail, missed) = read_template(&bad);
    assert!(detail.is_none());
    assert_eq!(missed, ["mappings", "settings"]);
}

// SPEC: R7
#[test]
fn read_extracts_index_mappings_analysis_settings_and_deletion_protection() {
    let tf = r#"
locals {
  map = jsonencode({
    dynamic = false
    properties = { title = { type = "text" } }
  })
}
resource "elasticstack_elasticsearch_index" "idx" {
  name                = "orders"
  mappings            = local.map
  number_of_shards    = 2
  refresh_interval    = "10s"
  sort_field          = ["created_at"]
  deletion_protection = true
  analysis_analyzer   = jsonencode({ custom_de = { type = "custom" } })
  analysis_filter     = jsonencode({ de_stop = { type = "stop" } })
}
"#;
    with_index_scope(tf, |body, scope| {
        let (detail, missed) = read(body, scope);
        assert!(missed.is_empty());
        let d = detail.expect("index detail");
        assert_eq!(d.fields.len(), 1);
        assert_eq!(d.fields[0].path, "title");
        assert_eq!(d.declared.get("dynamic").map(String::as_str), Some("false"));
        assert_eq!(
            d.declared.get("deletion_protection").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            d.settings.get("number_of_shards").map(String::as_str),
            Some("2")
        );
        assert_eq!(
            d.settings.get("refresh_interval").map(String::as_str),
            Some("10s")
        );
        assert_eq!(
            d.settings.get("sort_field").map(String::as_str),
            Some(r#"["created_at"]"#)
        );
        assert_eq!(d.analysis.len(), 2);
        assert_eq!(d.analysis[0].kind, "analyzer");
        assert_eq!(d.analysis[1].kind, "filter");
    });
}

// SPEC: R7
#[test]
fn read_records_missed_for_non_literal_null_or_object_attributes() {
    let tf = r#"
resource "elasticstack_elasticsearch_index" "idx" {
  name               = "broken"
  mappings           = var.map
  analysis_tokenizer = jsonencode(["not_an_object"])
  number_of_replicas = null
  refresh_interval   = { invalid = true }
  codec              = var.codec
}
"#;
    with_index_scope(tf, |body, scope| {
        let (detail, missed) = read(body, scope);
        assert!(detail.is_none());
        assert_eq!(
            missed,
            [
                "mappings",
                "analysis_tokenizer",
                "codec",
                "number_of_replicas",
                "refresh_interval"
            ]
        );
    });
}
