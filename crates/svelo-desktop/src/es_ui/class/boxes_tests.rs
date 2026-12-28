//! Unit tests for Elasticsearch class-diagram box contents (`es_ui/class/boxes.rs`).
// SPEC: R7

use serde_json::{Value, json};
use svelo_engine::core::{ServiceDiagnostic, ServiceTopology};
use svelo_engine::{SearchGraph, search_graph};

use super::boxes::{
    BoxContent, ChainClass, Prefix, READ_GLYPH, Stage, Title, WRITE_GLYPH, content, mapping_unread,
    product,
};
use super::types::{Key, Switches};

fn artifact(kind: &str, name: &str, scope: &str, extra: Value) -> Value {
    let mut obj = json!({
        "kind": kind,
        "name": name,
        "address": format!("es.{name}"),
        "scope": scope,
        "patterns": [],
        "references": [],
        "evidence": [],
    });
    obj.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    obj
}

fn topology(arts: Vec<Value>, usages: Value) -> (ServiceTopology, SearchGraph) {
    let mut t = ServiceTopology::default();
    t.elasticsearch.artifacts = serde_json::from_value(json!(arts)).unwrap();
    t.elasticsearch.usages = serde_json::from_value(usages).unwrap();
    let g = search_graph(&t);
    (t, g)
}

// SPEC: R7
#[test]
fn zero_nodes_and_unknown_keys_return_empty_box() {
    let (t, g) = topology(vec![], json!([]));
    assert!(g.nodes.is_empty());
    assert_eq!(
        content(&t, &g, &Key::Node(0), &Switches::default()),
        BoxContent::default()
    );
    assert_eq!(
        content(
            &t,
            &g,
            &Key::Part {
                owner: 0,
                kind: "analyzer".into(),
                name: "a".into(),
            },
            &Switches::default(),
        ),
        BoxContent::default()
    );
}

// SPEC: R7
#[test]
fn product_identifies_opensearch_serverless_and_ignores_standard_or_ghost() {
    let (t, g) = topology(
        vec![
            artifact(
                "index",
                "os",
                "terraform:a",
                json!({"flavor": "opensearch"}),
            ),
            artifact(
                "index",
                "sv",
                "terraform:a",
                json!({"flavor": "serverless"}),
            ),
            artifact("index", "es", "terraform:a", json!({"flavor": ""})),
        ],
        json!([]),
    );
    let by_name = |name: &str| g.nodes.iter().find(|n| n.label == name).unwrap();
    assert_eq!(product(&t, by_name("os")), Some("OpenSearch"));
    assert_eq!(product(&t, by_name("sv")), Some("Serverless"));
    assert_eq!(product(&t, by_name("es")), None);

    let mut ghost = by_name("es").clone();
    ghost.declared = false;
    ghost.artifact = None;
    assert_eq!(product(&t, &ghost), None);
}

// SPEC: R7
#[test]
fn ghost_node_sets_ghost_flag_and_leaves_compartments_empty() {
    let ev = json!([{"file": "svc.rs", "pointer": "", "line": 1, "description": ""}]);
    let usages =
        json!([{"service": "api", "index": "undeclared_idx", "access": "read", "evidence": ev}]);
    let (t, g) = topology(vec![], usages);
    let idx = g
        .nodes
        .iter()
        .position(|n| n.kind == "index" && !n.declared)
        .expect("ghost index node");
    let b = content(&t, &g, &Key::Node(idx), &Switches::default());
    assert!(b.ghost);
    assert_eq!(b.stereotype, "index");
    assert_eq!(b.name, "undeclared_idx");
    assert!(b.root.is_empty());
    assert!(b.compartments.is_empty());
}

// SPEC: R7
#[test]
fn mapping_unread_distinguishes_mappings_body_gaps_and_populates_hint_row() {
    let detail = json!({"detail": {"settings": {"number_of_shards": "3"}}});
    let (mut t, _) = topology(
        vec![artifact("index", "orders", "terraform:infra", detail)],
        json!([]),
    );
    let g = search_graph(&t);
    let i = g.nodes.iter().position(|n| n.label == "orders").unwrap();
    assert!(!mapping_unread(&t, &g.nodes[i]));

    // A gap for `settings` alone does NOT flag `mapping_unread`.
    let gap_prefix = "es.orders: index mapping, settings or analysis are not literal (file(), local., var. and references are not evaluated); not read: ";
    t.diagnostics.push(ServiceDiagnostic {
        file: "main.tf".into(),
        service: None,
        message: format!("{gap_prefix}settings."),
    });
    assert!(!mapping_unread(&t, &g.nodes[i]));

    // A gap listing `body` or `mappings` flags `mapping_unread` and emits `mapping_not_read`.
    t.diagnostics.push(ServiceDiagnostic {
        file: "main.tf".into(),
        service: None,
        message: format!("{gap_prefix}settings, body."),
    });
    assert!(mapping_unread(&t, &g.nodes[i]));
    let b = content(&t, &g, &Key::Node(i), &Switches::default());
    let fields = b
        .compartments
        .iter()
        .find(|c| c.title == Title::Fields)
        .expect("fields compartment");
    assert_eq!(fields.lines.len(), 1);
    assert_eq!(fields.lines[0].text, "mapping_not_read");
}

