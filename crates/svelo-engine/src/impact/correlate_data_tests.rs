//! Unit tests for Ticket 03: Data ↔ Code ↔ Domain correlation and honest gaps.
use crate::impact::correlate_data::{DataCodeDomainInput, correlate_data_code_domain};
use crate::impact::graph_builder::ImpactGraph;
use std::path::PathBuf;
use svelo_core::domain_model::{
    DomainModel, Entity, EntityKind, StateMachine, StateTransition, UseCase, UseCaseKind,
};
use svelo_core::{
    AccessMode, CallAnalysis, CallAnalyzer, CallClass, CallMethod, DbObject, DbObjectKind, Edge,
    EdgeProvenance, Graph, ImpactEdgeRelation, ImpactGapKind, MethodCall, Node, NodeId, NodeKind,
    Ref, ServiceDatastores, ServiceDiagnostic, ServiceEvidence, ServiceTable, ServiceTopology,
    TableAccess, TableColumn, TableForeignKey,
};

fn sev(line: u32, file: &str, desc: &str) -> ServiceEvidence {
    ServiceEvidence {
        file: file.into(),
        pointer: desc.into(),
        line: Some(line),
        description: desc.into(),
    }
}

fn sample_tables() -> Vec<ServiceTable> {
    vec![
        ServiceTable {
            service: "orders-svc".into(),
            name: "orders".into(),
            schema: None,
            columns: vec![
                TableColumn {
                    name: "id".into(),
                    data_type: "bigint".into(),
                    nullable: false,
                },
                TableColumn {
                    name: "status".into(),
                    data_type: "text".into(),
                    nullable: false,
                },
            ],
            primary_key: vec!["id".into()],
            foreign_keys: vec![],
            evidence: vec![
                sev(1, "db/schema.sql", "CREATE TABLE orders"),
                sev(10, "src/Order.cs", "EF Core DbSet<Order>"),
            ],
        },
        ServiceTable {
            service: "billing-svc".into(),
            name: "invoices".into(),
            schema: None,
            columns: vec![TableColumn {
                name: "order_id".into(),
                data_type: "bigint".into(),
                nullable: false,
            }],
            primary_key: vec![],
            foreign_keys: vec![TableForeignKey {
                columns: vec!["order_id".into()],
                referred_schema: None,
                referred_table: "orders".into(),
                referred_columns: vec!["id".into()],
            }],
            evidence: vec![sev(1, "db/invoices.sql", "CREATE TABLE invoices")],
        },
    ]
}

fn sample_services() -> ServiceTopology {
    ServiceTopology {
        datastores: ServiceDatastores {
            tables: sample_tables(),
            objects: vec![DbObject {
                service: "orders-svc".into(),
                kind: DbObjectKind::View,
                schema: None,
                name: "active_orders".into(),
                tables: vec!["orders".into()],
                evidence: vec![sev(1, "db/views.sql", "CREATE VIEW active_orders")],
            }],
            accesses: vec![TableAccess {
                service: "orders-svc".into(),
                table: "orders".into(),
                schema: None,
                mode: AccessMode::Write,
                evidence: (1..=5)
                    .map(|l| sev(l * 10, "src/OrderRepo.cs", "UPDATE orders SET status = @s"))
                    .collect(),
            }],
            ..Default::default()
        },
        diagnostics: vec![
            ServiceDiagnostic {
                file: "src/Dynamic.ts".into(),
                service: Some("orders-svc".into()),
                message: "SQL string is built at run time; the tables it names are unknown.".into(),
            },
            ServiceDiagnostic {
                file: "src/Dynamic.ts".into(),
                service: Some("orders-svc".into()),
                message: "SQL table name is interpolated; the table it names is unknown.".into(),
            },
        ],
        ..Default::default()
    }
}

fn sample_graph() -> Graph {
    Graph {
        schema_version: 1,
        root: "/repo".into(),
        nodes: vec![
            Node {
                id: NodeId(0),
                name: "src/Order.cs".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("csharp".into()),
            },
            Node {
                id: NodeId(1),
                name: "src/OrderRepo.cs".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("csharp".into()),
            },
            Node {
                id: NodeId(2),
                name: "src/Orders/*".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("csharp".into()),
            },
        ],
        edges: vec![
            Edge {
                from: NodeId(1),
                to: NodeId(0),
                refs: vec![Ref {
                    file: "src/OrderRepo.cs".into(),
                    line: 2,
                    raw: "using Orders.Domain;".into(),
                }],
                count: None,
            },
            Edge {
                from: NodeId(2),
                to: NodeId(0),
                refs: vec![],
                count: None,
            },
        ],
        semantic: None,
        review_kpis: None,
    }
}

