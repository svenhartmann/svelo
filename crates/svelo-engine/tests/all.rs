mod analyze_pipeline;
mod api_contracts;
mod architecture_world;
mod cache_identity;
mod charset_decode;
mod class_cohesion;
mod code_metrics;
mod cohesion;
mod comparison_boundaries;
mod comparison_edge_delta;
mod component_contracts;
mod config_validation;
mod cpp;
mod dependency_rules;
mod duplicate_scan;
mod effective_config;
mod git_repo_config;
mod go;
mod graphql_contracts;
mod knowledge_metrics;
mod kotlin;
mod kotlin_calls;
mod lang_parity;
mod measurement_runs;
mod metric_gates;
mod metric_validation;
mod mutation_report;
mod non_utf8_sources;
mod ownership_rules;
mod painless_calls;
mod patterns;
mod php;
mod project_config_location;
mod project_set;
mod quality_findings;
mod quality_gate;
mod quality_goals;
mod quality_history;
mod relative_imports_roots;
mod review_decision_export;
mod review_register;
mod review_session;
mod review_sources;
mod review_zones;
mod ruby;
mod runtime_probe_fixtures;
mod runtime_profile;
mod scala;
mod semantic_config;
mod service_elasticsearch;
mod service_elasticsearch_analysis;
mod service_elasticsearch_analysis_use;
mod service_elasticsearch_code;
mod service_elasticsearch_detail;
mod service_elasticsearch_detail_probe;
mod service_elasticsearch_findings;
mod service_elasticsearch_graph;
mod service_set;
mod shared_run;
mod snapshot_boundaries;
mod swift;
mod target_architecture;
mod test_coverage;
mod test_evidence;
mod ui_flow_replay;
mod workspace;
mod workspace_sources;

/// Guard: every `tests/*.rs` is a `mod` of this binary or its own `[[test]]` in Cargo.toml.
#[test]
fn every_test_file_is_registered() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    let all = include_str!("all.rs");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(dir.join("tests")).unwrap() {
        let path = entry.unwrap().path();
        // A `tests/<dir>/main.rs` is a test binary only when Cargo.toml lists it; with
        // `autotests = false` an unlisted one would silently never run.
        let main = path.join("main.rs");
        if main.is_file() {
            let dir_name = path.file_name().unwrap().to_str().unwrap();
            if !manifest.contains(&format!("path = \"tests/{dir_name}/main.rs\"")) {
                missing.push(format!("{dir_name}/main.rs"));
            }
        }
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let name = path.file_name().unwrap().to_str().unwrap();
        let stem = path.file_stem().unwrap().to_str().unwrap();
        let own_binary = manifest.contains(&format!("path = \"tests/{name}\""));
        let is_mod = all.lines().any(|l| l.trim() == format!("mod {stem};"));
        if name != "all.rs" && !own_binary && !is_mod {
            missing.push(name.to_string());
        }
    }
    missing.sort();
    assert!(
        missing.is_empty(),
        "not registered in tests/all.rs: {missing:?}"
    );
}
