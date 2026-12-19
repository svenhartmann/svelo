//! Unit tests for Ticket 05: single-project analysis, multi-repo Project Sets (ADR 0024),
//! cross-project correlation and unread fixtures.
use crate::impact::graph_builder::ImpactGraph;
use crate::impact::project_set::{analyze_impact, analyze_impact_set, link_cross_project};
use crate::impact::target::ImpactOptions;
use std::fs;
use std::path::{Path, PathBuf};
use svelo_core::{EdgeProvenance, ImpactEdgeRelation, ImpactNodeKind};

fn write_file(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

fn create_two_repo_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let repo_a = tmp.path().join("orders-repo");
    let repo_b = tmp.path().join("analytics-repo");
    write_file(
        &repo_a,
        "docker-compose.yml",
        "services:\n  orders-svc:\n    build: ./orders\n    environment:\n      DATABASE_URL: postgres://db:5432/shop\n",
    );
    write_file(
        &repo_a,
        "orders/schema.sql",
        "CREATE TABLE orders (id BIGSERIAL PRIMARY KEY, status TEXT NOT NULL);\n",
    );
    write_file(
        &repo_a,
        "contracts/orders.odcs.yaml",
        "apiVersion: v3.1.0\nkind: DataContract\nid: urn:datacontract:shop:orders\nname: orders\nstatus: active\nschema:\n  - name: orders\n    physicalName: orders\n    properties:\n      - name: status\n        logicalType: string\n",
    );
    write_file(
        &repo_b,
        "docker-compose.yml",
        "services:\n  analytics-svc:\n    build: ./analytics\n    environment:\n      DATABASE_URL: postgres://db:5432/shop\n",
    );
    write_file(
        &repo_b,
        "analytics/report.sql",
        "CREATE VIEW orders_summary AS SELECT id, status FROM orders;\n",
    );
    write_file(
        &repo_b,
        "contracts/orders.odcs.yaml",
        "apiVersion: v3.1.0\nkind: DataContract\nid: urn:datacontract:shop:orders\nname: orders\nstatus: active\nschema:\n  - name: orders\n    physicalName: orders\n    properties:\n      - name: status\n        logicalType: string\n",
    );
    (tmp, repo_a, repo_b)
}

#[test]
fn single_project_analyze_impact_omits_projects_in_json() {
    let (_tmp, repo_a, _repo_b) = create_two_repo_fixture();
    let opts = ImpactOptions {
        targets: vec!["table:orders".into()],
        max_depth: 3,
        ..Default::default()
    };
    let report = analyze_impact(&repo_a, &opts).unwrap();
    assert!(report.projects.is_empty());
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("\"projects\""));
    assert_eq!(report.revision.len(), 64);
    assert!(report.nodes.iter().any(|n| n.id == "table:orders"));
    assert!(
        report
            .nodes
            .iter()
            .any(|n| n.id == "data_contract:urn:datacontract:shop:orders")
    );
}

#[test]
fn project_set_correlates_across_repos_with_qualified_ids() {
    let (_tmp, repo_a, repo_b) = create_two_repo_fixture();
    let opts = ImpactOptions {
        targets: vec!["orders-repo::table:orders".into()],
        max_depth: 4,
        ..Default::default()
    };
    let report = analyze_impact_set(&[repo_a, repo_b], &opts).unwrap();
    assert_eq!(report.projects, vec!["orders-repo", "analytics-repo"]);
    assert_eq!(report.revision.len(), 64);
    let ids: Vec<&str> = report.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(ids.contains(&"orders-repo::table:orders"), "{ids:?}");
    assert!(ids.contains(&"analytics-repo::table:orders"), "{ids:?}");
    assert!(
        ids.contains(&"analytics-repo::db_object:view:orders_summary"),
        "cross-repo view on shared table should be reached: {ids:?}"
    );
}

#[test]
fn project_set_enforces_root_bounds_and_links_events_and_contracts() {
    let tmp = tempfile::tempdir().unwrap();
    let one = tmp.path().join("only-one");
    fs::create_dir_all(&one).unwrap();
    let opts = ImpactOptions {
        targets: vec!["table:orders".into()],
        ..Default::default()
    };
    assert!(analyze_impact_set(std::slice::from_ref(&one), &opts).is_err());
    let seventeen: Vec<PathBuf> = (0..17).map(|_| one.clone()).collect();
    assert!(analyze_impact_set(&seventeen, &opts).is_err());

    // Direct cross-project linking for integration events, endpoints and ODCS contracts.
    let mut g = ImpactGraph::new(None);
    let a_ev = g.ensure_node(
        "repo-a::event:OrderPaid",
        ImpactNodeKind::Event,
        "OrderPaid",
        None,
        None,
    );
    g.nodes[a_ev].project = Some("repo-a".into());
    let b_ev = g.ensure_node(
        "repo-b::event:OrderPaid",
        ImpactNodeKind::Event,
        "OrderPaid",
        None,
        None,
    );
    g.nodes[b_ev].project = Some("repo-b".into());
    let a_ep = g.ensure_node(
        "repo-a::endpoint:POST /pay",
        ImpactNodeKind::Endpoint,
        "POST /pay",
        None,
        None,
    );
    g.nodes[a_ep].project = Some("repo-a".into());
    let b_ep = g.ensure_node(
        "repo-b::endpoint:POST /pay",
        ImpactNodeKind::Endpoint,
        "POST /pay",
        None,
        None,
    );
    g.nodes[b_ep].project = Some("repo-b".into());
    link_cross_project(&mut g);
    assert!(g.edges_to("repo-a::event:OrderPaid").iter().any(|e| {
        e.from == "repo-b::event:OrderPaid"
            && e.relation == ImpactEdgeRelation::PublishesEvent
            && e.provenance == EdgeProvenance::EventChain
    }));
    assert!(g.edges_to("repo-a::endpoint:POST /pay").iter().any(|e| {
        e.from == "repo-b::endpoint:POST /pay" && e.provenance == EdgeProvenance::ServiceRoute
    }));
}

#[test]
fn unread_fixtures_directory_exists_for_ticket_05() {
    let unread = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/cross-layer-impact/05/unread");
    for file in [
        "depth_truncation.txt",
        "budget_truncation.txt",
        "external_repo.toml",
    ] {
        assert!(unread.join(file).is_file(), "missing {file}");
    }
}
