//! Elastic Cloud Serverless (`ec_*_project`), AWS OpenSearch Serverless, Data Streams,
//! and Terraform declared attributes (`deletion_protection`, `is_write_index`, `priority`, etc.).
use std::path::{Path, PathBuf};
use svelo_core::ServiceTopology;
use svelo_flow_common::support::Discovery;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/es-extensions/serverless")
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
fn serverless_project_propagates_flavor_and_reads_declared_attributes() {
    let report = analyze();
    let project = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "cloud_project" && a.name.as_deref() == Some("shop-serverless"))
        .expect("ec_elasticsearch_project");
    assert_eq!(project.flavor, "serverless");
    let pd = project.detail.as_ref().expect("project detail");
    assert_eq!(
        pd.settings.get("optimized_for").map(String::as_str),
        Some("vector")
    );

    let catalog = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "index" && a.name.as_deref() == Some("catalog-v1"))
        .expect("catalog-v1 index");
    assert_eq!(
        catalog.flavor, "serverless",
        "indices in a serverless Terraform scope inherit flavor=serverless"
    );
    let cd = catalog.detail.as_ref().expect("catalog detail");
    assert_eq!(
        cd.declared.get("deletion_protection").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        cd.declared.get("dynamic").map(String::as_str),
        Some("strict")
    );
    assert_eq!(
        cd.declared.get("_source.enabled").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        cd.settings
            .get("mapping_total_fields_limit")
            .map(String::as_str),
        Some("500")
    );
    let title = cd.fields.iter().find(|f| f.path == "title").expect("title");
    assert!(title.params.contains_key("copy_to"));
    let rt = cd
        .fields
        .iter()
        .find(|f| f.path == "title_len")
        .expect("runtime field title_len");
    assert_eq!(rt.kind, "long");
    assert_eq!(rt.params.get("runtime").map(String::as_str), Some("true"));

    let alias = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "alias" && a.name.as_deref() == Some("catalog"))
        .expect("catalog alias");
    assert_eq!(
        alias
            .detail
            .as_ref()
            .and_then(|d| d.declared.get("is_write_index"))
            .map(String::as_str),
        Some("true")
    );

    let tpl = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "index_template" && a.name.as_deref() == Some("logs-template"))
        .expect("logs-template");
    let td = tpl.detail.as_ref().expect("template detail");
    assert_eq!(td.declared.get("priority").map(String::as_str), Some("200"));
    assert_eq!(
        td.declared.get("data_stream").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        td.declared.get("lifecycle").map(String::as_str),
        Some("true")
    );
}

#[test]
fn data_streams_synonyms_aws_serverless_and_http_serverless_url_work() {
    let report = analyze();
    assert!(
        report
            .elasticsearch
            .artifacts
            .iter()
            .any(|a| a.kind == "data_stream"
                && a.name.as_deref() == Some("logs-shop")
                && a.flavor == "serverless")
    );
    assert!(
        report
            .elasticsearch
            .artifacts
            .iter()
            .any(|a| a.kind == "synonyms_set" && a.name.as_deref() == Some("shop-syns"))
    );
    let aws = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "cloud_project" && a.name.as_deref() == Some("product-vectors"))
        .expect("aws_opensearchserverless_collection");
    assert_eq!(aws.flavor, "opensearch");

    let http_ds = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "data_stream" && a.name.as_deref() == Some("metrics-app"))
        .expect("HTTP PUT _data_stream/metrics-app");
    assert_eq!(http_ds.flavor, "serverless");
}
