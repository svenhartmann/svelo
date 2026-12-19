//! Unit tests for deterministic Text, JSON, and Mermaid impact renderers (ADR 0028, Ticket 06).
use crate::impact::{to_impact_json, to_impact_mermaid, to_impact_text};
use std::collections::BTreeMap;
use svelo_core::{
    EdgeProvenance, IMPACT_SCHEMA_VERSION, ImpactCoverage, ImpactDirection, ImpactEdge,
    ImpactEdgeRelation, ImpactEvidence, ImpactGap, ImpactGapKind, ImpactLayer, ImpactNode,
    ImpactNodeKind, ImpactQueryDirection, ImpactReport, ImpactSelection, ImpactSummary,
};

fn mk_node(
    id: &str,
    kind: ImpactNodeKind,
    label: &str,
    depth: usize,
    dir: ImpactDirection,
) -> ImpactNode {
    ImpactNode {
        id: id.into(),
        kind,
        layer: kind.default_layer(),
        label: label.into(),
        depth,
        direction: dir,
        project: None,
        file: Some(format!("src/{label}.ts")),
        line: Some(12),
        metadata: BTreeMap::new(),
    }
}

fn sample_nodes() -> Vec<ImpactNode> {
    vec![
        mk_node(
            "table:orders",
            ImpactNodeKind::Table,
            "orders",
            0,
            ImpactDirection::Seed,
        ),
        mk_node(
            "file:src/orders.ts",
            ImpactNodeKind::File,
            "src/orders.ts",
            1,
            ImpactDirection::Downstream,
        ),
        mk_node(
            "entity:Order",
            ImpactNodeKind::Entity,
            "Order (Aggregate)",
            1,
            ImpactDirection::Downstream,
        ),
        mk_node(
            "endpoint:POST /orders/:id",
            ImpactNodeKind::Endpoint,
            "POST /orders/{id} [v2]",
            2,
            ImpactDirection::Downstream,
        ),
        mk_node(
            "data_contract:urn:odcs:orders",
            ImpactNodeKind::DataContract,
            "orders \"v1\"",
            1,
            ImpactDirection::Downstream,
        ),
        mk_node(
            "screen:checkout",
            ImpactNodeKind::Screen,
            "Checkout <Main>",
            3,
            ImpactDirection::Downstream,
        ),
        mk_node(
            "test:t1",
            ImpactNodeKind::Test,
            "test_orders()",
            2,
            ImpactDirection::Downstream,
        ),
    ]
}

fn seven_layer_report() -> ImpactReport {
    let mut r = ImpactReport {
        schema_version: IMPACT_SCHEMA_VERSION,
        revision: "a".repeat(64),
        projects: vec![],
        selection: ImpactSelection {
            requested: vec!["table:orders".into()],
            resolved: vec!["table:orders".into()],
            base: None,
            base_commit: None,
            direction: ImpactQueryDirection::Downstream,
            max_depth: 4,
            layers: vec![],
        },
        summary: ImpactSummary::default(),
        coverage: ImpactCoverage {
            complete: false,
            analyzers: BTreeMap::from([("graph".into(), "ready".into())]),
            truncated_branches: 1,
            limitations: vec![],
        },
        nodes: sample_nodes(),
        edges: vec![
            ImpactEdge {
                from: "file:src/orders.ts".into(),
                to: "table:orders".into(),
                relation: ImpactEdgeRelation::Writes,
                provenance: EdgeProvenance::SqlLiteral,
                evidence: vec![ImpactEvidence {
                    file: "src/orders.ts".into(),
                    line: Some(42),
                    detail: "UPDATE orders".into(),
                    project: None,
                }],
                evidence_total: 3,
            },
            ImpactEdge {
                from: "screen:checkout".into(),
                to: "endpoint:POST /orders/:id".into(),
                relation: ImpactEdgeRelation::TriggersEndpoint,
                provenance: EdgeProvenance::UiBinding,
                evidence: vec![],
                evidence_total: 0,
            },
        ],
        gaps: vec![
            ImpactGap {
                kind: ImpactGapKind::DynamicSql,
                node_id: Some("file:src/orders.ts".into()),
                layer: Some(ImpactLayer::Data),
                file: Some("src/orders.ts".into()),
                line: Some(99),
                message: "SQL string built dynamically".into(),
                project: None,
            },
            ImpactGap {
                kind: ImpactGapKind::TruncatedDepth,
                node_id: Some("screen:checkout".into()),
                layer: Some(ImpactLayer::Ui),
                file: None,
                line: None,
                message: "Stopped at max_depth=4".into(),
                project: None,
            },
        ],
    };
    r.canonicalize();
    r
}

