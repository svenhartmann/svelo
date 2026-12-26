// One test binary for the crate; every other tests/*.rs is a `mod` below.
// Guard: a file not listed here (and not its own [[test]]) is never compiled.

mod access_layers_cli;
mod adr_cli;
mod agent_hook_cli;
mod agent_init_cli;
mod arc42_file_cli;
mod branch_diff_cli;
mod brief_cli;
mod check_baseline_cli;
mod check_conventions_baseline_cli;
mod check_false_green_cli;
mod check_gates_cli;
mod cli;
mod closed_stdout_cli;
mod comparison_cli;
mod cycles_empty_cli;
mod db_cli;
mod db_rich;
mod decompose_cli;
mod deep_analysis_cli;
mod diagram_cli;
mod doc_cli;
mod doctor_cli;
mod domain_rich_cli;
mod duplicates_cli;
mod engineering_cli;
mod evaluate_cli;
mod export_cli;
mod fitness_rules_cli;
mod goldens;
mod graphql_cli;
mod history_blame_tests;
mod impact_cli;
mod incremental_check_cli;
mod insights_cli;
mod metrics_cli;
mod metrics_kpi_cli;
mod patterns_cli;
mod pr_comment_cli;
mod preflight_cli;
mod project_files_cli;
mod quality_cli;
mod quality_goal_gate;
mod report_cli;
mod review_cli;
mod review_decision_cli;
mod review_session_cli;
mod rules_cmd_cli;
mod runtime_cli;
mod sarif_paths;
mod sbom_cli;
mod security_cli;
mod self_trace_cli;
mod semantic_calls;
mod semantic_retry;
mod services_cli;
mod services_tables_cli;
mod staged_diff_cli;
mod suggest_plans_cli;
mod target_architecture;
mod test_coverage_cli;
mod ui_flow_domain_cli;
mod ui_flow_matrix_cli;
mod ui_flow_replay_cli;
mod update_cli;
mod validate_plan_cli;
mod workspace_cli;
mod zones_cli;

#[test]
fn every_test_file_is_registered_in_all_rs() {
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
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_str().unwrap().to_string();
        let own_binary = manifest.contains(&format!("path = \"tests/{stem}.rs\""));
        if stem != "all" && !own_binary && !all.contains(&format!("\nmod {stem};\n")) {
            missing.push(stem);
        }
    }
    assert!(
        missing.is_empty(),
        "tests/*.rs not listed as `mod` in tests/all.rs: {missing:?}"
    );
}
