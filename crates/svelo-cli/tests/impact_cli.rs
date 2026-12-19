//! Integration tests for `svelo impact` (ADR 0028, Ticket 07).
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_svelo")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(bin())
        .current_dir(repo_root())
        .args(args)
        .output()
        .expect("run svelo")
}

#[test]
fn impact_service_shop_json_and_mermaid_meet_acceptance_probe() {
    let out = run_cli(&[
        "impact",
        "endpoint:POST /checkout",
        "examples/service-shop",
        "--format",
        "json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["coverage"]["complete"], false);
    assert!(
        doc["nodes"].as_array().unwrap().len() >= 5,
        "expected >=5 nodes, got: {doc}"
    );
    for edge in doc["edges"].as_array().unwrap() {
        assert!(edge["provenance"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(
            edge["evidence_total"].as_u64().unwrap_or(0) >= 1,
            "missing evidence on edge: {edge}"
        );
    }

    let mmd = run_cli(&[
        "impact",
        "file:services/orders/server.js",
        "examples/service-shop",
        "--format",
        "mermaid",
    ]);
    assert_eq!(
        mmd.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&mmd.stderr)
    );
    let text = String::from_utf8(mmd.stdout).unwrap();
    assert!(text.starts_with("flowchart LR\n"), "{text}");
    assert!(text.contains("subgraph layer_"), "{text}");
}

#[test]
fn impact_set_correlates_two_repos_via_shared_table() {
    let out = run_cli(&[
        "impact",
        "orders-repo::table:orders",
        "--set",
        "fixtures/cross-layer-impact/07/shop.svelo-set.toml",
        "--format",
        "json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    let projects: Vec<&str> = doc["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(projects, vec!["orders-repo", "analytics-repo"]);
    let node_ids: Vec<&str> = doc["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["id"].as_str())
        .collect();
    assert!(
        node_ids.contains(&"orders-repo::table:orders"),
        "{node_ids:?}"
    );
    assert!(
        node_ids.contains(&"analytics-repo::table:orders"),
        "{node_ids:?}"
    );
    assert!(
        node_ids.contains(&"analytics-repo::db_object:view:active_orders"),
        "{node_ids:?}"
    );
}

#[test]
fn impact_exit_codes_distinguish_usage_ambiguity_and_unresolved() {
    // Missing targets and --base -> Exit 2.
    let no_args = run_cli(&["impact"]);
    assert_eq!(no_args.status.code(), Some(2));

    // Foreign format (`sarif`) -> Exit 2.
    let bad_fmt = run_cli(&[
        "impact",
        "table:orders",
        "fixtures/cross-layer-impact/07/orders-repo",
        "--format",
        "sarif",
    ]);
    assert_eq!(bad_fmt.status.code(), Some(2));

    // Ambiguous unprefixed `orders` -> Exit 2 with candidate list on stderr.
    let ambig = run_cli(&[
        "impact",
        "orders",
        "fixtures/cross-layer-impact/07/orders-repo",
    ]);
    assert_eq!(ambig.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&ambig.stderr);
    assert!(stderr.contains("table:orders"), "{stderr}");
    assert!(stderr.contains("service:"), "{stderr}");

    // Unresolved explicit target -> Exit 3.
    let unres = run_cli(&[
        "impact",
        "table:does_not_exist",
        "fixtures/cross-layer-impact/07/orders-repo",
    ]);
    assert_eq!(unres.status.code(), Some(3));
}
