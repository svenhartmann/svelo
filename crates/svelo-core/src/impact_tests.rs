//! Unit tests for the cross-layer impact data model and target parser (ADR 0028).
use crate::impact::{
    EdgeProvenance, IMPACT_SCHEMA_VERSION, ImpactCoverage, ImpactDirection, ImpactEdge,
    ImpactEdgeRelation, ImpactEvidence, ImpactGap, ImpactGapKind, ImpactLayer, ImpactNode,
    ImpactNodeKind, ImpactQueryDirection, ImpactReport, ImpactSelection, ImpactTarget,
};
use std::collections::BTreeMap;

#[test]
fn impact_layer_ordering_and_snake_case_serde() {
    let expected = [
        (ImpactLayer::Data, "data"),
        (ImpactLayer::Code, "code"),
        (ImpactLayer::Domain, "domain"),
        (ImpactLayer::Service, "service"),
        (ImpactLayer::Contract, "contract"),
        (ImpactLayer::Ui, "ui"),
        (ImpactLayer::Test, "test"),
    ];
    assert_eq!(ImpactLayer::ALL.len(), 7);
    for (idx, (layer, name)) in expected.iter().enumerate() {
        assert_eq!(ImpactLayer::ALL[idx], *layer);
        assert_eq!(layer.as_str(), *name);
        assert_eq!(ImpactLayer::parse_name(name).unwrap(), *layer);
        let json = serde_json::to_string(layer).unwrap();
        assert_eq!(json, format!("\"{name}\""));
        assert_eq!(serde_json::from_str::<ImpactLayer>(&json).unwrap(), *layer);
    }
    assert!(ImpactLayer::Data < ImpactLayer::Code);
    assert!(ImpactLayer::Code < ImpactLayer::Domain);
    assert!(ImpactLayer::Ui < ImpactLayer::Test);
    assert!(ImpactLayer::parse_name("unknown").is_err());
}

#[test]
fn edge_provenance_has_all_fifteen_snake_case_values() {
    let expected = [
        (EdgeProvenance::StaticImport, "static_import"),
        (EdgeProvenance::CompilerCall, "compiler_call"),
        (EdgeProvenance::SqlDdl, "sql_ddl"),
        (EdgeProvenance::SqlLiteral, "sql_literal"),
        (EdgeProvenance::OrmMapping, "orm_mapping"),
        (EdgeProvenance::ApiContract, "api_contract"),
        (EdgeProvenance::GraphqlContract, "graphql_contract"),
        (EdgeProvenance::EventChain, "event_chain"),
        (EdgeProvenance::ServiceConfig, "service_config"),
        (EdgeProvenance::ServiceRoute, "service_route"),
        (EdgeProvenance::UiBinding, "ui_binding"),
        (EdgeProvenance::AccessPolicy, "access_policy"),
        (EdgeProvenance::OdcsContract, "odcs_contract"),
        (EdgeProvenance::SemanticModel, "semantic_model"),
        (EdgeProvenance::TestLink, "test_link"),
    ];
    assert_eq!(EdgeProvenance::ALL.len(), 15);
    for (idx, (prov, name)) in expected.iter().enumerate() {
        assert_eq!(EdgeProvenance::ALL[idx], *prov);
        let json = serde_json::to_string(prov).unwrap();
        assert_eq!(json, format!("\"{name}\""));
        assert_eq!(
            serde_json::from_str::<EdgeProvenance>(&json).unwrap(),
            *prov
        );
    }
}

#[test]
fn gap_kind_has_all_thirteen_values_and_marks_truncated_branches() {
    let expected = [
        (ImpactGapKind::TruncatedDepth, "truncated_depth", true),
        (ImpactGapKind::TruncatedBudget, "truncated_budget", true),
        (ImpactGapKind::MissingCompiler, "missing_compiler", false),
        (ImpactGapKind::DynamicSql, "dynamic_sql", false),
        (ImpactGapKind::NonLiteralTable, "non_literal_table", false),
        (ImpactGapKind::UnresolvedTarget, "unresolved_target", false),
        (ImpactGapKind::ExternalService, "external_service", true),
        (ImpactGapKind::ExternalRepo, "external_repo", true),
        (ImpactGapKind::UnmappedTests, "unmapped_tests", false),
        (ImpactGapKind::StaleEvidence, "stale_evidence", false),
        (ImpactGapKind::PartialExtractor, "partial_extractor", false),
        (
            ImpactGapKind::ColumnLevelConservative,
            "column_level_conservative",
            false,
        ),
        (ImpactGapKind::AmbiguousSymbol, "ambiguous_symbol", false),
    ];
    assert_eq!(ImpactGapKind::ALL.len(), 13);
    for (idx, (kind, name, trunc)) in expected.iter().enumerate() {
        assert_eq!(ImpactGapKind::ALL[idx], *kind);
        assert_eq!(kind.is_truncated_branch(), *trunc);
        let json = serde_json::to_string(kind).unwrap();
        assert_eq!(json, format!("\"{name}\""));
        assert_eq!(serde_json::from_str::<ImpactGapKind>(&json).unwrap(), *kind);
    }
}