fn twin_analysis_topology() -> (ServiceTopology, SearchGraph, usize) {
    let detail = json!({
        "detail": {
            "fields": [{"path": "body", "kind": "text", "analyzer": "custom_a"}],
            "analysis": [
                {"kind": "char_filter", "name": "cf1", "definition": r#"{"type":"mapping"}"#},
                {"kind": "tokenizer", "name": "tok1", "definition": r#"{"type":"edge_ngram"}"#},
                {"kind": "filter", "name": "f_decl", "definition": r#"{"type":"stemmer"}"#},
                {
                    "kind": "analyzer",
                    "name": "custom_a",
                    "definition": r#"{"type":"custom","char_filter":["cf1"],"tokenizer":"tok1","filter":["f_decl","lowercase","missing_f"]}"#
                },
                {
                    "kind": "analyzer",
                    "name": "std_tuned",
                    "definition": r#"{"type":"standard","max_token_length":128}"#
                }
            ]
        }
    });
    let (t, g) = topology(
        vec![
            artifact("index", "docs", "terraform:eu", detail),
            artifact("index", "docs", "terraform:us", json!({})),
        ],
        json!([]),
    );
    let eu_owner = g
        .nodes
        .iter()
        .position(|n| n.scope == "terraform:eu")
        .expect("eu docs node");
    (t, g, eu_owner)
}

// SPEC: R7
#[test]
fn part_box_disambiguates_twin_owners_and_classifies_chips() {
    let (t, g, eu_owner) = twin_analysis_topology();
    let custom_key = Key::Part {
        owner: eu_owner,
        kind: "analyzer".into(),
        name: "custom_a".into(),
    };
    let b = content(&t, &g, &custom_key, &Switches::default());
    assert_eq!(b.root, "docs · eu");
    assert_eq!(b.stereotype, "analyzer · custom");
    let chain = b
        .compartments
        .iter()
        .find(|c| c.title == Title::Chain)
        .expect("chain compartment");
    let summary: Vec<(&str, Stage, ChainClass)> = chain
        .chips
        .iter()
        .map(|c| (c.text.as_str(), c.stage, c.class))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("cf1", Stage::CharFilter, ChainClass::Declared),
            ("tok1", Stage::Tokenizer, ChainClass::Declared),
            ("f_decl", Stage::Filter, ChainClass::Declared),
            ("lowercase", Stage::Filter, ChainClass::Builtin),
            ("missing_f", Stage::Filter, ChainClass::Undeclared),
        ]
    );
    assert!(
        b.compartments.iter().all(|c| c.title != Title::Parameters),
        "custom analyzer omits Parameters compartment"
    );
}

// SPEC: R7
#[test]
fn part_box_shows_non_custom_parameters_and_empty_for_unknown_part() {
    let (t, g, eu_owner) = twin_analysis_topology();
    let std_key = Key::Part {
        owner: eu_owner,
        kind: "analyzer".into(),
        name: "std_tuned".into(),
    };
    let std_box = content(&t, &g, &std_key, &Switches::default());
    let params = std_box
        .compartments
        .iter()
        .find(|c| c.title == Title::Parameters)
        .expect("parameters compartment");
    assert_eq!(params.lines[0].text, "type = standard");
    assert!(
        params
            .lines
            .iter()
            .any(|l| l.text == "max_token_length = 128")
    );

    let unknown_key = Key::Part {
        owner: eu_owner,
        kind: "analyzer".into(),
        name: "does_not_exist".into(),
    };
    let empty_part = content(&t, &g, &unknown_key, &Switches::default());
    assert_eq!(empty_part.name, "does_not_exist");
    assert!(empty_part.compartments.is_empty());
}

// SPEC: R7
#[test]
fn service_access_glyphs_cover_write_read_and_unknown_relations() {
    let ev = json!([{"file": "a.rs", "pointer": "", "line": 1, "description": ""}]);
    let usages = json!([
        {"service": "worker", "index": "idx_w", "access": "write", "evidence": ev},
        {"service": "worker", "index": "idx_r", "access": "read", "evidence": ev},
        {"service": "worker", "index": "idx_u", "access": "unknown", "evidence": ev},
    ]);
    let (t, g) = topology(
        vec![
            artifact("index", "idx_w", "terraform:infra", json!({})),
            artifact("index", "idx_r", "terraform:infra", json!({})),
            artifact("index", "idx_u", "terraform:infra", json!({})),
        ],
        usages,
    );
    let svc = g.nodes.iter().position(|n| n.kind == "service").unwrap();
    let b = content(&t, &g, &Key::Node(svc), &Switches::default());
    let access = b
        .compartments
        .iter()
        .find(|c| c.title == Title::Access)
        .expect("access compartment");
    let texts: Vec<&str> = access.lines.iter().map(|l| l.text.as_str()).collect();
    assert!(texts.contains(&format!("{WRITE_GLYPH} idx_w").as_str()));
    assert!(texts.contains(&format!("{READ_GLYPH} idx_r").as_str()));
    assert!(texts.contains(&"? idx_u"));
}

// SPEC: R7
#[test]
fn processing_artifact_caps_settings_at_six_and_omits_empty_settings() {
    let many: serde_json::Map<String, Value> = (1..=8)
        .map(|i| (format!("k{i}"), json!(i.to_string())))
        .collect();
    let (t, g) = topology(
        vec![
            artifact(
                "search_pipeline",
                "pipe_full",
                "terraform:infra",
                json!({"detail": {"settings": many}}),
            ),
            artifact("ml_model", "model_empty", "terraform:infra", json!({})),
        ],
        json!([]),
    );
    let full_i = g.nodes.iter().position(|n| n.label == "pipe_full").unwrap();
    let full_b = content(&t, &g, &Key::Node(full_i), &Switches::default());
    let settings = full_b
        .compartments
        .iter()
        .find(|c| c.title == Title::Settings)
        .expect("settings compartment");
    assert_eq!(settings.lines.len(), 6);

    let empty_i = g
        .nodes
        .iter()
        .position(|n| n.label == "model_empty")
        .unwrap();
    let empty_b = content(&t, &g, &Key::Node(empty_i), &Switches::default());
    assert!(empty_b.compartments.is_empty());
}

// SPEC: R7
#[test]
fn content_is_deterministic_across_switches_and_field_hierarchy() {
    let detail = json!({
        "detail": {
            "fields": [
                {"path": "meta", "kind": "object"},
                {"path": "meta.title", "kind": "text", "analyzer": "a1"},
                {"path": "meta.title.raw", "kind": "keyword", "normalizer": "n1"}
            ],
            "analysis": [
                {"kind": "analyzer", "name": "a1", "definition": r#"{"type":"custom","tokenizer":"standard"}"#},
                {"kind": "normalizer", "name": "n1", "definition": r#"{"type":"custom","filter":["lowercase"]}"#}
            ]
        }
    });
    let (t, g) = topology(
        vec![artifact("index", "catalog", "terraform:shop", detail)],
        json!([]),
    );
    let i = g.nodes.iter().position(|n| n.label == "catalog").unwrap();
    let sw = Switches::default();
    let first = content(&t, &g, &Key::Node(i), &sw);
    let second = content(&t, &g, &Key::Node(i), &sw);
    assert_eq!(first, second);

    let fields = &first.compartments[0].lines;
    assert_eq!(
        fields
            .iter()
            .map(|l| (l.depth, l.prefix, l.text.as_str(), l.note.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (0, Prefix::Field, "meta", ""),
            (1, Prefix::None, "title", "{a1}"),
            (2, Prefix::Multi, "raw", "{norm n1}"),
        ]
    );

    let no_multi = Switches {
        multi_fields: false,
        ..sw
    };
    let filtered = content(&t, &g, &Key::Node(i), &no_multi);
    assert_eq!(filtered.compartments[0].lines.len(), 2);

    let collapsed = Switches {
        collapse_fields: true,
        ..sw
    };
    let summary = content(&t, &g, &Key::Node(i), &collapsed);
    assert_eq!(summary.compartments[0].lines.len(), 1);
    assert_eq!(summary.compartments[0].lines[0].summary, Some(3));
}
