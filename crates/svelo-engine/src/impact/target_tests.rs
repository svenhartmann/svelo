//! Unit tests for Ticket 02: target resolution, disambiguation, lookalikes and Git-diff seeds.
use crate::api_contracts::{ApiContract, ApiContractReport, ApiOperation};
use crate::change_context::DiffSelection;
use crate::impact::target::{
    ImpactOptions, TargetUniverse, resolve_diff_selection, resolve_git_diff_seeds, resolve_targets,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use svelo_core::domain_model::{
    DomainEvent, DomainModel, Entity, EntityKind, IntegrationEvent, Publisher, UseCase, UseCaseKind,
};
use svelo_core::{
    AccessMode, AccessState, CallAnalysis, CallClass, CallMethod, DataContract, DataContractObject,
    DataContractProperty, DataContractReport, EndpointAccess, Graph, ImpactGapKind, ImpactNodeKind,
    ImpactTarget, Node, NodeId, NodeKind, Screen, ScreenKind, SemanticDataset, SemanticField,
    SemanticModel, SemanticModelReport, Service, ServiceDatastores, ServiceEvidence, ServiceRoute,
    ServiceTable, ServiceTopology, TableAccess, TableColumn, TableForeignKey, UiFlow,
};
use svelo_services::{GraphqlContract, GraphqlReport};

struct FixtureModels {
    graph: Graph,
    calls: CallAnalysis,
    services: ServiceTopology,
    domain: DomainModel,
    ui_flow: UiFlow,
    contracts: ApiContractReport,
    graphql: GraphqlReport,
}

impl FixtureModels {
    fn build() -> Self {
        Self {
            graph: Self::graph(),
            calls: Self::calls(),
            services: Self::services(),
            domain: Self::domain(),
            ui_flow: Self::ui_flow(),
            contracts: Self::contracts(),
            graphql: Self::graphql(),
        }
    }

    fn universe(&self) -> TargetUniverse<'_> {
        TargetUniverse {
            graph: Some(&self.graph),
            calls: Some(&self.calls),
            services: Some(&self.services),
            domain: Some(&self.domain),
            ui_flow: Some(&self.ui_flow),
            contracts: Some(&self.contracts),
            graphql: Some(&self.graphql),
            source_nodes: None,
        }
    }

    fn graph() -> Graph {
        Graph {
            schema_version: 1,
            root: "/repo".into(),
            nodes: vec![
                Node {
                    id: NodeId(0),
                    name: "src/orders.ts".into(),
                    kind: NodeKind::File,
                    parent: None,
                    lang: Some("ts".into()),
                },
                Node {
                    id: NodeId(1),
                    name: "src/billing/*".into(),
                    kind: NodeKind::File,
                    parent: None,
                    lang: Some("ts".into()),
                },
            ],
            edges: vec![],
            semantic: None,
            review_kpis: None,
        }
    }

    fn calls() -> CallAnalysis {
        let mk_class = |pkg: &str| CallClass {
            language: Some("csharp".into()),
            id: format!("{pkg}.Order"),
            name: "Order".into(),
            package: pkg.into(),
            file: format!("src/{pkg}/Order.cs"),
            graph_node: format!("{pkg}/Order.cs"),
            line: 5,
            kind: "class".into(),
            is_abstract: Some(false),
            visibility: Some("public".into()),
            supertypes: vec![],
            supertype_sites: None,
            declaration_files: None,
        };
        CallAnalysis {
            status: "ready".into(),
            classes: vec![mk_class("Billing"), mk_class("Shipping")],
            methods: vec![CallMethod {
                id: "Billing.Order#SetPaid".into(),
                class_id: "Billing.Order".into(),
                name: "SetPaid".into(),
                signature: "SetPaid()".into(),
                file: "src/Billing/Order.cs".into(),
                line: 14,
                end_line: Some(20),
                is_static: false,
                complexity: None,
            }],
            ..Default::default()
        }
    }

    fn datastores() -> ServiceDatastores {
        ServiceDatastores {
            tables: vec![
                ServiceTable {
                    service: "orders".into(),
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
                    evidence: vec![ServiceEvidence {
                        file: "orders/schema.sql".into(),
                        pointer: "CREATE TABLE orders".into(),
                        line: Some(1),
                        description: "ddl".into(),
                    }],
                },
                ServiceTable {
                    service: "billing-api".into(),
                    name: "invoices".into(),
                    schema: None,
                    columns: vec![TableColumn {
                        name: "id".into(),
                        data_type: "bigint".into(),
                        nullable: false,
                    }],
                    primary_key: vec!["id".into()],
                    foreign_keys: vec![TableForeignKey {
                        columns: vec!["order_id".into()],
                        referred_schema: None,
                        referred_table: "orders".into(),
                        referred_columns: vec!["id".into()],
                    }],
                    evidence: vec![],
                },
            ],
            accesses: vec![TableAccess {
                service: "orders".into(),
                table: "orders".into(),
                schema: None,
                mode: AccessMode::Read,
                evidence: vec![],
            }],
            ..Default::default()
        }
    }

    fn services() -> ServiceTopology {
        let mk_svc = |id: &str, name: &str| Service {
            id: id.into(),
            name: name.into(),
            compose_file: "docker-compose.yml".into(),
            build_context: Some(name.into()),
            networks: vec![],
            profiles: vec![],
            project: None,
        };
        ServiceTopology {
            services: vec![mk_svc("orders", "orders"), mk_svc("billing-api", "billing")],
            routes: vec![ServiceRoute {
                service: "orders".into(),
                method: "GET".into(),
                path: "/orders".into(),
                file: "orders/routes.ts".into(),
                line: 12,
                steps: vec![],
                failures: vec![],
                catches: false,
            }],
            datastores: Self::datastores(),
            data_contracts: Self::odcs(),
            semantic_models: Self::ossie(),
            ..Default::default()
        }
    }

    fn odcs() -> DataContractReport {
        DataContractReport {
            contracts: vec![DataContract {
                id: "urn:datacontract:shop:orders".into(),
                name: "orders-contract".into(),
                api_version: "v3.2.0".into(),
                file: "contracts/orders.odcs.yaml".into(),
                line: 1,
                sha256: "abc".into(),
                objects: vec![DataContractObject {
                    name: "orders".into(),
                    physical_name: Some("orders".into()),
                    line: 10,
                    properties: vec![DataContractProperty {
                        name: "currency".into(),
                        line: 15,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn ossie() -> SemanticModelReport {
        SemanticModelReport {
            models: vec![SemanticModel {
                name: "sales".into(),
                version: "1.0".into(),
                file: "osi/sales.yaml".into(),
                line: 1,
                sha256: "def".into(),
                datasets: vec![SemanticDataset {
                    name: "orders_ds".into(),
                    source: "shop.orders".into(),
                    table: "orders".into(),
                    line: 6,
                    fields: vec![SemanticField {
                        name: "gross_total".into(),
                        line: 9,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn domain() -> DomainModel {
        DomainModel {
            entities: vec![Entity {
                id: "InvoiceEntity".into(),
                name: "InvoiceEntity".into(),
                kind: EntityKind::AggregateRoot,
                fields: vec![],
                file: "src/Invoice.cs".into(),
                line: 3,
                source: "csharp".into(),
                module: "Billing".into(),
            }],
            use_cases: vec![UseCase {
                id: "PayOrderHandler".into(),
                name: "PayOrderHandler".into(),
                kind: UseCaseKind::Command,
                request: Some("PayOrderCommand".into()),
                calls: vec!["Order.SetPaid".into()],
                file: "src/PayOrder.cs".into(),
                line: 7,
                source: "csharp".into(),
            }],
            events: vec![DomainEvent {
                type_name: "OrderPlaced".into(),
                raised_by: vec!["Order.Create".into()],
                handled_by: vec!["SendConfirmation".into()],
                source: "csharp".into(),
            }],
            integration_events: vec![IntegrationEvent {
                type_name: "OrderPaidIntegrationEvent".into(),
                published_by: vec![Publisher {
                    by: "PayOrderHandler.Handle".into(),
                    service: "orders".into(),
                    file: "src/PayOrder.cs".into(),
                    line: 22,
                }],
                handled_by: vec![],
                source: "csharp".into(),
            }],
            ..Default::default()
        }
    }

    fn ui_flow() -> UiFlow {
        UiFlow {
            screens: vec![Screen {
                id: "checkout-screen".into(),
                name: "Checkout".into(),
                kind: ScreenKind::Page,
                route: Some("/checkout/:id".into()),
                application: Some("web".into()),
                file: "web/Checkout.tsx".into(),
                line: 10,
                access: AccessState::Undeclared,
                weak: false,
                source: "react".into(),
            }],
            endpoints: vec![EndpointAccess {
                method: "POST".into(),
                path: "/checkout".into(),
                access: AccessState::Undeclared,
                application: Some("orders".into()),
                file: "orders/checkout.ts".into(),
                line: 25,
                source: "express".into(),
                handler: Some("CheckoutController.create".into()),
                sends: vec![],
            }],
            ..Default::default()
        }
    }

    fn contracts() -> ApiContractReport {
        ApiContractReport {
            schema_version: 1,
            status: "ready".into(),
            contracts: vec![ApiContract {
                provider: "billing-api".into(),
                mapped_service: true,
                source_path: "openapi/billing.yaml".into(),
                source_sha256: "123".into(),
                source_status: "unchanged_since_import".into(),
                openapi: "3.1.0".into(),
                imported_at_unix: 1,
                operations: vec![ApiOperation {
                    id: "DELETE /invoices/{id}".into(),
                    operation_id: Some("deleteInvoice".into()),
                    pointer: "/paths/~1invoices~1{id}/delete".into(),
                    required_parameters: vec![],
                    request_fingerprint: String::new(),
                    response_fingerprint: String::new(),
                    request_references: vec![],
                    response_references: vec![],
                }],
                usages: vec![],
                usage_path: None,
                usage_sha256: None,
                usage_status: "not_imported".into(),
                configured_callers: vec![],
                comparison_status: "no_baseline".into(),
                previous_imported_at_unix: None,
                changes: vec![],
                diagnostics: vec![],
            }],
            diagnostics: vec![],
            limitations: vec![],
            graphql: None,
            data_contracts: None,
        }
    }

    fn graphql() -> GraphqlReport {
        GraphqlReport {
            status: "ready".into(),
            schemas: vec![GraphqlContract {
                provider: Some("catalog".into()),
                files: vec!["catalog/schema.graphql".into()],
                sha256: "gql".into(),
                operations: vec!["Query.orderById".into()],
                types: BTreeMap::new(),
                directives: vec![],
            }],
            links: vec![],
            unresolved: vec![],
            comparison_status: "no_baseline".into(),
            changes: vec![],
            diagnostics: vec![],
            limitations: vec![],
        }
    }
}

#[test]
fn resolves_all_nine_explicit_prefixes_including_odcs_and_ossie() {
    let models = FixtureModels::build();
    let u = models.universe();
    let cases = [
        ("table:orders", "table:orders", ImpactNodeKind::Table),
        (
            "column:orders.status",
            "column:orders.status",
            ImpactNodeKind::Column,
        ),
        (
            "column:orders.currency",
            "column:orders.currency",
            ImpactNodeKind::Column,
        ),
        (
            "column:orders.gross_total",
            "column:orders.gross_total",
            ImpactNodeKind::Column,
        ),
        (
            "file:src/orders.ts",
            "file:src/orders.ts",
            ImpactNodeKind::File,
        ),
        (
            "symbol:Billing.Order",
            "symbol:Billing.Order",
            ImpactNodeKind::Symbol,
        ),
        (
            "symbol:InvoiceEntity",
            "entity:InvoiceEntity",
            ImpactNodeKind::Entity,
        ),
        (
            "symbol:PayOrderHandler",
            "use_case:PayOrderHandler",
            ImpactNodeKind::UseCase,
        ),
        (
            "service:billing-api",
            "service:billing-api",
            ImpactNodeKind::Service,
        ),
        (
            "endpoint:GET /orders",
            "endpoint:GET /orders",
            ImpactNodeKind::Endpoint,
        ),
        (
            "endpoint:POST /checkout",
            "endpoint:POST /checkout",
            ImpactNodeKind::Endpoint,
        ),
        (
            "endpoint:DELETE /invoices/:id",
            "endpoint:DELETE /invoices/{}",
            ImpactNodeKind::Endpoint,
        ),
        (
            "event:OrderPlaced",
            "event:OrderPlaced",
            ImpactNodeKind::Event,
        ),
        (
            "screen:/checkout/:orderId",
            "screen:checkout-screen",
            ImpactNodeKind::Screen,
        ),
        (
            "contract:urn:datacontract:shop:orders",
            "data_contract:urn:datacontract:shop:orders",
            ImpactNodeKind::DataContract,
        ),
        (
            "contract:sales.orders_ds",
            "semantic_dataset:sales.orders_ds",
            ImpactNodeKind::SemanticDataset,
        ),
        (
            "contract:Query.orderById",
            "graphql_operation:catalog:Query.orderById",
            ImpactNodeKind::GraphqlOperation,
        ),
    ];
    for (raw, expected_id, expected_kind) in cases {
        let parsed = ImpactTarget::parse(raw).unwrap();
        let resolved = resolve_targets(&u, &[parsed]).unwrap();
        assert_eq!(resolved.len(), 1, "raw={raw}");
        assert_eq!(resolved[0].id, expected_id, "raw={raw}");
        assert_eq!(resolved[0].kind, expected_kind, "raw={raw}");
    }
}

#[test]
fn unprefixed_resolves_unique_and_rejects_ambiguous_with_all_candidates() {
    let models = FixtureModels::build();
    let u = models.universe();
    let file = resolve_targets(&u, &[ImpactTarget::parse("src/orders.ts").unwrap()]).unwrap();
    assert_eq!(file[0].id, "file:src/orders.ts");

    let ev = resolve_targets(&u, &[ImpactTarget::parse("OrderPlaced").unwrap()]).unwrap();
    assert_eq!(ev[0].id, "event:OrderPlaced");

    let err = resolve_targets(&u, &[ImpactTarget::parse("orders").unwrap()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("ambiguous"), "{err}");
    assert!(err.contains("service:orders"), "{err}");
    assert!(err.contains("table:orders"), "{err}");

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/cross-layer-impact/02/ambiguous");
    let topo = svelo_services::analyze_services(&fixture).unwrap();
    let disk_u = TargetUniverse {
        services: Some(&topo),
        ..Default::default()
    };
    let disk_err = resolve_targets(&disk_u, &[ImpactTarget::parse("orders").unwrap()])
        .unwrap_err()
        .to_string();
    assert!(
        disk_err.contains("service:docker-compose.yml::orders"),
        "{disk_err}"
    );
    assert!(disk_err.contains("table:orders"), "{disk_err}");
}

#[test]
fn lookalike_targets_never_cross_match_and_ambiguous_symbols_fail() {
    let models = FixtureModels::build();
    let u = models.universe();

    let err = resolve_targets(&u, &[ImpactTarget::parse("endpoint:POST /orders").unwrap()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("unresolved"), "{err}");

    let col = resolve_targets(&u, &[ImpactTarget::parse("column:orders.id").unwrap()]).unwrap();
    assert_eq!(col[0].id, "column:orders.id");
    assert!(
        resolve_targets(
            &u,
            &[ImpactTarget::parse("column:invoices.status").unwrap()]
        )
        .is_err()
    );

    let sym_err = resolve_targets(&u, &[ImpactTarget::parse("symbol:Order").unwrap()])
        .unwrap_err()
        .to_string();
    assert!(sym_err.contains("ambiguous"), "{sym_err}");
    assert!(sym_err.contains("symbol:Billing.Order"), "{sym_err}");
    assert!(sym_err.contains("symbol:Shipping.Order"), "{sym_err}");
    assert!(resolve_targets(&u, &[ImpactTarget::parse("file:src/billing/*").unwrap()]).is_err());
}

#[test]
fn git_diff_seeds_handle_deleted_and_unmapped_files_as_gaps() {
    let models = FixtureModels::build();
    let u = models.universe();
    let diff = DiffSelection {
        commit: "0".repeat(40),
        files: BTreeMap::from([
            ("src/orders.ts".into(), "M".into()),
            ("src/deleted.ts".into(), "D".into()),
            ("README.md".into(), "M".into()),
        ]),
    };
    let res = resolve_diff_selection(&diff, &u);
    assert_eq!(res.seeds.len(), 1);
    assert_eq!(res.seeds[0].id, "file:src/orders.ts");
    assert_eq!(res.gaps.len(), 2);
    assert!(
        res.gaps
            .iter()
            .all(|g| g.kind == ImpactGapKind::UnresolvedTarget)
    );
    assert!(
        res.gaps
            .iter()
            .any(|g| g.file.as_deref() == Some("src/deleted.ts"))
    );
    assert!(
        res.gaps
            .iter()
            .any(|g| g.file.as_deref() == Some("README.md"))
    );
}

#[test]
fn git_diff_seeds_reads_real_git_repo_without_mutating_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.ts"), "export const a = 1;\n").unwrap();
    std::fs::write(root.join("src/b.ts"), "export const b = 2;\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "test@example.com"],
        &["config", "user.name", "Test"],
        &["add", "."],
        &["commit", "-q", "-m", "initial"],
    ] {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(root.join("src/a.ts"), "export const a = 42;\n").unwrap();
    std::fs::remove_file(root.join("src/b.ts")).unwrap();
    std::fs::write(root.join("notes.md"), "docs\n").unwrap();

    let graph = Graph {
        schema_version: 1,
        root: root.display().to_string(),
        nodes: vec![Node {
            id: NodeId(0),
            name: "a.ts".into(),
            kind: NodeKind::File,
            parent: None,
            lang: Some("ts".into()),
        }],
        edges: vec![],
        semantic: None,
        review_kpis: None,
    };
    let u = TargetUniverse {
        graph: Some(&graph),
        ..Default::default()
    };
    let res = resolve_git_diff_seeds(root, "HEAD", &u).unwrap();
    assert!(res.base_commit.is_some());
    assert_eq!(res.seeds.len(), 1);
    assert_eq!(res.seeds[0].id, "file:a.ts");
    assert_eq!(res.gaps.len(), 2);
}

#[test]
fn options_validate_enforces_target_and_depth_limits() {
    assert!(ImpactOptions::default().validate().is_err());
    let mut too_many = ImpactOptions {
        targets: (0..17).map(|i| format!("table:t{i}")).collect(),
        ..Default::default()
    };
    assert!(too_many.validate().is_err());
    too_many.targets.truncate(16);
    assert!(too_many.validate().is_ok());
    let bad_depth = ImpactOptions {
        targets: vec!["table:orders".into()],
        max_depth: 9,
        ..Default::default()
    };
    assert!(bad_depth.validate().is_err());
    let ok_depth = ImpactOptions {
        targets: vec!["table:orders".into()],
        max_depth: 8,
        ..Default::default()
    };
    assert!(ok_depth.validate().is_ok());
}