#[test]
fn target_parse_supports_all_nine_prefixes_and_unprefixed() {
    assert_eq!(
        ImpactTarget::parse("table:Public.\"Orders\"").unwrap(),
        ImpactTarget::Table {
            schema: Some("public".into()),
            name: "orders".into(),
        }
    );
    assert_eq!(
        ImpactTarget::parse("table:Orders").unwrap().canonical_id(),
        "table:orders"
    );
    assert_eq!(
        ImpactTarget::parse("column:Sales.Orders.Status").unwrap(),
        ImpactTarget::Column {
            schema: Some("sales".into()),
            table: "orders".into(),
            column: "status".into(),
        }
    );
    assert_eq!(
        ImpactTarget::parse("column:orders.status")
            .unwrap()
            .canonical_id(),
        "column:orders.status"
    );
    assert_eq!(
        ImpactTarget::parse("file:src/orders/Order.cs").unwrap(),
        ImpactTarget::File("src/orders/Order.cs".into())
    );
    assert_eq!(
        ImpactTarget::parse("symbol:Order.SetPaid").unwrap(),
        ImpactTarget::Symbol("Order.SetPaid".into())
    );
    assert_eq!(
        ImpactTarget::parse("service:billing-api").unwrap(),
        ImpactTarget::Service("billing-api".into())
    );
    assert_eq!(
        ImpactTarget::parse("endpoint:post /Orders/:id?expand=true").unwrap(),
        ImpactTarget::Endpoint {
            method: Some("POST".into()),
            path: "/orders/{}".into(),
        }
    );
    assert_eq!(
        ImpactTarget::parse("endpoint:/api/v1/Orders/{orderId}")
            .unwrap()
            .canonical_id(),
        "endpoint:/api/v1/orders/{}"
    );
    assert_eq!(
        ImpactTarget::parse("event:OrderPlaced").unwrap(),
        ImpactTarget::Event("OrderPlaced".into())
    );
    assert_eq!(
        ImpactTarget::parse("screen:/checkout").unwrap(),
        ImpactTarget::Screen("/checkout".into())
    );
    assert_eq!(
        ImpactTarget::parse("contract:urn:datacontract:shop:orders").unwrap(),
        ImpactTarget::Contract("urn:datacontract:shop:orders".into())
    );
    assert_eq!(
        ImpactTarget::parse("orders").unwrap(),
        ImpactTarget::Unprefixed("orders".into())
    );
    // Unrecognized colon prefix stays Unprefixed (e.g. a bare URN or symbol).
    assert_eq!(
        ImpactTarget::parse("urn:datacontract:shop:orders").unwrap(),
        ImpactTarget::Unprefixed("urn:datacontract:shop:orders".into())
    );
}

#[test]
fn target_parse_rejects_invalid_and_unsafe_inputs() {
    let oversized = "a".repeat(1025);
    let invalid = [
        "",
        "   ",
        oversized.as_str(),
        "table:orders\0",
        "table:orders\n",
        "table:",
        "table:a.b.c",
        "table:.orders",
        "column:",
        "column:orders",
        "column:a.b.c.d",
        "column:orders.",
        "file:",
        "file:/etc/passwd",
        "file:../secret.rs",
        "file:src/../secret.rs",
        "file:src\\orders.rs",
        "file:C:orders.rs",
        "file:./src/a.rs",
        "symbol:   ",
        "service:",
        "endpoint:",
        "endpoint:POST",
        "endpoint:123 /orders",
        "endpoint:GET /a /b",
        "event:",
        "screen:",
        "contract:",
    ];
    for raw in invalid {
        assert!(
            ImpactTarget::parse(raw).is_err(),
            "expected error for invalid target {raw:?}"
        );
    }
}

#[test]
fn query_direction_defaults_to_downstream_and_parses_names() {
    assert_eq!(
        ImpactQueryDirection::default(),
        ImpactQueryDirection::Downstream
    );
    assert_eq!(
        ImpactQueryDirection::parse_name("downstream").unwrap(),
        ImpactQueryDirection::Downstream
    );
    assert_eq!(
        ImpactQueryDirection::parse_name("UPSTREAM").unwrap(),
        ImpactQueryDirection::Upstream
    );
    assert_eq!(
        ImpactQueryDirection::parse_name("both").unwrap(),
        ImpactQueryDirection::Both
    );
    assert!(ImpactQueryDirection::parse_name("sideways").is_err());
}

