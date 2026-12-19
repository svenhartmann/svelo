use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use svelo_core::{
    CallAnalysis, CallAnalyzer, CallClass, CallSupertypeSite, Config, DEEP_ANALYSIS_SCHEMA_VERSION,
    Edge, Graph, MethodCall, Node, NodeId, NodeKind, Ref, SemanticDetails, SemanticTypeUse,
    Service, ServiceDependency, ServiceDependencyKind as Kind, ServiceEvidence, ServiceSelfCall,
    ServiceTopology, ServicesConfig, SharedDatastore, SharedDatastoreScope,
};

use crate::service_coupling::{analyze_service_coupling, analyze_service_coupling_with_inputs};

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/deep-analysis/service-coupling")
        .join(name)
}

fn make_service(id: &str, name: &str, build_context: &str) -> Service {
    Service {
        id: id.into(),
        name: name.into(),
        compose_file: "compose.yaml".into(),
        build_context: Some(build_context.into()),
        networks: vec![],
        profiles: vec![],
        project: None,
    }
}

fn make_class(
    id: &str,
    name: &str,
    file: &str,
    kind: &str,
    visibility: Option<&str>,
    supertypes: Vec<String>,
) -> CallClass {
    CallClass {
        language: Some("typescript".into()),
        id: id.into(),
        name: name.into(),
        package: String::new(),
        file: file.into(),
        graph_node: file.into(),
        line: 1,
        kind: kind.into(),
        is_abstract: Some(kind == "interface"),
        visibility: visibility.map(String::from),
        supertypes,
        supertype_sites: None,
        declaration_files: Some(vec![file.into()]),
    }
}

fn graph_with_files(root: &Path, files: &[&str], edges: &[(usize, usize)]) -> Graph {
    let nodes = files
        .iter()
        .enumerate()
        .map(|(idx, name)| Node {
            id: NodeId(idx as u32),
            name: (*name).into(),
            kind: NodeKind::File,
            parent: None,
            lang: Some("ts".into()),
        })
        .collect();
    let edges = edges
        .iter()
        .map(|&(from, to)| Edge {
            from: NodeId(from as u32),
            to: NodeId(to as u32),
            refs: vec![Ref {
                file: files[from].into(),
                line: 1,
                raw: format!("import {}", files[to]),
            }],
            count: Some(1),
        })
        .collect();
    Graph {
        schema_version: 1,
        root: root.display().to_string(),
        nodes,
        edges,
        semantic: None,
        review_kpis: None,
    }
}