fn mk_call_site(to_cls: &str, to_m: Option<&str>, res: &str, line: u32) -> MethodCall {
    MethodCall {
        from_class: "Orders.OrderRepo".into(),
        from_method: Some("Orders.OrderRepo#MarkPaid".into()),
        to_class: Some(to_cls.into()),
        to_method: to_m.map(str::to_string),
        target_label: to_cls.into(),
        dispatch: "instance".into(),
        resolution: res.into(),
        file: "src/OrderRepo.cs".into(),
        line,
        column: 9,
        code: "call()".into(),
    }
}

fn sample_calls() -> CallAnalysis {
    let mk_cls = |id: &str, name: &str, file: &str, sups: Vec<String>| CallClass {
        language: Some("csharp".into()),
        id: id.into(),
        name: name.into(),
        package: "Orders".into(),
        file: file.into(),
        graph_node: file.into(),
        line: 5,
        kind: "class".into(),
        is_abstract: Some(false),
        visibility: Some("public".into()),
        supertypes: sups,
        supertype_sites: None,
        declaration_files: None,
    };
    let mk_m = |id: &str, cls: &str, name: &str, file: &str| CallMethod {
        id: id.into(),
        class_id: cls.into(),
        name: name.into(),
        signature: format!("{name}()"),
        file: file.into(),
        line: 12,
        end_line: Some(18),
        is_static: false,
        complexity: None,
    };
    CallAnalysis {
        status: "partial".into(),
        analyzers: vec![CallAnalyzer {
            language: "ts".into(),
            backend: "tsc".into(),
            status: "unavailable".into(),
            files: 0,
            version: None,
            project: None,
            diagnostics: vec![],
        }],
        classes: vec![
            mk_cls("Orders.IOrder", "IOrder", "src/IOrder.cs", vec![]),
            mk_cls(
                "Orders.Order",
                "Order",
                "src/Order.cs",
                vec!["Orders.IOrder".into()],
            ),
            mk_cls("Orders.OrderRepo", "OrderRepo", "src/OrderRepo.cs", vec![]),
        ],
        methods: vec![
            mk_m(
                "Orders.Order#SetPaid",
                "Orders.Order",
                "SetPaid",
                "src/Order.cs",
            ),
            mk_m(
                "Orders.OrderRepo#MarkPaid",
                "Orders.OrderRepo",
                "MarkPaid",
                "src/OrderRepo.cs",
            ),
        ],
        calls: vec![
            mk_call_site("Orders.Order", Some("Orders.Order#SetPaid"), "project", 15),
            mk_call_site("System.Console", None, "external", 16),
        ],
        ..Default::default()
    }
}

fn sample_domain() -> DomainModel {
    DomainModel {
        entities: vec![Entity {
            id: "Order".into(),
            name: "Order".into(),
            kind: EntityKind::AggregateRoot,
            fields: vec![],
            file: "src/Order.cs".into(),
            line: 5,
            source: "csharp".into(),
            module: "Orders".into(),
        }],
        state_machines: vec![StateMachine {
            entity: "Order".into(),
            field: "Status".into(),
            enum_type: "OrderStatus".into(),
            states: vec!["Draft".into(), "Paid".into()],
            initial: Some("Draft".into()),
            transitions: vec![StateTransition {
                from: vec!["Draft".into()],
                to: "Paid".into(),
                method: "Order.SetPaid".into(),
                guard: None,
                events: vec!["OrderPaid".into()],
                file: "src/Order.cs".into(),
                line: 12,
            }],
        }],
        use_cases: vec![UseCase {
            id: "PayOrderUseCase".into(),
            name: "PayOrderUseCase".into(),
            kind: UseCaseKind::Command,
            request: Some("PayOrderCommand".into()),
            calls: vec!["Order.SetPaid".into()],
            file: "src/PayOrderUseCase.cs".into(),
            line: 8,
            source: "csharp".into(),
        }],
        ..Default::default()
    }
}

