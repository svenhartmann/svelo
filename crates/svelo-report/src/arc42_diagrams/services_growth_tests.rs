//! The service diagram grows linearly in usages and nodes (ticket sql-followups/06).

use super::services::diagrams;
use svelo_core::{DocLang, ServiceTopology};
use svelo_test_support::test_clock::fastest_pair;

/// `n` pairs of an app and its own postgres, each pair with one table and one SQL object.
fn pairs(n: usize) -> ServiceTopology {
    let svc = |id: String| {
        serde_json::json!({"id":id,"name":id,"compose_file":"compose.yaml","build_context":null,
            "networks":[],"profiles":[],"project":null})
    };
    let mut services = Vec::new();
    let (mut nodes, mut usages, mut objects) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..n {
        services.push(svc(format!("app{i}")));
        services.push(svc(format!("db{i}")));
        nodes.push(
            serde_json::json!({"id":format!("pg{i}"),"engine":"postgresql",
            "service":format!("db{i}"),"host":null,"port":null,"evidence":[]}),
        );
        usages.push(
            serde_json::json!({"service":format!("app{i}"),"datastore":format!("pg{i}"),
            "database":null,"evidence":[],"tables":[format!("t{i}")]}),
        );
        objects.push(
            serde_json::json!({"service":format!("app{i}"),"kind":"view",
            "name":format!("v{i}"),"evidence":[]}),
        );
    }
    serde_json::from_value(serde_json::json!({
        "schema_version":1,"root":"shop","monorepo":false,"monorepo_reason":"",
        "compose_files":["compose.yaml"],"services":services,"projects":[],
        "dependencies":[],"cycles":[],"diagnostics":[],"complete":true,
        "datastores":{"nodes":nodes,"usages":usages,"objects":objects,"shared":[],"note":""}
    }))
    .unwrap()
}

#[test]
fn diagram_objects_cost_linear_time() {
    let (small, large) = (pairs(1500), pairs(6000));
    let (a, b) = fastest_pair(
        3,
        || drop(std::hint::black_box(diagrams(DocLang::En, &small))),
        || drop(std::hint::black_box(diagrams(DocLang::En, &large))),
    );
    assert!(a >= 0.020, "small run too short: {a}");
    assert!(
        b / a < 8.0,
        "1500 -> 6000 pairs: ratio {} (small {a}, large {b})",
        b / a
    );
}