#[test]
fn analyze_service_coupling_with_inputs_computes_shared_types_metrics_and_self_calls() {
    let mut topo = ServiceTopology {
        complete: true,
        services: vec![
            make_service("compose.yaml::orders", "orders", "./orders"),
            make_service("compose.yaml::billing", "billing", "./billing"),
            make_service(
                "compose.yaml::notifications",
                "notifications",
                "./notifications",
            ),
        ],
        dependencies: vec![
            ServiceDependency {
                from: "compose.yaml::orders".into(),
                to: "compose.yaml::billing".into(),
                kind: Kind::HttpCall,
                evidence: vec![
                    ServiceEvidence {
                        file: "orders/client.ts".into(),
                        pointer: "fetch".into(),
                        line: Some(15),
                        description: "POST http://billing:8080/invoices".into(),
                    },
                    ServiceEvidence {
                        file: "orders/client.ts".into(),
                        pointer: "fetch".into(),
                        line: Some(42),
                        description: "GET http://billing:8080/invoices".into(),
                    },
                    ServiceEvidence {
                        file: "compose.yaml".into(),
                        pointer: "/environment".into(),
                        line: None,
                        description: "BILLING_URL".into(),
                    },
                ],
            },
            ServiceDependency {
                from: "compose.yaml::orders".into(),
                to: "compose.yaml::billing".into(),
                kind: Kind::ConfiguredHttp,
                evidence: vec![ServiceEvidence {
                    file: "compose.yaml".into(),
                    pointer: "/environment".into(),
                    line: None,
                    description: "BILLING_URL".into(),
                }],
            },
        ],
        self_calls: vec![ServiceSelfCall {
            service: "compose.yaml::orders".into(),
            kind: Kind::HttpCall,
            evidence: vec![ServiceEvidence {
                file: "orders/self.ts".into(),
                pointer: "fetch".into(),
                line: Some(8),
                description: "GET http://orders:8080/health".into(),
            }],
        }],
        ..ServiceTopology::default()
    };
    topo.datastores.shared.push(SharedDatastore {
        datastore: "postgres".into(),
        scope: SharedDatastoreScope::Table,
        database: Some("shop".into()),
        services: vec![
            "compose.yaml::billing".into(),
            "compose.yaml::orders".into(),
        ],
        tables: vec!["invoices".into()],
        disjoint_tables: false,
        writers: vec![],
        contracts: vec![],
    });

    let mut orders_client = make_class(
        "ts:orders/client.ts::OrdersClient",
        "OrdersClient",
        "orders/client.ts",
        "class",
        Some("public"),
        vec!["ts:billing/proxy.ts::BillingProxy".into()],
    );
    orders_client.supertype_sites = Some(vec![CallSupertypeSite {
        target: "ts:billing/proxy.ts::BillingProxy".into(),
        file: "orders/client.ts".into(),
        line: 3,
    }]);

    let calls = CallAnalysis {
        status: "ready".into(),
        analyzers: vec![CallAnalyzer {
            language: "typescript".into(),
            backend: "tsc".into(),
            status: "ready".into(),
            files: 4,
            version: Some("5.6".into()),
            project: Some("tsconfig.json".into()),
            diagnostics: vec![],
        }],
        files: 4,
        classes: vec![
            orders_client,
            make_class(
                "ts:orders/local.ts::LocalDto",
                "LocalDto",
                "orders/local.ts",
                "interface",
                Some("public"),
                vec![],
            ),
            make_class(
                "ts:billing/dto.ts::InvoiceDto",
                "InvoiceDto",
                "billing/dto.ts",
                "interface",
                Some("public"),
                vec![],
            ),
            make_class(
                "ts:billing/proxy.ts::BillingProxy",
                "BillingProxy",
                "billing/proxy.ts",
                "interface",
                Some("public"),
                vec![],
            ),
            make_class(
                "ts:billing/internal.ts::BillingSecret",
                "BillingSecret",
                "billing/internal.ts",
                "class",
                Some("internal"),
                vec![],
            ),
            make_class(
                "ts:billing/dto.ts::(module)",
                "(module)",
                "billing/dto.ts",
                "module",
                Some("public"),
                vec![],
            ),
        ],
        methods: vec![],
        calls: vec![
            // Duplicate of line 12 type_use — must deduplicate to one SharedTypeRef.
            MethodCall {
                from_class: "ts:orders/client.ts::OrdersClient".into(),
                from_method: None,
                to_class: Some("ts:billing/dto.ts::InvoiceDto".into()),
                to_method: None,
                target_label: "InvoiceDto".into(),
                dispatch: "constructor".into(),
                resolution: "project".into(),
                file: "orders/client.ts".into(),
                line: 12,
                column: 1,
                code: "new InvoiceDto()".into(),
            },
            // Distinct line 25 call to InvoiceDto.
            MethodCall {
                from_class: "ts:orders/client.ts::OrdersClient".into(),
                from_method: None,
                to_class: Some("ts:billing/dto.ts::InvoiceDto".into()),
                to_method: None,
                target_label: "InvoiceDto".into(),
                dispatch: "instance".into(),
                resolution: "project".into(),
                file: "orders/client.ts".into(),
                line: 25,
                column: 1,
                code: "dto.total()".into(),
            },
            // Call targeting synthetic (module) — must be ignored.
            MethodCall {
                from_class: "ts:orders/client.ts::OrdersClient".into(),
                from_method: None,
                to_class: Some("ts:billing/dto.ts::(module)".into()),
                to_method: None,
                target_label: "(module)".into(),
                dispatch: "static".into(),
                resolution: "project".into(),
                file: "orders/client.ts".into(),
                line: 35,
                column: 1,
                code: "helper()".into(),
            },
        ],
        details: Some(SemanticDetails {
            type_uses: vec![
                SemanticTypeUse {
                    from_class: "ts:orders/client.ts::OrdersClient".into(),
                    from_method: None,
                    to_class: Some("ts:billing/dto.ts::InvoiceDto".into()),
                    target_label: "InvoiceDto".into(),
                    role: "parameter".into(),
                    resolution: "project".into(),
                    file: "orders/client.ts".into(),
                    line: 12,
                    code: "dto: InvoiceDto".into(),
                },
                // Internal type — must NOT be counted as shared public type.
                SemanticTypeUse {
                    from_class: "ts:orders/client.ts::OrdersClient".into(),
                    from_method: None,
                    to_class: Some("ts:billing/internal.ts::BillingSecret".into()),
                    target_label: "BillingSecret".into(),
                    role: "local".into(),
                    resolution: "project".into(),
                    file: "orders/client.ts".into(),
                    line: 30,
                    code: "s: BillingSecret".into(),
                },
                // Same-service type — must NOT be counted as cross-service.
                SemanticTypeUse {
                    from_class: "ts:orders/client.ts::OrdersClient".into(),
                    from_method: None,
                    to_class: Some("ts:orders/local.ts::LocalDto".into()),
                    target_label: "LocalDto".into(),
                    role: "field".into(),
                    resolution: "project".into(),
                    file: "orders/client.ts".into(),
                    line: 9,
                    code: "local: LocalDto".into(),
                },
            ],
            ..SemanticDetails::default()
        }),
        diagnostics: vec![],
        ..CallAnalysis::default()
    };

    let graph = graph_with_files(
        Path::new("/synthetic"),
        &["orders/client.ts", "billing/dto.ts", "billing/proxy.ts"],
        &[(0, 1), (0, 2)],
    );
    let config = Config::default();

    let report = analyze_service_coupling_with_inputs(
        Path::new("/synthetic"),
        &config,
        &graph,
        &topo,
        Some(&calls),
    )
    .expect("service coupling report");

    assert_eq!(report.schema_version, DEEP_ANALYSIS_SCHEMA_VERSION);
    assert_eq!(report.pairs.len(), 1, "{:?}", report.pairs);
    let pair = &report.pairs[0];
    assert_eq!(pair.from_service, "compose.yaml::orders");
    assert_eq!(pair.to_service, "compose.yaml::billing");
    assert_eq!(pair.call_count, 2);
    assert_eq!(pair.shared_tables, vec!["invoices"]);

    // Expect BillingProxy (line 3) + InvoiceDto (lines 12, 25); no BillingSecret, LocalDto, or (module).
    assert_eq!(pair.shared_types.len(), 3, "{:?}", pair.shared_types);
    assert_eq!(pair.shared_types[0].type_name, "BillingProxy");
    assert_eq!(pair.shared_types[0].file, "orders/client.ts");
    assert_eq!(pair.shared_types[0].line, 3);
    assert_eq!(pair.shared_types[1].type_name, "InvoiceDto");
    assert_eq!(pair.shared_types[1].line, 12);
    assert_eq!(pair.shared_types[2].type_name, "InvoiceDto");
    assert_eq!(pair.shared_types[2].line, 25);

    assert_eq!(report.self_calls.len(), 1);
    assert_eq!(report.self_calls[0].service, "compose.yaml::orders");

    // Metrics stably sorted by service name.
    let metric_names: Vec<&str> = report.metrics.iter().map(|m| m.service.as_str()).collect();
    assert_eq!(
        metric_names,
        vec![
            "compose.yaml::billing",
            "compose.yaml::notifications",
            "compose.yaml::orders",
        ]
    );

    let billing = &report.metrics[0];
    assert_eq!(billing.fan_in, 1);
    assert_eq!(billing.fan_out, 0);
    assert!((billing.instability - 0.0).abs() < 1e-9);
    assert_eq!(billing.shared_type_count, 2); // BillingProxy + InvoiceDto
    assert_eq!(billing.self_call_count, 0);

    let notifications = &report.metrics[1];
    assert_eq!(notifications.fan_in, 0);
    assert_eq!(notifications.fan_out, 0);
    assert!((notifications.instability - 0.0).abs() < 1e-9);
    assert_eq!(notifications.shared_type_count, 0);
    assert_eq!(notifications.self_call_count, 0);

    let orders = &report.metrics[2];
    assert_eq!(orders.fan_in, 0);
    assert_eq!(orders.fan_out, 1);
    assert!((orders.instability - 1.0).abs() < 1e-9);
    assert_eq!(orders.shared_type_count, 2);
    assert_eq!(orders.self_call_count, 1);

    assert!(
        report.limitations.is_empty(),
        "complete topology + ready calls should have no limitations: {:?}",
        report.limitations
    );

    // Deterministic repeat run.
    let repeat = analyze_service_coupling_with_inputs(
        Path::new("/synthetic"),
        &config,
        &graph,
        &topo,
        Some(&calls),
    )
    .unwrap();
    assert_eq!(report, repeat);
}

