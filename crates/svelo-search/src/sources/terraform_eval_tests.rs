//! Unit tests for `terraform_eval` (HCL literal, `merge`/`concat`, locals, `for`, and `file()`).
use super::terraform_eval::{Json, json_attr, string, value};
use super::terraform_scope::Scope;
use hcl_edit::expr::Expression;
use hcl_edit::parser;
use std::path::Path;
use svelo_core::ServiceTopology;
use svelo_flow_common::support::Discovery;
use svelo_terraform::hcl::attr;

fn expr(src: &str) -> Expression {
    let body = parser::parse_body(&format!("x = {src}")).expect("valid HCL expression");
    attr(&body, "x").expect("x attr").clone()
}

fn with_scope<R>(
    files: &[(&str, &str)],
    resource_name: &str,
    f: impl FnOnce(&Path, &Scope) -> R,
) -> R {
    let tmp = tempfile::tempdir().expect("tempdir");
    for (rel, content) in files {
        let p = tmp.path().join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(&p, content).expect("write fixture");
    }
    let mut report = ServiceTopology::default();
    let discovery = Discovery::new(tmp.path(), &mut report).expect("discovery");
    let read = |_: &Path, p: &Path| std::fs::read_to_string(p).ok();
    let mut out = None;
    let mut f = Some(f);
    svelo_terraform::module::walk(
        tmp.path(),
        &discovery,
        &mut report,
        &read,
        &mut |_rep, _scope, resources| {
            if let Some(r) = resources.iter().find(|r| r.name == resource_name)
                && let Some(cb) = f.take()
            {
                let scope = Scope::of(r, tmp.path(), &read);
                out = Some(cb(tmp.path(), &scope));
            }
        },
    );
    out.expect("target resource found in walked module")
}

// SPEC: R7
#[test]
fn json_helpers_compact_sorted_get_and_str() {
    let raw = Json::Obj(vec![
        (
            "z".into(),
            Json::Arr(vec![
                Json::Obj(vec![
                    ("b".into(), Json::Num("2".into())),
                    ("a".into(), Json::Bool(true)),
                ]),
                Json::Null,
            ]),
        ),
        ("a".into(), Json::Str("hi \"there\"\n".into())),
    ]);
    assert_eq!(
        raw.compact(),
        r#"{"z":[{"b":2,"a":true},null],"a":"hi \"there\"\n"}"#
    );
    assert_eq!(raw.str("a").as_deref(), Some("hi \"there\"\n"));
    assert_eq!(raw.str("z"), None);
    assert!(raw.get("missing").is_none());
    assert!(Json::Null.get("a").is_none());

    let sorted = raw.sorted();
    assert_eq!(
        sorted.compact(),
        r#"{"a":"hi \"there\"\n","z":[{"a":true,"b":2},null]}"#
    );
}