#[test]
fn report_canonicalizes_deterministically_and_round_trips_json() {
    let mut report = ImpactReport {
        schema_version: IMPACT_SCHEMA_VERSION,
        revision: "a".repeat(64),
        projects: vec![],
        selection: ImpactSelection {
            requested: vec!["table:orders".into()],
            resolved: vec!["table:orders".into(), "table:orders".into()],
            base: None,
            base_commit: None,
            direction: ImpactQueryDirection::Downstream,
            max_depth: 4,
            layers: vec![ImpactLayer::Ui, ImpactLayer::Data, ImpactLayer::Data],
        },
        summary: Default::default(),
        coverage: ImpactCoverage {
            complete: true,
            analyzers: BTreeMap::from([("graph".into(), "ready".into())]),
            truncated_branches: 0,
            limitations: vec![],
        },
        nodes: vec![
            ImpactNode {
                id: "screen:checkout".into(),
                kind: ImpactNodeKind::Screen,
                layer: ImpactLayer::Ui,
                label: "Checkout".into(),
                depth: 2,
                direction: ImpactDirection::Downstream,
                project: None,
                file: Some("ui/Checkout.tsx".into()),
                line: Some(12),
                metadata: BTreeMap::new(),
            },
            ImpactNode {
                id: "table:orders".into(),
                kind: ImpactNodeKind::Table,
                layer: ImpactLayer::Data,
                label: "orders".into(),
                depth: 0,
                direction: ImpactDirection::Seed,
                project: None,
                file: None,
                line: None,
                metadata: BTreeMap::new(),
            },
            ImpactNode {
                id: "file:src/orders.ts".into(),
                kind: ImpactNodeKind::File,
                layer: ImpactLayer::Code,
                label: "src/orders.ts".into(),
                depth: 1,
                direction: ImpactDirection::Downstream,
                project: None,
                file: Some("src/orders.ts".into()),
                line: None,
                metadata: BTreeMap::new(),
            },
        ],
        edges: vec![ImpactEdge {
            from: "file:src/orders.ts".into(),
            to: "table:orders".into(),
            relation: ImpactEdgeRelation::Reads,
            provenance: EdgeProvenance::SqlLiteral,
            evidence: vec![
                ImpactEvidence {
                    file: "src/orders.ts".into(),
                    line: Some(30),
                    detail: "SELECT * FROM orders".into(),
                    project: None,
                },
                ImpactEvidence {
                    file: "src/orders.ts".into(),
                    line: Some(10),
                    detail: "SELECT id FROM orders".into(),
                    project: None,
                },
                ImpactEvidence {
                    file: "src/orders.ts".into(),
                    line: Some(40),
                    detail: "SELECT status FROM orders".into(),
                    project: None,
                },
                ImpactEvidence {
                    file: "src/orders.ts".into(),
                    line: Some(20),
                    detail: "SELECT total FROM orders".into(),
                    project: None,
                },
            ],
            evidence_total: 4,
        }],
        gaps: vec![
            ImpactGap {
                kind: ImpactGapKind::UnmappedTests,
                node_id: None,
                layer: Some(ImpactLayer::Test),
                file: None,
                line: None,
                message: "No JUnit test mapping imported".into(),
                project: None,
            },
            ImpactGap {
                kind: ImpactGapKind::TruncatedDepth,
                node_id: Some("screen:checkout".into()),
                layer: Some(ImpactLayer::Ui),
                file: None,
                line: None,
                message: "Reached max_depth=2".into(),
                project: None,
            },
        ],
    };

    report.canonicalize();

    assert_eq!(report.nodes[0].id, "table:orders");
    assert_eq!(report.nodes[1].id, "file:src/orders.ts");
    assert_eq!(report.nodes[2].id, "screen:checkout");
    assert_eq!(report.edges[0].evidence.len(), 3);
    assert_eq!(report.edges[0].evidence[0].line, Some(10));
    assert_eq!(report.edges[0].evidence_total, 4);
    assert_eq!(report.gaps[0].kind, ImpactGapKind::TruncatedDepth);
    assert_eq!(report.gaps[1].kind, ImpactGapKind::UnmappedTests);
    assert_eq!(report.summary.seeds, 1);
    assert_eq!(report.summary.nodes, 3);
    assert_eq!(report.summary.edges, 1);
    assert_eq!(report.summary.gaps, 2);
    assert_eq!(report.summary.max_depth_reached, 2);
    assert_eq!(report.coverage.truncated_branches, 1);
    assert!(!report.coverage.complete);

    let json = serde_json::to_string(&report).unwrap();
    // Optional / empty fields are omitted (`skip_serializing_if`).
    assert!(!json.contains("\"projects\""));
    assert!(!json.contains("\"base\""));
    assert!(!json.contains("\"metadata\""));
    let back: ImpactReport = serde_json::from_str(&json).unwrap();
    assert_eq!(report, back);
}