#[test]
fn shared_library_public_types_couple_multiple_services_but_not_single_consumer() {
    let topo = ServiceTopology {
        complete: true,
        services: vec![
            make_service("compose.yaml::orders", "orders", "./orders"),
            make_service("compose.yaml::billing", "billing", "./billing"),
        ],
        ..ServiceTopology::default()
    };

    let calls = CallAnalysis {
        status: "ready".into(),
        analyzers: vec![CallAnalyzer {
            language: "typescript".into(),
            backend: "tsc".into(),
            status: "ready".into(),
            files: 4,
            version: None,
            project: None,
            diagnostics: vec![],
        }],
        files: 4,
        classes: vec![
            make_class(
                "ts:orders/pub.ts::OrderPub",
                "OrderPub",
                "orders/pub.ts",
                "class",
                Some("public"),
                vec![],
            ),
            make_class(
                "ts:billing/sub.ts::BillingSub",
                "BillingSub",
                "billing/sub.ts",
                "class",
                Some("public"),
                vec![],
            ),
            make_class(
                "ts:libs/shared-types/events.ts::SharedEventDto",
                "SharedEventDto",
                "libs/shared-types/events.ts",
                "interface",
                Some("public"),
                vec![],
            ),
            make_class(
                "ts:libs/shared-types/orders_only.ts::OrdersOnlyDto",
                "OrdersOnlyDto",
                "libs/shared-types/orders_only.ts",
                "interface",
                Some("public"),
                vec![],
            ),
        ],
        methods: vec![],
        calls: vec![],
        details: Some(SemanticDetails {
            type_uses: vec![
                SemanticTypeUse {
                    from_class: "ts:orders/pub.ts::OrderPub".into(),
                    from_method: None,
                    to_class: Some("ts:libs/shared-types/events.ts::SharedEventDto".into()),
                    target_label: "SharedEventDto".into(),
                    role: "parameter".into(),
                    resolution: "project".into(),
                    file: "orders/pub.ts".into(),
                    line: 7,
                    code: "ev: SharedEventDto".into(),
                },
                SemanticTypeUse {
                    from_class: "ts:billing/sub.ts::BillingSub".into(),
                    from_method: None,
                    to_class: Some("ts:libs/shared-types/events.ts::SharedEventDto".into()),
                    target_label: "SharedEventDto".into(),
                    role: "parameter".into(),
                    resolution: "project".into(),
                    file: "billing/sub.ts".into(),
                    line: 14,
                    code: "ev: SharedEventDto".into(),
                },
                SemanticTypeUse {
                    from_class: "ts:orders/pub.ts::OrderPub".into(),
                    from_method: None,
                    to_class: Some("ts:libs/shared-types/orders_only.ts::OrdersOnlyDto".into()),
                    target_label: "OrdersOnlyDto".into(),
                    role: "local".into(),
                    resolution: "project".into(),
                    file: "orders/pub.ts".into(),
                    line: 19,
                    code: "x: OrdersOnlyDto".into(),
                },
            ],
            ..SemanticDetails::default()
        }),
        diagnostics: vec![],
        ..CallAnalysis::default()
    };

    let graph = graph_with_files(
        Path::new("/synthetic"),
        &[
            "orders/pub.ts",
            "billing/sub.ts",
            "libs/shared-types/events.ts",
            "libs/shared-types/orders_only.ts",
        ],
        &[(0, 2), (1, 2), (0, 3)],
    );
    let config = Config {
        services: ServicesConfig {
            shared_libraries: vec!["libs/shared-*".into()],
            module_mappings: BTreeMap::new(),
        },
        ..Config::default()
    };

    let report = analyze_service_coupling_with_inputs(
        Path::new("/synthetic"),
        &config,
        &graph,
        &topo,
        Some(&calls),
    )
    .expect("shared-lib coupling");

    assert!(
        report
            .attributed_shared_libraries
            .contains(&"libs/shared-types".to_string()),
        "{:?}",
        report.attributed_shared_libraries
    );
    assert!(
        report
            .pairs
            .iter()
            .flat_map(|p| p.shared_types.iter())
            .all(|st| st.type_name != "OrdersOnlyDto"),
        "single-consumer shared-lib type must not create cross-service coupling: {:?}",
        report.pairs
    );
    let orders_to_billing = report
        .pairs
        .iter()
        .find(|p| {
            p.from_service == "compose.yaml::orders" && p.to_service == "compose.yaml::billing"
        })
        .expect("orders -> billing pair via SharedEventDto");
    assert_eq!(orders_to_billing.shared_types.len(), 1);
    assert_eq!(
        orders_to_billing.shared_types[0].type_name,
        "SharedEventDto"
    );
    assert_eq!(orders_to_billing.shared_types[0].file, "orders/pub.ts");
    assert_eq!(orders_to_billing.shared_types[0].line, 7);

    let billing_to_orders = report
        .pairs
        .iter()
        .find(|p| {
            p.from_service == "compose.yaml::billing" && p.to_service == "compose.yaml::orders"
        })
        .expect("billing -> orders pair via SharedEventDto");
    assert_eq!(billing_to_orders.shared_types.len(), 1);
    assert_eq!(billing_to_orders.shared_types[0].file, "billing/sub.ts");
    assert_eq!(billing_to_orders.shared_types[0].line, 14);

    // Metrics count SharedEventDto once per service, never double-counted.
    assert_eq!(report.metrics.len(), 2);
    for m in &report.metrics {
        assert_eq!(m.shared_type_count, 1, "{m:?}");
        assert_eq!(m.fan_in, 1, "{m:?}");
        assert_eq!(m.fan_out, 1, "{m:?}");
        assert!((m.instability - 0.5).abs() < 1e-9, "{m:?}");
    }
}

