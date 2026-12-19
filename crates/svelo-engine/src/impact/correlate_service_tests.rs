//! Unit tests for Ticket 04: Service, Contract (OpenAPI/GraphQL/ODCS/Ossie),
//! Event, UI Screen, Role Policy and Test correlation + honest gaps.
use crate::api_contracts::{ApiContract, ApiContractReport, ApiOperation, ApiUsage};
use crate::impact::correlate_data::{DataCodeDomainInput, correlate_data_code_domain};
use crate::impact::correlate_service::{ServiceContractInput, correlate_service_contract_event};
use crate::impact::correlate_ui_test::{UiTestInput, correlate_ui_and_tests};
use crate::impact::graph_builder::ImpactGraph;
use crate::test_evidence::{TestCaseEvidence, TestEvidenceReport, TestSourceMapping};
use std::collections::BTreeMap;
use std::path::PathBuf;
use svelo_core::domain_model::{
    DomainEvent, DomainModel, Entity, EntityKind, EventHandlerSite, IntegrationEvent,
    MessageHandler, Publisher, StateMachine, StateTransition, UseCase, UseCaseKind,
};
use svelo_core::{
    AccessState, Action, Call, Condition, DataContract, DataContractObject, DataContractProperty,
    DataContractReport, EdgeProvenance, EndpointAccess, Graph, HandlerSite, ImpactEdgeRelation,
    ImpactGapKind, Node, NodeId, NodeKind, Origin, RouteStep, Screen, ScreenKind, SemanticDataset,
    SemanticField, SemanticModel, SemanticModelReport, SemanticRelationship, Service,
    ServiceDatastores, ServiceDependency, ServiceDependencyKind, ServiceEvidence, ServiceHow,
    ServiceKind, ServiceLayer, ServiceRoute, ServiceTable, ServiceTopology, TableColumn, Target,
    Transition, UiFlow,
};
use svelo_services::{GraphqlContract, GraphqlLink, GraphqlReport, GraphqlUnresolved};

struct E2eFixtures;

impl E2eFixtures {
    fn services() -> ServiceTopology {
        let mk_svc = |id: &str| Service {
            id: id.into(),
            name: id.into(),
            compose_file: "docker-compose.yml".into(),
            build_context: Some(id.into()),
            networks: vec![],
            profiles: vec![],
            project: None,
        };
        ServiceTopology {
            complete: false,
            services: vec![mk_svc("orders"), mk_svc("billing"), mk_svc("analytics")],
            dependencies: Self::service_deps(),
            routes: Self::service_routes(),
            datastores: Self::datastores(),
            data_contracts: Self::odcs(),
            semantic_models: Self::ossie(),
            ..Default::default()
        }
    }

    fn service_deps() -> Vec<ServiceDependency> {
        vec![
            ServiceDependency {
                from: "orders".into(),
                to: "billing".into(),
                kind: ServiceDependencyKind::HttpCall,
                evidence: vec![],
            },
            ServiceDependency {
                from: "orders".into(),
                to: "stripe-external".into(),
                kind: ServiceDependencyKind::ConfiguredHttp,
                evidence: vec![],
            },
        ]
    }

    fn service_routes() -> Vec<ServiceRoute> {
        vec![ServiceRoute {
            service: "orders".into(),
            method: "POST".into(),
            path: "/checkout".into(),
            file: "src/CheckoutApi.cs".into(),
            line: 20,
            steps: vec![RouteStep {
                to: "billing".into(),
                method: "POST".into(),
                path: "/invoices".into(),
                line: 24,
                parallel: false,
            }],
            failures: vec![],
            catches: false,
        }]
    }

    fn datastores() -> ServiceDatastores {
        ServiceDatastores {
            tables: vec![ServiceTable {
                service: "orders".into(),
                name: "orders".into(),
                schema: None,
                columns: vec![TableColumn {
                    name: "status".into(),
                    data_type: "text".into(),
                    nullable: false,
                }],
                primary_key: vec![],
                foreign_keys: vec![],
                evidence: vec![ServiceEvidence {
                    file: "src/Order.cs".into(),
                    pointer: "DbSet<Order>".into(),
                    line: Some(5),
                    description: "EF mapping".into(),
                }],
            }],
            ..Default::default()
        }
    }

