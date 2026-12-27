use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::Value;
use svelo_engine::analysis::{
    ClusteringConfig, ClusteringInput, NodeOwnership, OwnershipSignalInput, SignalAvailability,
    SimOp, cluster_bounded_contexts,
};
use svelo_engine::core::{Edge, Graph, Node, NodeId, NodeKind};

use crate::mcp::boundary_tools::{
    SuggestBoundariesParams, format_boundaries_response, suggest_boundaries_value, validate,
};
use crate::mcp::development_tools::{DevelopmentGuideParams, guide_value};
use crate::mcp::tools::{self, MAX_RESPONSE_BYTES, SimOpWire};

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn fixture_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "src/billing/a/invoice.ts",
        "import { ledger } from '../b/ledger';\n\
         import { pack } from '../../shipping/a/pack';\n\
         export const bill = () => ledger() + pack();\n",
    );
    write(
        root,
        "src/billing/b/ledger.ts",
        "import { bill } from '../a/invoice';\n\
         export const ledger = () => (bill ? 1 : 0);\n",
    );
    write(
        root,
        "src/shipping/a/pack.ts",
        "import { track } from '../b/track';\n\
         export const pack = () => track();\n",
    );
    write(
        root,
        "src/shipping/b/track.ts",
        "import { pack } from '../a/pack';\n\
         export const track = () => (pack ? 1 : 0);\n",
    );
    write(
        root,
        ".github/CODEOWNERS",
        "/src/billing/ @team-billing\n/src/shipping/ @team-shipping\n",
    );
    dir
}