#[test]
fn text_renderer_orders_all_seven_layers_and_always_shows_gaps() {
    let report = seven_layer_report();
    let text = to_impact_text(&report);
    assert_eq!(text, to_impact_text(&report));
    assert!(text.contains("Status: partial"), "{text}");
    assert!(
        text.contains("7 nodes (1 seeds), 2 edges, 2 gaps, 1 truncated branches"),
        "{text}"
    );

    let headers = [
        "## Data (1)",
        "## Code (1)",
        "## Domain (1)",
        "## Service (1)",
        "## Contract (1)",
        "## UI (1)",
        "## Test (1)",
        "## Gaps & truncated branches (2)",
    ];
    let mut prev = 0;
    for h in headers {
        let pos = text
            .find(h)
            .unwrap_or_else(|| panic!("missing {h} in:\n{text}"));
        assert!(pos >= prev, "out-of-order section {h}");
        prev = pos;
    }
    assert!(text.contains(
        "writes file:src/orders.ts -> table:orders [sql_literal] @ src/orders.ts:42 (+2 more)"
    ));
    assert!(text.contains(
        "[dynamic_sql] SQL string built dynamically (file:src/orders.ts) @ src/orders.ts:99"
    ));
    assert!(text.contains("[truncated_depth] Stopped at max_depth=4"));
    // Single project: no empty `[]` prefix.
    assert!(!text.contains("[] "));
}

#[test]
fn mermaid_renderer_emits_subgraphs_escaped_labels_seeds_and_dashed_gaps() {
    let report = seven_layer_report();
    let mmd = to_impact_mermaid(&report);
    assert_eq!(mmd, to_impact_mermaid(&report));
    assert!(mmd.starts_with("flowchart LR\n"), "{mmd}");
    for sg in [
        "subgraph layer_data[\"Data\"]",
        "subgraph layer_code[\"Code\"]",
        "subgraph layer_domain[\"Domain\"]",
        "subgraph layer_service[\"Service\"]",
        "subgraph layer_contract[\"Contract\"]",
        "subgraph layer_ui[\"UI\"]",
        "subgraph layer_test[\"Test\"]",
        "subgraph gaps[\"Gaps & truncated branches\"]",
    ] {
        assert!(mmd.contains(sg), "missing {sg} in:\n{mmd}");
    }
    assert!(mmd.contains("-->|\"writes [sql_literal]\"|"), "{mmd}");
    assert!(
        mmd.contains("&quot;v1&quot;"),
        "quotes must be escaped:\n{mmd}"
    );
    assert!(
        mmd.contains("&lt;Main&gt;"),
        "angle brackets must be escaped:\n{mmd}"
    );
    assert!(mmd.contains("-.-> g0"), "{mmd}");
    assert!(mmd.contains("classDef seed"), "{mmd}");
    assert!(mmd.contains("classDef gap"), "{mmd}");
    assert!(!mmd.contains("[] "), "{mmd}");
}

#[test]
fn json_renderer_round_trips_deterministically_and_handles_project_set_prefixes() {
    let mut report = seven_layer_report();
    report.projects = vec!["orders-repo".into(), "analytics-repo".into()];
    report.nodes[0].project = Some("orders-repo".into());
    report.nodes[0].id = "orders-repo::table:orders".into();
    report.gaps[0].project = Some("analytics-repo".into());
    report.canonicalize();

    let compact = to_impact_json(&report, false);
    let pretty = to_impact_json(&report, true);
    assert_eq!(compact, to_impact_json(&report, false));
    assert_eq!(
        serde_json::from_str::<ImpactReport>(&compact).unwrap(),
        report
    );
    assert_eq!(
        serde_json::from_str::<ImpactReport>(&pretty).unwrap(),
        report
    );

    let text = to_impact_text(&report);
    assert!(
        text.contains("Projects: orders-repo, analytics-repo"),
        "{text}"
    );
    assert!(text.contains("[analytics-repo] "), "{text}");

    let mmd = to_impact_mermaid(&report);
    assert!(mmd.contains("[orders-repo] orders"), "{mmd}");
    assert!(mmd.contains("[analytics-repo] "), "{mmd}");
}
