//! OpenSearch `knn_vector`, Spring Data vector params & embedded classes,
//! runtime/copy_to/alias/join fields, and nested ingest pipeline references.
use std::path::{Path, PathBuf};
use svelo_core::ServiceTopology;
use svelo_flow_common::support::Discovery;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/es-extensions/vector_embedded")
}

fn analyze() -> ServiceTopology {
    let root = root();
    let mut report = ServiceTopology::default();
    let discovery = Discovery::new(&root, &mut report).expect("discovery");
    let read = |_: &Path, p: &Path| std::fs::read_to_string(p).ok();
    svelo_search::analyze(&root, &discovery, &read, &mut report);
    report
}

#[test]
fn opensearch_knn_vector_and_special_mapping_fields_are_read() {
    let report = analyze();
    let idx = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "index" && a.name.as_deref() == Some("knn_index"))
        .expect("knn_index");
    let d = idx.detail.as_ref().expect("detail");
    assert_eq!(
        d.declared.get("dynamic_templates").map(String::as_str),
        Some("1")
    );
    let vec = d.fields.iter().find(|f| f.path == "vec").expect("vec");
    assert_eq!(vec.kind, "knn_vector");
    assert_eq!(vec.params.get("dimension").map(String::as_str), Some("768"));
    assert!(
        vec.params
            .get("method")
            .is_some_and(|m| m.contains("faiss"))
    );

    let title = d.fields.iter().find(|f| f.path == "title").expect("title");
    assert_eq!(
        title.params.get("copy_to").map(String::as_str),
        Some("fulltext")
    );

    let alias = d
        .fields
        .iter()
        .find(|f| f.path == "headline")
        .expect("headline alias");
    assert_eq!(alias.params.get("path").map(String::as_str), Some("title"));

    let rel = d.fields.iter().find(|f| f.path == "rel").expect("join rel");
    assert!(
        rel.params
            .get("relations")
            .is_some_and(|r| r.contains("question"))
    );

    let rt = d
        .fields
        .iter()
        .find(|f| f.path == "day_of_week")
        .expect("runtime field");
    assert_eq!(rt.kind, "keyword");
    assert_eq!(rt.params.get("runtime").map(String::as_str), Some("true"));

    let py_idx = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "index" && a.name.as_deref() == Some("products-os"))
        .expect("python opensearch KNNVector doc");
    let py_vec = py_idx
        .detail
        .as_ref()
        .unwrap()
        .fields
        .iter()
        .find(|f| f.path == "vector")
        .expect("vector field");
    assert_eq!(py_vec.kind, "knn_vector");
    assert_eq!(
        py_vec.params.get("dimension").map(String::as_str),
        Some("512")
    );
}

#[test]
fn spring_vector_params_and_embedded_nested_class_fields_are_expanded() {
    let report = analyze();
    let art = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "index" && a.name.as_deref() == Some("articles"))
        .expect("Spring articles index");
    let d = art.detail.as_ref().expect("detail");
    let emb = d
        .fields
        .iter()
        .find(|f| f.path == "embedding")
        .expect("embedding");
    assert_eq!(emb.kind, "dense_vector");
    assert_eq!(emb.params.get("dims").map(String::as_str), Some("384"));
    assert_eq!(
        emb.params.get("similarity").map(String::as_str),
        Some("cosine")
    );

    let author_name = d
        .fields
        .iter()
        .find(|f| f.path == "authors.name")
        .expect("expanded embedded field authors.name");
    assert_eq!(author_name.kind, "text");
    assert_eq!(author_name.analyzer.as_deref(), Some("german"));
    assert!(
        d.fields
            .iter()
            .any(|f| f.path == "authors.country" && f.kind == "keyword")
    );
}

#[test]
fn nested_foreach_on_failure_pipeline_and_enrich_refs_are_collected() {
    let report = analyze();
    let pipe = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "ingest_pipeline" && a.name.as_deref() == Some("main_pipe"))
        .expect("main_pipe");
    let refs: Vec<(&str, &str)> = pipe
        .references
        .iter()
        .map(|r| (r.kind.as_str(), r.name.as_str()))
        .collect();
    assert!(refs.contains(&("inference_endpoint", "my-e5")), "{refs:?}");
    assert!(refs.contains(&("ingest_pipeline", "sub-pipe")), "{refs:?}");
    assert!(refs.contains(&("enrich_policy", "cat-enrich")), "{refs:?}");
    assert!(
        refs.contains(&("ingest_pipeline", "dead-letter")),
        "{refs:?}"
    );
}