#[test]
fn honest_limitations_reported_when_calls_none_partial_or_topology_incomplete() {
    let mut topo = ServiceTopology {
        complete: true,
        services: vec![make_service("compose.yaml::orders", "orders", "./orders")],
        ..ServiceTopology::default()
    };
    let graph = graph_with_files(Path::new("/synthetic"), &["orders/main.go"], &[]);
    let config = Config::default();

    // 1. calls = None -> explicit unmeasured shared_types limitation.
    let no_calls =
        analyze_service_coupling_with_inputs(Path::new("/synthetic"), &config, &graph, &topo, None)
            .unwrap();
    assert!(
        no_calls
            .limitations
            .iter()
            .any(|l| l.contains("shared_types") && l.contains("unmeasured")),
        "expected unmeasured limitation when calls is None: {:?}",
        no_calls.limitations
    );

    // 2. Partial CallAnalysis with unavailable language analyzer -> explicit language limitation.
    let partial_calls = CallAnalysis {
        status: "partial".into(),
        analyzers: vec![CallAnalyzer {
            language: "go".into(),
            backend: "go-ast".into(),
            status: "unavailable".into(),
            files: 1,
            version: None,
            project: None,
            diagnostics: vec![],
        }],
        ..CallAnalysis::default()
    };
    let partial = analyze_service_coupling_with_inputs(
        Path::new("/synthetic"),
        &config,
        &graph,
        &topo,
        Some(&partial_calls),
    )
    .unwrap();
    assert!(
        partial
            .limitations
            .iter()
            .any(|l| l.contains("go") && l.contains("unavailable")),
        "expected go unavailable limitation: {:?}",
        partial.limitations
    );

    // 3. Incomplete topology -> explicit topology limitation.
    topo.complete = false;
    let incomplete =
        analyze_service_coupling_with_inputs(Path::new("/synthetic"), &config, &graph, &topo, None)
            .unwrap();
    assert!(
        incomplete
            .limitations
            .iter()
            .any(|l| l.to_ascii_lowercase().contains("incomplete")),
        "expected incomplete topology limitation: {:?}",
        incomplete.limitations
    );
}

