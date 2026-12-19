//! Synonyms API (`PUT _synonyms/<id>`), JSON synonym sets, filter references,
//! local `synonyms_path` files and inline rules.
use std::path::{Path, PathBuf};
use svelo_core::ServiceTopology;
use svelo_flow_common::support::Discovery;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/es-extensions/synonyms")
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
fn synonyms_api_and_json_sets_become_artifacts_with_rule_counts() {
    let report = analyze();
    let set = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "synonyms_set" && a.name.as_deref() == Some("shop-synonyms"))
        .expect("synonyms_set shop-synonyms");
    let detail = set.detail.as_ref().expect("synonyms_set detail");
    assert_eq!(
        detail.settings.get("rule_count").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        detail.settings.get("multi_word_rules").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        detail.declared.get("rule.laptop").map(String::as_str),
        Some("laptop, notebook, portable computer")
    );

    let json_set = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "synonyms_set" && a.name.as_deref() == Some("brands"))
        .expect("synonyms_set brands from JSON shape");
    assert_eq!(
        json_set
            .detail
            .as_ref()
            .and_then(|d| d.settings.get("rule_count"))
            .map(String::as_str),
        Some("1")
    );
}

#[test]
fn filter_references_synonyms_set_and_parses_local_file_and_inline_rules() {
    let report = analyze();
    let products = report
        .elasticsearch
        .artifacts
        .iter()
        .find(|a| a.kind == "index" && a.name.as_deref() == Some("products"))
        .expect("products index");
    assert!(
        products
            .references
            .iter()
            .any(|r| r.kind == "synonyms_set" && r.name == "shop-synonyms"),
        "expected reference to synonyms_set shop-synonyms, got {:?}",
        products.references
    );

    let detail = products.detail.as_ref().expect("products detail");
    let filters = svelo_search::synonym_filters(detail);
    assert_eq!(filters.len(), 3);

    let api = filters
        .iter()
        .find(|f| f.name == "api_syn")
        .expect("api_syn");
    assert_eq!(api.synonyms_set.as_deref(), Some("shop-synonyms"));
    assert!(api.updateable);
    assert!(!api.multi_word_with_legacy);

    let file = filters
        .iter()
        .find(|f| f.name == "file_syn")
        .expect("file_syn");
    assert_eq!(file.file_path.as_deref(), Some("analysis/synonyms.txt"));
    assert_eq!(file.file_rules.len(), 2);
    assert!(file.file_rules[0].explicit);
    assert!(file.file_rules[0].multi_word);
    assert!(file.multi_word_with_legacy);

    let inline = filters
        .iter()
        .find(|f| f.name == "inline_syn")
        .expect("inline_syn");
    assert_eq!(inline.inline_rules.len(), 2);
    assert!(inline.multi_word_with_legacy);
}

#[test]
fn escaping_synonyms_path_reports_a_gap_and_reads_nothing() {
    let report = analyze();
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.file == "escape/bad_path.json" && svelo_search::is_elasticsearch_gap(d)),
        "expected gap for escaping synonyms_path, got {:?}",
        report.diagnostics
    );
}