#[test]
fn suggest_boundaries_overview_drill_down_and_end_to_end_simulate() {
    let dir = fixture_project();
    let overview = suggest_boundaries_value(
        dir.path(),
        &SuggestBoundariesParams {
            depth: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(overview["kind"], "structural_hypothesis");
    assert!(
        overview["epistemic_note"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    let rev = overview["revision"].as_str().unwrap().to_string();
    assert_eq!(rev.len(), 64);
    assert!(serde_json::to_string(&overview).unwrap().len() <= MAX_RESPONSE_BYTES);
    let clusters = overview["clusters"].as_array().unwrap();
    assert_eq!(clusters.len(), 2);
    assert_eq!(clusters[0]["id"], "bc-1");

    // Drill-down on bc-1 with matching expected_revision returns sim_ops ready for simulate_value.
    let drill = suggest_boundaries_value(
        dir.path(),
        &SuggestBoundariesParams {
            depth: Some(1),
            cluster_id: Some("bc-1".into()),
            expected_revision: Some(rev),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(drill["cluster_id"], "bc-1");
    assert!(serde_json::to_string(&drill).unwrap().len() <= MAX_RESPONSE_BYTES);
    let wire_ops: Vec<SimOpWire> = serde_json::from_value(drill["sim_ops"].clone()).unwrap();
    assert!(!wire_ops.is_empty());
    let sim_ops: Vec<SimOp> = wire_ops.iter().map(SimOpWire::to_sim_op).collect();

    // End-to-end hand-off into MCP tools::simulate_value.
    let run = tools::analyze_run(dir.path(), None).unwrap();
    let sim_delta = tools::simulate_value(&run.file_graph, &run.loaded, &sim_ops).unwrap();
    assert!(sim_delta["acd_before"].is_f64());
    assert!(sim_delta["acd_after"].is_f64());
    assert!(sim_delta["scc_count_before"].is_u64());
}

#[test]
fn suggest_boundaries_rejects_bad_params_unknown_cluster_and_stale_revision() {
    let dir = fixture_project();

    assert!(
        validate(&SuggestBoundariesParams {
            resolution: Some(5.0),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        validate(&SuggestBoundariesParams {
            limit: Some(51),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        validate(&SuggestBoundariesParams {
            ops_mode: Some("delete_all".into()),
            ..Default::default()
        })
        .is_err()
    );

    let bad_cluster = suggest_boundaries_value(
        dir.path(),
        &SuggestBoundariesParams {
            cluster_id: Some("bc-999".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(bad_cluster.message.contains("unknown cluster_id"));

    let stale = suggest_boundaries_value(
        dir.path(),
        &SuggestBoundariesParams {
            expected_revision: Some("0".repeat(64)),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(stale.message.contains("revision changed"));
}

#[test]
fn suggest_boundaries_enforces_4kib_budget_on_120_module_graph() {
    // 30 cliques of 4 modules = 120 modules -> 30 clusters; limit=50 would exceed 4 KiB
    // without hard budget enforcement.
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for c in 0..30usize {
        for m in 0..4usize {
            nodes.push(Node {
                id: NodeId((c * 4 + m) as u32),
                name: format!("domain_context_{c:02}/service_module_{m:02}"),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            });
        }
        let base = (c * 4) as u32;
        for i in 0..4u32 {
            for j in (i + 1)..4u32 {
                edges.push(Edge {
                    from: NodeId(base + i),
                    to: NodeId(base + j),
                    refs: Vec::new(),
                    count: Some(10),
                });
            }
        }
    }
    let g = Graph {
        schema_version: 1,
        root: "/abs".into(),
        nodes,
        edges,
        semantic: None,
        review_kpis: None,
    };
    let report = cluster_bounded_contexts(
        &ClusteringInput::from_view(&g),
        &ClusteringConfig::default(),
    )
    .unwrap();
    assert_eq!(report.clusters.len(), 30);

    let response = format_boundaries_response(
        &report,
        &SuggestBoundariesParams {
            limit: Some(50),
            offset: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    let bytes = serde_json::to_string(&response).unwrap().len();
    assert!(
        bytes <= MAX_RESPONSE_BYTES,
        "response exceeded 4 KiB: {bytes} bytes"
    );
    assert_eq!(response["truncated"], true);
    assert!(response["next_offset"].as_u64().is_some());
}

#[test]
fn development_guide_lists_suggest_boundaries_before_simulate() {
    let dir = fixture_project();
    let run = tools::analyze_run(dir.path(), None).unwrap();
    let guide = guide_value(
        &run,
        &DevelopmentGuideParams {
            view: Some("dsm".into()),
            ..Default::default()
        },
        crate::mcp::profile::McpProfile::Full,
    )
    .unwrap();
    let rows = guide["items"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let tools_list: Vec<&str> = rows[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t: &Value| t["name"].as_str())
        .collect();
    let b_pos = tools_list
        .iter()
        .position(|&n| n == "suggest_boundaries")
        .expect("suggest_boundaries must be listed in development_guide");
    let s_pos = tools_list
        .iter()
        .position(|&n| n == "simulate")
        .expect("simulate must be listed in development_guide");
    assert!(
        b_pos < s_pos,
        "expected suggest_boundaries before simulate: {tools_list:?}"
    );
}

fn make_module(id: u32, name: String) -> Node {
    Node {
        id: NodeId(id),
        name,
        kind: NodeKind::Module,
        parent: None,
        lang: None,
    }
}

fn make_edge(from: u32, to: u32, count: u64) -> Edge {
    Edge {
        from: NodeId(from),
        to: NodeId(to),
        refs: Vec::new(),
        count: Some(count),
    }
}

fn many_teams_cluster_graph() -> (Graph, OwnershipSignalInput) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut owners = Vec::new();
    for i in 0..80u32 {
        let name = format!("platform_domain/service_module_{i:02}");
        nodes.push(make_module(i, name.clone()));
        let counts = BTreeMap::from([(format!("@acme-enterprise/platform-squad-{i:02}"), 3)]);
        owners.push(NodeOwnership {
            node: name,
            owned_files: 3,
            unowned_files: 0,
            owner_file_counts: counts,
        });
        for step in [1u32, 2, 3, 4] {
            edges.push(make_edge(i, (i + step) % 80, 25));
        }
    }
    for i in 0..20u32 {
        nodes.push(make_module(
            80 + i,
            format!("checkout_domain/worker_module_{i:02}"),
        ));
        for j in (i + 1)..20u32 {
            edges.push(make_edge(80 + i, 80 + j, 25));
        }
    }
    for i in 0..30u32 {
        edges.push(make_edge(i, 80 + (i % 20), 1));
    }
    let g = Graph {
        schema_version: 1,
        root: "/abs".into(),
        nodes,
        edges,
        semantic: None,
        review_kpis: None,
    };
    let ownership = OwnershipSignalInput {
        status: SignalAvailability::Available,
        reason: "CODEOWNERS mapped 80 teams".into(),
        nodes: owners,
    };
    (g, ownership)
}

#[test]
fn suggest_boundaries_drill_down_enforces_4kib_budget_with_many_teams_findings_and_ops() {
    let (g, ownership) = many_teams_cluster_graph();
    let mut input = ClusteringInput::from_view(&g);
    input.ownership = Some(ownership);

    let mut report = cluster_bounded_contexts(&input, &ClusteringConfig::default()).unwrap();
    let bc1 = report
        .clusters
        .iter_mut()
        .find(|c| c.ownership.owners.len() >= 40)
        .expect("large cluster with many teams must exist");
    let bc1_id = bc1.id.clone();
    let total_teams = bc1.ownership.owners.len();
    assert!(total_teams >= 40, "expected >=40 teams, got {total_teams}");

    for i in 0..40usize {
        bc1.extraction_sim.delta.resolved_findings.push(format!(
            "cycle:platform_domain/service_module_{i:02}->checkout_domain/worker_module_{:02}",
            i % 20
        ));
    }

    let drill = format_boundaries_response(
        &report,
        &SuggestBoundariesParams {
            cluster_id: Some(bc1_id.clone()),
            limit: Some(50),
            offset: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    let bytes = serde_json::to_string(&drill).unwrap().len();
    assert!(
        bytes <= MAX_RESPONSE_BYTES,
        "drill-down exceeded 4 KiB budget: {bytes} bytes"
    );
    assert_eq!(drill["cluster_id"], bc1_id);
    assert_eq!(drill["ownership"]["team_count"], total_teams);
    assert_eq!(drill["ownership"]["owners_truncated"], true);
    assert!(drill["extraction_sim"]["resolved_finding_count"].as_u64() >= Some(20));
}