    fn odcs() -> DataContractReport {
        DataContractReport {
            contracts: vec![DataContract {
                id: "urn:datacontract:shop:orders".into(),
                name: "orders-odcs".into(),
                version: "1.2.0".into(),
                api_version: "v3.2.0".into(),
                status: "active".into(),
                service: Some("orders".into()),
                file: "contracts/orders.odcs.yaml".into(),
                line: 1,
                sha256: "abc".into(),
                objects: vec![DataContractObject {
                    name: "orders".into(),
                    physical_name: Some("orders".into()),
                    line: 12,
                    properties: vec![DataContractProperty {
                        name: "status".into(),
                        line: 16,
                        ..Default::default()
                    }],
                    writers: vec!["orders".into()],
                    consumers: vec!["analytics".into()],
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
                name: "commerce".into(),
                version: "1.0".into(),
                service: Some("analytics".into()),
                file: "osi/commerce.yaml".into(),
                line: 1,
                sha256: "def".into(),
                datasets: vec![
                    SemanticDataset {
                        name: "orders_ds".into(),
                        source: "shop.orders".into(),
                        table: "orders".into(),
                        line: 8,
                        fields: vec![SemanticField {
                            name: "status".into(),
                            line: 11,
                            ..Default::default()
                        }],
                        matched_contracts: vec!["urn:datacontract:shop:orders".into()],
                        ..Default::default()
                    },
                    SemanticDataset {
                        name: "customers_ds".into(),
                        source: "shop.customers".into(),
                        table: "customers".into(),
                        line: 25,
                        ..Default::default()
                    },
                ],
                relationships: vec![SemanticRelationship {
                    name: "order_customer".into(),
                    left_dataset: "orders_ds".into(),
                    right_dataset: "customers_ds".into(),
                    keys: vec![],
                    cardinality: Some("many_to_one".into()),
                    line: 30,
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn domain() -> DomainModel {
        DomainModel {
            complete: false,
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
                    line: 14,
                }],
            }],
            use_cases: vec![UseCase {
                id: "CheckoutHandler".into(),
                name: "CheckoutHandler".into(),
                kind: UseCaseKind::Command,
                request: Some("CheckoutCommand".into()),
                calls: vec!["Order.SetPaid".into()],
                file: "src/CheckoutHandler.cs".into(),
                line: 9,
                source: "csharp".into(),
            }],
            events: vec![DomainEvent {
                type_name: "OrderPaid".into(),
                raised_by: vec!["Order.SetPaid".into()],
                handled_by: vec!["AuditHandler".into()],
                source: "csharp".into(),
            }],
            event_handler_sites: vec![EventHandlerSite {
                event: "OrderPaid".into(),
                handler: "AuditHandler".into(),
                file: "src/AuditHandler.cs".into(),
                line: 7,
            }],
            integration_events: Self::integration_events(),
            message_handlers: Self::message_handlers(),
            ..Default::default()
        }
    }

    fn integration_events() -> Vec<IntegrationEvent> {
        vec![IntegrationEvent {
            type_name: "OrderPaidIntegrationEvent".into(),
            published_by: vec![Publisher {
                by: "CheckoutHandler.Handle".into(),
                service: "orders".into(),
                file: "src/CheckoutHandler.cs".into(),
                line: 22,
            }],
            handled_by: vec!["BillingEventHandler".into()],
            source: "csharp".into(),
        }]
    }

    fn message_handlers() -> Vec<MessageHandler> {
        vec![MessageHandler {
            id: "BillingEventHandler".into(),
            message: "OrderPaidIntegrationEvent".into(),
            sends: vec![],
            file: "billing/BillingEventHandler.cs".into(),
            line: 10,
            source: "csharp".into(),
            service: "billing".into(),
        }]
    }

    fn ui_flow() -> UiFlow {
        UiFlow {
            complete: false,
            screens: Self::screens(),
            transitions: Self::transitions(),
            actions: vec![Action {
                screen: Origin::Screen("checkout".into()),
                trigger: Some("Pay now".into()),
                call: Call::Http {
                    method: "POST".into(),
                    path: "/checkout".into(),
                },
                file: "web/Checkout.tsx".into(),
                line: 30,
                condition: AccessState::Undeclared,
                weak: false,
                source: "react".into(),
            }],
            endpoints: Self::endpoints(),
            handler_sites: vec![HandlerSite {
                endpoint_file: "src/CheckoutApi.cs".into(),
                endpoint_line: 20,
                handler: "CheckoutApi.Create".into(),
                file: "src/CheckoutEndpointHandler.cs".into(),
                line: 11,
            }],
            service_layers: vec![ServiceLayer {
                endpoint_file: "src/CheckoutApi.cs".into(),
                endpoint_line: 20,
                endpoint_method: "POST".into(),
                endpoint_path: "/checkout".into(),
                kind: ServiceKind::Service,
                target: "CheckoutService.Authorize".into(),
                file: "src/CheckoutService.cs".into(),
                line: 15,
                state: AccessState::Protected(Condition::Role("verified".into())),
                how: ServiceHow::Enforced,
                note: String::new(),
            }],
            ..Default::default()
        }
    }

    fn screens() -> Vec<Screen> {
        let mk = |id: &str, name: &str, route: &str, access: AccessState| Screen {
            id: id.into(),
            name: name.into(),
            kind: ScreenKind::Page,
            route: Some(route.into()),
            application: Some("web".into()),
            file: format!("web/{name}.tsx"),
            line: 5,
            access,
            weak: false,
            source: "react".into(),
        };
        vec![
            mk("cart", "Cart", "/cart", AccessState::Open),
            mk(
                "checkout",
                "Checkout",
                "/checkout",
                AccessState::Protected(Condition::Role("buyer".into())),
            ),
        ]
    }

    fn transitions() -> Vec<Transition> {
        vec![
            Transition {
                from: Origin::Screen("cart".into()),
                target: Target::Screen("checkout".into()),
                trigger: Some("Proceed".into()),
                file: "web/Cart.tsx".into(),
                line: 18,
                condition: AccessState::Undeclared,
                weak: false,
                source: "react".into(),
            },
            Transition {
                from: Origin::Screen("cart".into()),
                target: Target::Unresolved("dynamicRoute".into()),
                trigger: None,
                file: "web/Cart.tsx".into(),
                line: 22,
                condition: AccessState::Undeclared,
                weak: false,
                source: "react".into(),
            },
        ]
    }

    fn endpoints() -> Vec<EndpointAccess> {
        vec![
            EndpointAccess {
                method: "POST".into(),
                path: "/checkout".into(),
                access: AccessState::Protected(Condition::Role("buyer".into())),
                application: Some("orders".into()),
                file: "src/CheckoutApi.cs".into(),
                line: 20,
                source: "aspnet".into(),
                handler: Some("CheckoutApi.Create".into()),
                sends: vec!["CheckoutCommand".into()],
            },
            EndpointAccess {
                method: "GET".into(),
                path: "/external/health".into(),
                access: AccessState::Open,
                application: Some("../ext-api".into()),
                file: "../ext-api/Health.cs".into(),
                line: 1,
                source: "aspnet".into(),
                handler: None,
                sends: vec![],
            },
        ]
    }

    fn contracts() -> ApiContractReport {
        ApiContractReport {
            schema_version: 1,
            status: "stale".into(),
            contracts: vec![ApiContract {
                provider: "billing".into(),
                mapped_service: true,
                source_path: "openapi/billing.yaml".into(),
                source_sha256: "123".into(),
                source_status: "changed_since_import".into(),
                openapi: "3.1.0".into(),
                imported_at_unix: 1,
                operations: vec![ApiOperation {
                    id: "POST /invoices".into(),
                    operation_id: Some("createInvoice".into()),
                    pointer: "/paths/~1invoices/post".into(),
                    required_parameters: vec![],
                    request_fingerprint: String::new(),
                    response_fingerprint: String::new(),
                    request_references: vec![],
                    response_references: vec![],
                }],
                usages: vec![ApiUsage {
                    consumer: "orders".into(),
                    operation: "POST /invoices".into(),
                    mapped_service: true,
                }],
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
            status: "partial".into(),
            schemas: vec![GraphqlContract {
                provider: Some("orders".into()),
                files: vec!["orders/schema.graphql".into()],
                sha256: "gql".into(),
                operations: vec!["Query.orderStatus".into()],
                types: BTreeMap::new(),
                directives: vec![],
            }],
            links: vec![GraphqlLink {
                consumer: "analytics".into(),
                provider: "orders".into(),
                operation: "query GetOrderStatus".into(),
                root_fields: vec!["orderStatus".into()],
                file: "analytics/query.graphql".into(),
                line: Some(3),
                evidence: "operation_document".into(),
            }],
            unresolved: vec![GraphqlUnresolved {
                consumer: Some("analytics".into()),
                operation: "query Unknown".into(),
                file: "analytics/bad.graphql".into(),
                line: Some(1),
                reason: "unknown root field".into(),
            }],
            comparison_status: "no_baseline".into(),
            changes: vec![],
            diagnostics: vec![],
            limitations: vec![],
        }
    }

    fn graph_and_tests() -> (Graph, TestEvidenceReport) {
        let graph = Graph {
            schema_version: 1,
            root: "/repo".into(),
            nodes: vec![Node {
                id: NodeId(0),
                name: "src/Order.cs".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("csharp".into()),
            }],
            edges: vec![],
            semantic: None,
            review_kpis: None,
        };
        let tests = TestEvidenceReport {
            schema_version: 1,
            status: "stale".into(),
            report_path: Some("junit.xml".into()),
            mapping_path: Some("mappings.json".into()),
            imported_at_unix: Some(1),
            tests: vec![
                TestCaseEvidence {
                    id: "a".repeat(64),
                    suite: "OrdersSuite".into(),
                    name: "test_order_set_paid".into(),
                    class_name: Some("OrderTests".into()),
                    duration_seconds: Some(0.042),
                    outcome: "passed".into(),
                    message: None,
                    mappings: vec![TestSourceMapping {
                        path: "src/Order.cs".into(),
                        node: Some("src/Order.cs".into()),
                        lines: vec![14],
                        source_sha256: Some("b".repeat(64)),
                        status: "unchanged_since_import".into(),
                    }],
                },
                TestCaseEvidence {
                    id: "d".repeat(64),
                    suite: "OrdersSuite".into(),
                    name: "test_stale_mapping".into(),
                    class_name: Some("OrderTests".into()),
                    duration_seconds: Some(0.011),
                    outcome: "passed".into(),
                    message: None,
                    mappings: vec![TestSourceMapping {
                        path: "src/Order.cs".into(),
                        node: Some("src/Order.cs".into()),
                        lines: vec![5],
                        source_sha256: Some("e".repeat(64)),
                        status: "changed_since_import".into(),
                    }],
                },
                TestCaseEvidence {
                    id: "c".repeat(64),
                    suite: "OrdersSuite".into(),
                    name: "test_unmapped".into(),
                    class_name: None,
                    duration_seconds: None,
                    outcome: "passed".into(),
                    message: None,
                    mappings: vec![],
                },
            ],
            diagnostics: vec![],
        };
        (graph, tests)
    }
}

fn build_e2e_graph() -> ImpactGraph {
    let services = E2eFixtures::services();
    let domain = E2eFixtures::domain();
    let ui_flow = E2eFixtures::ui_flow();
    let contracts = E2eFixtures::contracts();
    let graphql = E2eFixtures::graphql();
    let (graph, tests) = E2eFixtures::graph_and_tests();
    let mut out = ImpactGraph::new(None);
    correlate_data_code_domain(
        &mut out,
        &DataCodeDomainInput {
            graph: Some(&graph),
            services: Some(&services),
            domain: Some(&domain),
            ..Default::default()
        },
    );
    correlate_service_contract_event(
        &mut out,
        &ServiceContractInput {
            services: Some(&services),
            domain: Some(&domain),
            ui_flow: Some(&ui_flow),
            contracts: Some(&contracts),
            graphql: Some(&graphql),
        },
    );
    correlate_ui_and_tests(
        &mut out,
        &UiTestInput {
            ui_flow: Some(&ui_flow),
            graph: Some(&graph),
            tests: Some(&tests),
        },
    );
    out
}

#[test]
fn correlates_services_contracts_odcs_ossie_events_ui_roles_and_tests() {
    let out = build_e2e_graph();
    assert!(out.edges_to("table:orders").iter().any(|e| {
        e.from == "data_contract:urn:datacontract:shop:orders"
            && e.provenance == EdgeProvenance::OdcsContract
    }));
    assert!(
        out.edges_to("data_contract:urn:datacontract:shop:orders")
            .iter()
            .any(|e| {
                e.from == "service:analytics" && e.provenance == EdgeProvenance::OdcsContract
            })
    );
    assert!(out.edges_to("table:orders").iter().any(|e| {
        e.from == "semantic_dataset:commerce.orders_ds"
            && e.provenance == EdgeProvenance::SemanticModel
    }));
    assert!(
        out.edges_to("data_contract:urn:datacontract:shop:orders")
            .iter()
            .any(|e| {
                e.from == "semantic_dataset:commerce.orders_ds"
                    && e.provenance == EdgeProvenance::SemanticModel
            })
    );
    assert!(out.edges_to("endpoint:POST /invoices").iter().any(|e| {
        e.from == "endpoint:POST /checkout" && e.provenance == EdgeProvenance::ServiceRoute
    }));
    assert!(
        out.edges_to("api_contract:billing:POST /invoices")
            .iter()
            .any(|e| { e.from == "service:orders" && e.provenance == EdgeProvenance::ApiContract })
    );
    assert!(
        out.edges_to("graphql_operation:orders:Query.orderStatus")
            .iter()
            .any(|e| {
                e.from == "service:analytics" && e.provenance == EdgeProvenance::GraphqlContract
            })
    );
    assert!(out.edges_to("event:OrderPaid").iter().any(|e| {
        e.from == "file:src/AuditHandler.cs" && e.relation == ImpactEdgeRelation::HandlesEvent
    }));
    assert!(
        out.edges_to("event:OrderPaidIntegrationEvent")
            .iter()
            .any(|e| {
                e.from == "service:billing" && e.relation == ImpactEdgeRelation::HandlesEvent
            })
    );
    assert!(
        out.edges_to("endpoint:POST /checkout")
            .iter()
            .any(|e| { e.from == "screen:checkout" && e.provenance == EdgeProvenance::UiBinding })
    );
    assert!(
        out.edges_to("screen:checkout")
            .iter()
            .any(|e| { e.from == "screen:cart" && e.relation == ImpactEdgeRelation::NavigatesTo })
    );
    assert!(out.edges_to("endpoint:POST /checkout").iter().any(|e| {
        e.from == "role_policy:POST /checkout" && e.provenance == EdgeProvenance::AccessPolicy
    }));
    assert!(out.edges_to("file:src/CheckoutService.cs").iter().any(|e| {
        e.from == "role_policy:POST /checkout" && e.provenance == EdgeProvenance::AccessPolicy
    }));
    assert!(
        out.edges_to("file:src/Order.cs")
            .iter()
            .any(|e| { e.from.starts_with("test:") && e.provenance == EdgeProvenance::TestLink })
    );
}

#[test]
fn emits_all_five_honest_service_ui_and_test_gaps() {
    let out = build_e2e_graph();
    let kinds: Vec<ImpactGapKind> = out.gaps.iter().map(|g| g.kind).collect();
    for required in [
        ImpactGapKind::ExternalService,
        ImpactGapKind::ExternalRepo,
        ImpactGapKind::UnmappedTests,
        ImpactGapKind::StaleEvidence,
        ImpactGapKind::PartialExtractor,
    ] {
        assert!(
            kinds.contains(&required),
            "missing gap {required:?} in {kinds:?}"
        );
    }
}

#[test]
fn unread_fixtures_directory_exists_for_ticket_04() {
    let unread = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/cross-layer-impact/04/unread");
    for file in [
        "external_service.yml",
        "external_repo.toml",
        "unmapped_tests.xml",
        "stale_contract.yaml",
        "partial_ui_flow.json",
    ] {
        assert!(unread.join(file).is_file(), "missing {file}");
    }
}