#[test]
fn correlates_data_code_and_domain_with_bounded_evidence() {
    let services = sample_services();
    let graph = sample_graph();
    let calls = sample_calls();
    let domain = sample_domain();
    let mut out = ImpactGraph::new(None);
    correlate_data_code_domain(
        &mut out,
        &DataCodeDomainInput {
            graph: Some(&graph),
            calls: Some(&calls),
            services: Some(&services),
            domain: Some(&domain),
            node_files: None,
        },
    );

    // Data ↔ Data: columns, FK (table & column), view.
    let to_orders = out.edges_to("table:orders");
    assert!(
        to_orders
            .iter()
            .any(|e| e.from == "table:invoices" && e.relation == ImpactEdgeRelation::ForeignKey)
    );
    assert!(to_orders.iter().any(
        |e| e.from == "db_object:view:active_orders" && e.provenance == EdgeProvenance::SqlDdl
    ));
    assert!(
        out.edges_to("column:orders.status")
            .iter()
            .any(|e| e.from == "table:orders")
    );
    assert!(
        out.edges_to("column:orders.id")
            .iter()
            .any(|e| e.from == "column:invoices.order_id")
    );

    // Data ↔ Code/Service: DDL, ORM, SQL literal with bounded evidence (<=3) and exact total (5).
    assert!(
        to_orders
            .iter()
            .any(|e| e.from == "file:db/schema.sql" && e.provenance == EdgeProvenance::SqlDdl)
    );
    assert!(
        to_orders
            .iter()
            .any(|e| e.from == "file:src/Order.cs" && e.provenance == EdgeProvenance::OrmMapping)
    );
    let write_edge = to_orders
        .iter()
        .find(|e| e.from == "file:src/OrderRepo.cs" && e.relation == ImpactEdgeRelation::Writes)
        .expect("sql write edge");
    assert_eq!(write_edge.provenance, EdgeProvenance::SqlLiteral);
    assert_eq!(write_edge.evidence.len(), 3);
    assert_eq!(write_edge.evidence_total, 5);
    assert!(write_edge.evidence[0].detail.contains("access_mode=write"));

    // Code ↔ Code: static imports (no `/*`), project calls, subtypes; external calls skipped.
    assert!(out.node_index("file:src/Orders/*").is_none());
    assert!(
        out.edges_to("file:src/Order.cs")
            .iter()
            .any(|e| e.from == "file:src/OrderRepo.cs"
                && e.provenance == EdgeProvenance::StaticImport)
    );
    assert!(
        out.edges_to("symbol:Orders.Order#SetPaid")
            .iter()
            .any(|e| e.from == "symbol:Orders.OrderRepo#MarkPaid"
                && e.provenance == EdgeProvenance::CompilerCall)
    );
    assert!(
        out.edges_to("symbol:Orders.IOrder").iter().any(
            |e| e.from == "symbol:Orders.Order" && e.relation == ImpactEdgeRelation::Implements
        )
    );
    assert!(out.node_index("symbol:System.Console").is_none());

    // Domain: Entity ↔ Table, StateTransition ↔ Entity, UseCase ↔ StateTransition.
    assert!(
        to_orders
            .iter()
            .any(|e| e.from == "entity:Order" && e.relation == ImpactEdgeRelation::MapsEntity)
    );
    assert!(
        out.edges_to("entity:Order")
            .iter()
            .any(|e| e.from == "state_transition:Order:Order.SetPaid->Paid")
    );
    assert!(
        out.edges_to("state_transition:Order:Order.SetPaid->Paid")
            .iter()
            .any(|e| e.from == "use_case:PayOrderUseCase")
    );
}

#[test]
fn emits_all_four_honest_data_and_code_gaps() {
    let services = sample_services();
    let graph = sample_graph();
    let calls = sample_calls();
    let mut out = ImpactGraph::new(None);
    correlate_data_code_domain(
        &mut out,
        &DataCodeDomainInput {
            graph: Some(&graph),
            calls: Some(&calls),
            services: Some(&services),
            domain: None,
            node_files: None,
        },
    );
    let kinds: Vec<ImpactGapKind> = out.gaps.iter().map(|g| g.kind).collect();
    assert!(
        kinds.contains(&ImpactGapKind::ColumnLevelConservative),
        "{kinds:?}"
    );
    assert!(kinds.contains(&ImpactGapKind::MissingCompiler), "{kinds:?}");
    assert!(kinds.contains(&ImpactGapKind::DynamicSql), "{kinds:?}");
    assert!(kinds.contains(&ImpactGapKind::NonLiteralTable), "{kinds:?}");
}

#[test]
fn unread_fixtures_directory_covers_early_exits() {
    let unread = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/cross-layer-impact/03/unread");
    for expected in [
        "dynamic_sql.ts",
        "non_literal_table.ts",
        "column_conservative.sql",
        "missing_compiler.ts",
    ] {
        assert!(
            unread.join(expected).is_file(),
            "missing unread fixture {expected}"
        );
    }
    // Analyzing with graph only and no CallAnalysis must emit MissingCompiler.
    let graph = sample_graph();
    let mut out = ImpactGraph::new(None);
    correlate_data_code_domain(
        &mut out,
        &DataCodeDomainInput {
            graph: Some(&graph),
            ..Default::default()
        },
    );
    assert!(
        out.gaps
            .iter()
            .any(|g| g.kind == ImpactGapKind::MissingCompiler)
    );
}