#[test]
fn analyze_service_coupling_end_to_end_on_real_fixtures() {
    // 1. direct-self-call fixture.
    let direct_root = fixture_dir("direct-self-call");
    let direct = analyze_service_coupling(&direct_root, &Config::default())
        .expect("direct-self-call coupling");
    assert_eq!(direct.self_calls.len(), 2, "{:?}", direct.self_calls);
    let orders_billing = direct
        .pairs
        .iter()
        .find(|p| {
            p.from_service == "compose.yaml::orders" && p.to_service == "compose.yaml::billing"
        })
        .expect("orders -> billing pair");
    assert!(orders_billing.call_count >= 1);
    let orders_metric = direct
        .metrics
        .iter()
        .find(|m| m.service == "compose.yaml::orders")
        .expect("orders metric");
    assert_eq!(orders_metric.self_call_count, 2);
    assert_eq!(orders_metric.fan_out, 1);
    assert_eq!(orders_metric.fan_in, 0);
    assert!((orders_metric.instability - 1.0).abs() < 1e-9);

    // 2. module-mappings fixture with shared_libraries + module_mappings.
    let mapped_root = fixture_dir("module-mappings");
    let mapped_cfg = Config {
        services: ServicesConfig {
            shared_libraries: vec!["CoreSdk".into()],
            module_mappings: BTreeMap::from([("*.Shared".into(), "orders".into())]),
        },
        ..Config::default()
    };
    let mapped =
        analyze_service_coupling(&mapped_root, &mapped_cfg).expect("module-mappings coupling");
    assert_eq!(mapped.self_calls.len(), 1, "{:?}", mapped.self_calls);
    assert!(
        mapped
            .attributed_shared_libraries
            .iter()
            .any(|lib| lib.contains("CoreSdk")),
        "{:?}",
        mapped.attributed_shared_libraries
    );
    assert!(
        mapped.pairs.iter().any(|p| {
            p.from_service.ends_with("::billing")
                && p.to_service.ends_with("::orders")
                && p.call_count >= 1
        }),
        "expected billing -> orders attributed from CoreSdk: {:?}",
        mapped.pairs
    );
    assert!(
        mapped.pairs.iter().any(|p| {
            p.from_service.ends_with("::orders")
                && p.to_service.ends_with("::billing")
                && p.call_count >= 1
        }),
        "expected orders -> billing from *.Shared mapping: {:?}",
        mapped.pairs
    );
}
