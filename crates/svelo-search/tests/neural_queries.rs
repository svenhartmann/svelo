//! OpenSearch Neural Search (`search_pipeline`, `ml_model`, `ml_connector`),
//! Elasticsearch Query Rules (`_query_rules`), and Semantic/Hybrid/Retriever `_search` queries.
use std::path::{Path, PathBuf};
use svelo_core::ServiceTopology;
use svelo_flow_common::support::Discovery;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/es-extensions/neural_queries")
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
fn opensearch_ml_connector_model_and_search_pipeline_link_together() {
    let report = analyze();
    let conn = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "ml_connector" && a.name.as_deref() == Some("bedrock-embed"))
        .expect("ml_connector");
    assert_eq!(conn.flavor, "opensearch");
    assert_eq!(
        conn.detail
            .as_ref()
            .and_then(|d| d.settings.get("protocol"))
            .map(String::as_str),
        Some("aws_sigv4")
    );

    let model = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "ml_model" && a.name.as_deref() == Some("titan-embed"))
        .expect("ml_model");
    assert!(
        model
            .references
            .iter()
            .any(|r| r.kind == "ml_connector" && r.name == "bedrock-embed")
    );

    let pipe = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "search_pipeline" && a.name.as_deref() == Some("hybrid-norm"))
        .expect("search_pipeline");
    assert_eq!(pipe.flavor, "opensearch");
    let pd = pipe.detail.as_ref().expect("pipeline detail");
    assert_eq!(
        pd.settings.get("normalization").map(String::as_str),
        Some("min_max")
    );
    assert!(
        pipe.references
            .iter()
            .any(|r| r.kind == "ml_model" && r.name == "titan-embed")
    );
}

#[test]
fn query_rules_and_semantic_hybrid_retriever_queries_are_extracted_while_plain_queries_stay_silent()
{
    let report = analyze();
    let qr = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "query_rules" && a.name.as_deref() == Some("promo-rules"))
        .expect("query_rules");
    assert_eq!(
        qr.detail
            .as_ref()
            .and_then(|d| d.settings.get("rule_count"))
            .map(String::as_str),
        Some("1")
    );

    let queries: Vec<_> = report
        .elasticsearch
        .artifacts
        .iter()
        .filter(|a| a.kind == "search_query")
        .collect();
    assert_eq!(
        queries.len(),
        2,
        "only the 2 semantic/hybrid queries, not the plain keyword query: {queries:?}"
    );

    let os_q = queries
        .iter()
        .find(|q| q.name.as_deref().is_some_and(|n| n.starts_with("catalog#")))
        .expect("catalog hybrid query");
    assert_eq!(os_q.flavor, "opensearch");
    assert!(
        os_q.references
            .iter()
            .any(|r| r.kind == "search_pipeline" && r.name == "hybrid-norm")
    );
    assert!(
        os_q.references
            .iter()
            .any(|r| r.kind == "ml_model" && r.name == "titan-embed")
    );

    let es_q = queries
        .iter()
        .find(|q| q.name.as_deref().is_some_and(|n| n.starts_with("docs#")))
        .expect("docs retriever query");
    let modes = es_q
        .detail
        .as_ref()
        .and_then(|d| d.settings.get("modes"))
        .map(String::as_str)
        .unwrap_or("");
    for want in ["knn", "query_rules", "reranker", "rrf", "semantic"] {
        assert!(modes.contains(want), "missing mode {want} in {modes}");
    }
    assert!(
        es_q.references
            .iter()
            .any(|r| r.kind == "inference_endpoint" && r.name == "cohere-rerank")
    );
    assert!(
        es_q.references
            .iter()
            .any(|r| r.kind == "query_rules" && r.name == "promo-rules")
    );
}