// SPEC: R7
#[test]
fn value_evaluates_scalars_collections_templates_and_rejects_non_literals() {
    assert_eq!(value(&expr("null"), None).unwrap().compact(), "null");
    assert_eq!(value(&expr("false"), None).unwrap().compact(), "false");
    assert_eq!(value(&expr("42"), None).unwrap().compact(), "42");
    assert_eq!(value(&expr("\"ok\""), None).unwrap().compact(), "\"ok\"");
    assert_eq!(
        value(&expr("([1, \"a\", true])"), None).unwrap().compact(),
        r#"[1,"a",true]"#
    );
    assert_eq!(
        value(&expr(r#"{ ident = 1, "quoted" = "v-${2}" }"#), None)
            .unwrap()
            .compact(),
        r#"{"ident":1,"quoted":"v-2"}"#
    );
    let heredoc = "<<EOF\nhello-${\"es\"}\nEOF";
    assert_eq!(
        value(&expr(heredoc), None).unwrap().compact(),
        r#""hello-es\n""#
    );
    // Directives, non-string/number interpolations, and non-literal keys are gaps.
    assert!(value(&expr(r#""%{ if true }a%{ endif }""#), None).is_none());
    assert!(value(&expr(r#""flag=${true}""#), None).is_none());
    assert!(value(&expr("{ (var.k) = 1 }"), None).is_none());
}

// SPEC: R7
#[test]
fn value_evaluates_merge_concat_jsonencode_jsondecode_and_rejects_bad_calls() {
    let merged = value(&expr(r#"merge({ a = 1, b = 2 }, { b = 9, c = 3 })"#), None).unwrap();
    assert_eq!(merged.compact(), r#"{"a":1,"b":9,"c":3}"#);
    assert_eq!(value(&expr("merge()"), None).unwrap().compact(), "{}");

    let list = value(&expr(r#"concat([1, 2], ["x"])"#), None).unwrap();
    assert_eq!(list.compact(), r#"[1,2,"x"]"#);
    assert_eq!(value(&expr("concat()"), None).unwrap().compact(), "[]");

    let encoded = value(&expr("jsonencode({ b = 1, a = 2 })"), None).unwrap();
    assert_eq!(encoded.compact(), r#""{\"a\":2,\"b\":1}""#);
    let decoded = value(&expr(r#"jsondecode("{\"k\":[1,2]}")"#), None).unwrap();
    assert_eq!(decoded.compact(), r#"{"k":[1,2]}"#);

    assert!(value(&expr("merge([1])"), None).is_none());
    assert!(value(&expr("concat({ a = 1 })"), None).is_none());
    assert!(value(&expr("merge([{ a = 1 }]...)"), None).is_none());
    assert!(value(&expr(r#"upper("abc")"#), None).is_none());
}

// SPEC: R7
#[test]
fn value_evaluates_traversals_and_path_module() {
    let hit = value(&expr(r#"merge({ a = { b = [10, 20] } }).a["b"][1]"#), None).unwrap();
    assert_eq!(hit.compact(), "20");
    assert_eq!(
        value(&expr(r#"({ items = ["first", "second"] }).items.0"#), None)
            .unwrap()
            .compact(),
        r#""first""#
    );
    assert!(value(&expr("({ a = 1 }).missing"), None).is_none());
    assert!(value(&expr("[1, 2][5]"), None).is_none());
    assert!(value(&expr("path.module"), None).is_none());

    let root_tf = r#"resource "elasticstack_elasticsearch_index" "probe" { name = "p" }"#;
    with_scope(&[("main.tf", root_tf)], "probe", |_, scope| {
        assert_eq!(string(&expr("path.module"), scope).as_deref(), Some("."));
        assert!(value(&expr("path.root"), Some(scope)).is_none());
    });
    with_scope(&[("modules/es/main.tf", root_tf)], "probe", |_, scope| {
        assert_eq!(
            string(&expr("path.module"), scope).as_deref(),
            Some("modules/es")
        );
    });
}

// SPEC: R7
#[test]
fn value_evaluates_for_expressions_and_boolean_ops() {
    let list_for = expr(r#"[for x in [1, 2, 3, 4] : x if x != 2 && (x == 1 || !false)]"#);
    assert_eq!(value(&list_for, None).unwrap().compact(), "[1,3,4]");

    // Map iteration follows Terraform's lexical key order.
    let map_for = expr(r#"[for k, v in { b = 2, a = 1, c = 3 } : "${k}:${v}" if k != "b"]"#);
    assert_eq!(value(&map_for, None).unwrap().compact(), r#"["a:1","c:3"]"#);

    let obj_for = expr(r#"{ for i, v in ["x", "y"] : "k${i}" => v }"#);
    assert_eq!(
        value(&obj_for, None).unwrap().compact(),
        r#"{"k0":"x","k1":"y"}"#
    );

    // Grouping (`...`), duplicate keys, non-bool conditions, and non-collections are gaps.
    assert!(value(&expr(r#"{ for x in ["a", "a"] : x => 1... }"#), None).is_none());
    assert!(value(&expr(r#"{ for x in ["a", "a"] : x => 1 }"#), None).is_none());
    assert!(value(&expr(r#"[for x in [1] : x if "yes"]"#), None).is_none());
    assert!(value(&expr("[for x in 1 : x]"), None).is_none());
    assert!(value(&expr("!1"), None).is_none());
    assert!(value(&expr("1 + 2"), None).is_none());
}

// SPEC: R7
#[test]
fn value_enforces_max_for_element_budget() {
    let ten = "[0,1,2,3,4,5,6,7,8,9]";
    let ok = expr(&format!("[for a in {ten} : [for b in {ten} : b]]"));
    assert!(value(&ok, None).is_some());

    // 10 * 10 * 10 * 11 = 11_000 > MAX_FOR (10_000) must stop as None.
    let eleven = "[0,1,2,3,4,5,6,7,8,9,10]";
    let huge = expr(&format!(
        "[for a in {ten} : [for b in {ten} : [for c in {ten} : [for d in {eleven} : d]]]]"
    ));
    assert!(value(&huge, None).is_none());
}

// SPEC: R7
#[test]
fn value_resolves_locals_and_sibling_index_up_to_max_hops() {
    let tf = r#"
locals {
  l1 = "orders"
  l2 = local.l1
  l3 = local.l2
  l4 = local.l3
  l5 = local.l4
  nested = { shard = { count = 3 } }
}
resource "elasticstack_elasticsearch_index" "base" {
  name = local.l4
}
resource "elasticstack_elasticsearch_index" "probe" {
  name = elasticstack_elasticsearch_index.base.name
}
"#;
    with_scope(&[("main.tf", tf)], "probe", |_, scope| {
        // 4 hops (l4 -> l3 -> l2 -> l1) succeeds; 5 hops (l5 -> ...) hits MAX_HOPS.
        assert_eq!(string(&expr("local.l4"), scope).as_deref(), Some("orders"));
        assert!(value(&expr("local.l5"), Some(scope)).is_none());
        assert_eq!(
            value(&expr("local.nested.shard.count"), Some(scope))
                .unwrap()
                .compact(),
            "3"
        );
        assert_eq!(string(&expr("local.nested.shard.count"), scope), None);
        // Sibling index reference adds 1 hop; `base.name` points to `local.l4` (5 hops total),
        // while `local.l3` via a direct sibling succeeds.
        assert!(
            value(
                &expr("elasticstack_elasticsearch_index.base.name"),
                Some(scope)
            )
            .is_none()
        );
    });

    let tf_sibling = r#"
locals {
  l1 = "catalog"
  l2 = local.l1
  l3 = local.l2
}
resource "elasticstack_elasticsearch_index" "base" {
  name = local.l3
}
resource "elasticstack_elasticsearch_index" "probe" {
  name = "p"
}
"#;
    with_scope(&[("main.tf", tf_sibling)], "probe", |_, scope| {
        assert_eq!(
            string(&expr("elasticstack_elasticsearch_index.base.name"), scope).as_deref(),
            Some("catalog")
        );
    });
}

// SPEC: R7
#[test]
fn value_stops_on_local_cycles_and_unknown_references() {
    let tf = r#"
locals {
  a = local.b
  b = local.a
  self_loop = local.self_loop
}
resource "elasticstack_elasticsearch_index" "probe" {
  name = "p"
}
"#;
    with_scope(&[("main.tf", tf)], "probe", |_, scope| {
        assert!(value(&expr("local.a"), Some(scope)).is_none());
        assert!(value(&expr("local.self_loop"), Some(scope)).is_none());
        assert!(value(&expr("local.missing"), Some(scope)).is_none());
        assert!(value(&expr("var.env"), Some(scope)).is_none());
        assert!(value(&expr("aws_s3_bucket.logs.id"), Some(scope)).is_none());
    });
}

// SPEC: R7
#[test]
fn json_attr_reads_jsonencode_literals_and_sorts_referenced_jsonencode() {
    let direct = json_attr(&expr("jsonencode({ b = 1, a = 2 })"), None).unwrap();
    assert_eq!(direct.compact(), r#"{"b":1,"a":2}"#);

    let from_str = json_attr(&expr(r#""{\"z\":true,\"a\":[1]}""#), None).unwrap();
    assert_eq!(from_str.compact(), r#"{"z":true,"a":[1]}"#);

    let from_heredoc = json_attr(&expr("<<JSON\n{\"k\": \"v\"}\nJSON"), None).unwrap();
    assert_eq!(from_heredoc.compact(), r#"{"k":"v"}"#);

    assert!(json_attr(&expr("42"), None).is_none());
    assert!(json_attr(&expr("true"), None).is_none());
    assert!(json_attr(&expr("var.mappings"), None).is_none());

    let tf = r#"
locals {
  enc = jsonencode({ b = 1, a = 2 })
}
resource "elasticstack_elasticsearch_index" "probe" {
  name = "p"
}
"#;
    with_scope(&[("main.tf", tf)], "probe", |_, scope| {
        let via_local = json_attr(&expr("local.enc"), Some(scope)).unwrap();
        assert_eq!(via_local.compact(), r#"{"a":2,"b":1}"#);
    });
}

// SPEC: R7
#[test]
fn json_attr_and_jsondecode_read_file_below_root_and_reject_escapes() {
    let tf = r#"
resource "elasticstack_elasticsearch_index" "probe" {
  name = "p"
}
"#;
    let map_json = r#"{"properties":{"title":{"type":"text"}}}"#;
    with_scope(
        &[("es/main.tf", tf), ("es/map.json", map_json)],
        "probe",
        |_, scope| {
            let via_attr =
                json_attr(&expr(r#"file("${path.module}/map.json")"#), Some(scope)).unwrap();
            assert_eq!(
                via_attr
                    .get("properties")
                    .and_then(|p| p.get("title"))
                    .and_then(|t| t.str("type"))
                    .as_deref(),
                Some("text")
            );
            let via_decode = value(
                &expr(r#"jsondecode(file("${path.module}/map.json"))"#),
                Some(scope),
            )
            .unwrap();
            assert_eq!(via_decode.compact(), map_json);

            assert!(
                json_attr(&expr(r#"file("${path.module}/missing.json")"#), Some(scope)).is_none()
            );
            assert!(
                json_attr(
                    &expr(r#"file("${path.module}/../../etc/passwd")"#),
                    Some(scope)
                )
                .is_none()
            );
        },
    );
}
