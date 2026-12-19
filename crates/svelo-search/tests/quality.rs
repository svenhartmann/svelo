//! Quality rules and KPIs (es-quality + Elastic Cloud Serverless compatibility rules).
use serde_json::json;
use svelo_core::{SEARCH_RULES, SearchArtifact, SearchQualityConfig, ServiceTopology, search_rule};

fn art(v: serde_json::Value) -> SearchArtifact {
    serde_json::from_value(v).expect("artifact json")
}

#[test]
fn mapping_analysis_drift_lifecycle_routing_declared_and_serverless_rules_fire() {
    let mut t = ServiceTopology::default();
    t.elasticsearch.artifacts = vec![
        // Index with low limits, disabled _source, deletion_protection=false, zero replicas, low refresh, unused analyzer, time-series without ILM
        art(json!({
            "kind": "index",
            "name": "logs-2026.12",
            "address": "a",
            "scope": "terraform:prod",
            "patterns": [],
            "references": [],
            "evidence": [],
            "detail": {
                "fields": [
                    { "path": "@timestamp", "kind": "date" },
                    { "path": "msg", "kind": "text", "analyzer": "a1" },
                    { "path": "items", "kind": "nested" },
                    { "path": "items.sub", "kind": "object" },
                    { "path": "items.sub.x", "kind": "keyword" }
                ],
                "settings": {
                    "mapping_total_fields_limit": "5",
                    "number_of_replicas": "0",
                    "refresh_interval": "200ms"
                },
                "analysis": [
                    { "kind": "analyzer", "name": "a1", "definition": "{\"tokenizer\":\"standard\"}" },
                    { "kind": "analyzer", "name": "unused_a", "definition": "{\"tokenizer\":\"whitespace\"}" }
                ],
                "declared": {
                    "_source.enabled": "false",
                    "deletion_protection": "false",
                    "dynamic": "strict"
                }
            }
        })),
        // Same index in staging with different setting + different analyzer definition -> environment_drift + analysis_drift
        art(json!({
            "kind": "index",
            "name": "logs-2026.12",
            "address": "b",
            "scope": "terraform:staging",
            "patterns": [],
            "references": [],
            "evidence": [],
            "detail": {
                "fields": [{ "path": "@timestamp", "kind": "date" }],
                "settings": { "number_of_replicas": "1" },
                "analysis": [
                    { "kind": "analyzer", "name": "a1", "definition": "{\"tokenizer\":\"letter\"}" }
                ]
            }
        })),
        // Two overlapping templates with same priority -> template_priority_conflict + template_covers_nothing
        art(json!({
            "kind": "index_template",
            "name": "t1",
            "address": "t1",
            "scope": "terraform:prod",
            "patterns": ["events-*"],
            "references": [],
            "evidence": [],
            "detail": { "declared": { "priority": "100" } }
        })),
        art(json!({
            "kind": "index_template",
            "name": "t2",
            "address": "t2",
            "scope": "terraform:prod",
            "patterns": ["events-app-*"],
            "references": [],
            "evidence": [],
            "detail": { "declared": { "priority": "100" } }
        })),
        // Alias pointing to 2 indices without is_write_index
        art(json!({
            "kind": "alias",
            "name": "logs",
            "address": "al",
            "scope": "terraform:prod",
            "patterns": [],
            "references": [
                { "kind": "index", "name": "logs-2026.12" },
                { "kind": "index", "name": "logs-2026.11" }
            ],
            "evidence": []
        })),
        // Unused ingest pipeline
        art(json!({
            "kind": "ingest_pipeline",
            "name": "orphan-pipe",
            "address": "p",
            "scope": "terraform:prod",
            "patterns": [],
            "references": [],
            "evidence": []
        })),
    ];
    t.elasticsearch.usages.push(svelo_core::SearchIndexUsage {
        service: "writer-svc".into(),
        index: "logs-2026.12".into(),
        access: "write".into(),
        evidence: vec![],
    });

    let cfg = SearchQualityConfig {
        depth_limit: 3,
        nested_fields_limit: 1,
        ..Default::default()
    };
    let q = svelo_search::search_quality(&t, &cfg);
    let rules: Vec<&str> = q.findings.iter().map(|f| f.rule.as_str()).collect();
    for expected in [
        "total_fields_limit",
        "depth_limit",
        "nested_fields_limit",
        "analysis_drift",
        "unused_analysis",
        "environment_drift",
        "zero_replicas",
        "refresh_interval_low",
        "write_bypasses_alias",
        "template_covers_nothing",
        "unused_pipeline",
        "source_disabled",
        "deletion_protection_off",
        "alias_without_write_index",
        "template_priority_conflict",
        "time_series_without_ilm",
    ] {
        assert!(rules.contains(&expected), "missing {expected} in {rules:?}");
    }
    for f in &q.findings {
        assert!(
            search_rule(&f.rule).is_some(),
            "rule {} not in SEARCH_RULES ({} total)",
            f.rule,
            SEARCH_RULES.len()
        );
    }
}

#[test]
fn serverless_compatibility_rules_fire_and_skip_irrelevant_cluster_rules() {
    let mut t = ServiceTopology::default();
    t.elasticsearch.artifacts = vec![
        art(json!({
            "kind": "index",
            "name": "sl-2026.12",
            "flavor": "serverless",
            "address": "sl",
            "scope": "terraform:cloud",
            "patterns": [],
            "references": [],
            "evidence": [],
            "detail": {
                "fields": [
                    { "path": "@timestamp", "kind": "alias", "params": { "path": "created_at" } },
                    { "path": "rel", "kind": "join" }
                ],
                "settings": { "number_of_replicas": "0" },
                "analysis": [
                    { "kind": "filter", "name": "fs_syn", "definition": "{\"type\":\"synonym\",\"synonyms_path\":\"syn.txt\"}" }
                ]
            }
        })),
        art(json!({
            "kind": "ilm_policy",
            "name": "old-ilm",
            "flavor": "serverless",
            "address": "ilm",
            "scope": "terraform:cloud",
            "patterns": [],
            "references": [],
            "evidence": []
        })),
    ];

    let q = svelo_search::search_quality(&t, &SearchQualityConfig::default());
    let rules: Vec<&str> = q.findings.iter().map(|f| f.rule.as_str()).collect();
    assert!(
        rules.contains(&"serverless_unsupported_setting"),
        "{rules:?}"
    );
    assert!(
        rules.contains(&"serverless_unsupported_artifact"),
        "{rules:?}"
    );
    assert!(rules.contains(&"serverless_timestamp_alias"), "{rules:?}");
    assert!(
        !rules.contains(&"zero_replicas"),
        "zero_replicas must not fire on serverless"
    );
    assert!(
        !rules.contains(&"time_series_without_ilm"),
        "time_series_without_ilm must not fire on serverless"
    );
}
