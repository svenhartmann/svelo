use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use svelo_analysis::NodeAttributes;
use svelo_core::{
    AccessMode, Config, CustomRule, DataContract, DataContractFinding, DataContractObject,
    FindingKind, FitnessRuleKind, FitnessSeverity, Graph, Node, NodeId, NodeKind, RouteStep,
    Service, ServiceDependencyKind, ServiceEvidence, ServiceRoute, ServiceSelfCall, ServiceTable,
    ServiceTopology, ServicesConfig, Severity, SharedDatastore, SharedDatastoreScope,
    SharedTableWriters, StringOrList, TableAccess, TableRuleMode,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::effective::analyze_run_quiet;
use crate::fitness::evaluate_fitness_rules;
use crate::fitness_services::{
    ServiceEvalContext, evaluate_service_rules, evaluate_service_rules_with,
};
use crate::pipeline::Level;

fn empty_attrs() -> NodeAttributes {
    NodeAttributes::default()
}

fn sample_shared_topology() -> ServiceTopology {
    let mut topo = ServiceTopology::default();
    topo.datastores.shared.push(SharedDatastore {
        datastore: "postgres".into(),
        scope: SharedDatastoreScope::Table,
        database: Some("shop".into()),
        services: vec!["billing".into(), "reporting".into()],
        tables: vec!["orders".into(), "audit_log".into()],
        disjoint_tables: false,
        writers: vec![SharedTableWriters {
            table: "orders".into(),
            services: vec!["billing".into(), "reporting".into()],
        }],
        contracts: vec![],
    });
    topo.datastores.accesses.push(TableAccess {
        service: "billing".into(),
        table: "orders".into(),
        schema: Some("public".into()),
        mode: AccessMode::Write,
        evidence: vec![ServiceEvidence {
            file: "services/billing/orders.ts".into(),
            pointer: String::new(),
            line: Some(12),
            description: "INSERT INTO orders".into(),
        }],
    });
    topo.datastores.accesses.push(TableAccess {
        service: "reporting".into(),
        table: "orders".into(),
        schema: Some("public".into()),
        mode: AccessMode::Write,
        evidence: vec![ServiceEvidence {
            file: "services/reporting/orders.ts".into(),
            pointer: String::new(),
            line: Some(8),
            description: "UPDATE orders".into(),
        }],
    });
    topo
}

#[test]
fn forbid_shared_table_handles_any_write_unless_and_odcs_contracts() {
    let attrs = empty_attrs();
    let paths = BTreeMap::new();
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };
    let base_topo = sample_shared_topology();

    // 1. Without ODCS, unless_contracted = true MUST STILL report both shared tables.
    let rule_any = CustomRule {
        id: "no-shared".into(),
        kind: Some(FitnessRuleKind::ForbidSharedTable),
        unless_contracted: Some(true),
        access_mode: Some(TableRuleMode::Any),
        ..CustomRule::default()
    };
    let findings = evaluate_service_rules_with(&ctx, std::slice::from_ref(&rule_any), || {
        Ok(base_topo.clone())
    })
    .unwrap();
    assert_eq!(findings.len(), 2, "{findings:?}");

    // 2. access_mode = "write" ignores read-only `audit_log` and reports only `orders`.
    let rule_write = CustomRule {
        id: "no-shared-write".into(),
        kind: Some(FitnessRuleKind::ForbidSharedTable),
        unless_contracted: Some(true),
        access_mode: Some(TableRuleMode::Write),
        ..CustomRule::default()
    };
    let write_findings =
        evaluate_service_rules_with(&ctx, std::slice::from_ref(&rule_write), || {
            Ok(base_topo.clone())
        })
        .unwrap();
    assert_eq!(write_findings.len(), 1, "{write_findings:?}");
    assert!(
        write_findings[0]
            .message
            .as_deref()
            .unwrap()
            .contains("orders")
    );

    // 3. unless: `table:audit_*` and `reporting -> table:orders` exempt both tables.
    let mut exempted_rule = rule_any.clone();
    exempted_rule.unless = Some(StringOrList::from(
        &["table:audit_*", "reporting -> table:orders"][..],
    ));
    let none =
        evaluate_service_rules_with(&ctx, &[exempted_rule], || Ok(base_topo.clone())).unwrap();
    assert!(none.is_empty(), "{none:?}");

    // 4. Active ODCS contract for (public, orders) exempts `orders` under `any` and `write`.
    let mut contracted_topo = base_topo.clone();
    contracted_topo.data_contracts.contracts.push(DataContract {
        id: "urn:datacontract:shop:orders".into(),
        name: "orders".into(),
        status: "active".into(),
        service: Some("billing".into()),
        objects: vec![DataContractObject {
            name: "orders".into(),
            physical_name: Some("orders".into()),
            schema: Some("public".into()),
            ..DataContractObject::default()
        }],
        ..DataContract::default()
    });
    let after_contract =
        evaluate_service_rules_with(&ctx, std::slice::from_ref(&rule_write), || {
            Ok(contracted_topo.clone())
        })
        .unwrap();
    assert!(
        after_contract.is_empty(),
        "active ODCS contract must exempt orders: {after_contract:?}"
    );

    // 5. Draft ODCS contract does NOT exempt.
    let mut draft_topo = contracted_topo.clone();
    draft_topo.data_contracts.contracts[0].status = "draft".into();
    let draft_res =
        evaluate_service_rules_with(&ctx, std::slice::from_ref(&rule_write), || Ok(draft_topo))
            .unwrap();
    assert_eq!(draft_res.len(), 1);

    // 6. Active ODCS contract with `contract_undeclared_writer` under `write` MUST NOT exempt.
    let mut undeclared_topo = contracted_topo;
    undeclared_topo
        .data_contracts
        .findings
        .push(DataContractFinding {
            kind: "contract_undeclared_writer".into(),
            contract_id: "urn:datacontract:shop:orders".into(),
            subject: "orders".into(),
            message: "reporting writes orders".into(),
            services: vec!["reporting".into()],
            evidence: vec![],
        });
    let undeclared_res =
        evaluate_service_rules_with(&ctx, &[rule_write], || Ok(undeclared_topo)).unwrap();
    assert_eq!(undeclared_res.len(), 1, "{undeclared_res:?}");
}

#[test]
fn forbid_shared_table_reads_real_odcs_contract_from_fixture_directory() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/fitness-functions/04/odcs-shop");
    let attrs = empty_attrs();
    let paths = BTreeMap::new();
    let ctx = ServiceEvalContext {
        root: &fixture,
        attrs: &attrs,
        source_paths: &paths,
    };

    // Without unless_contracted: real `orders` shared table is detected as a violation.
    let strict = CustomRule {
        id: "strict-no-shared".into(),
        kind: Some(FitnessRuleKind::ForbidSharedTable),
        unless_contracted: Some(false),
        ..CustomRule::default()
    };
    let strict_findings = evaluate_service_rules(&ctx, &[strict]).unwrap();
    assert_eq!(strict_findings.len(), 1, "{strict_findings:?}");

    // With unless_contracted = true: real `orders.odcs.yaml` active contract exempts it!
    let contracted = CustomRule {
        id: "contracted-no-shared".into(),
        kind: Some(FitnessRuleKind::ForbidSharedTable),
        unless_contracted: Some(true),
        ..CustomRule::default()
    };
    let contracted_findings = evaluate_service_rules(&ctx, &[contracted]).unwrap();
    assert!(
        contracted_findings.is_empty(),
        "real active ODCS contract should exempt shared table: {contracted_findings:?}"
    );
}

#[test]
fn forbid_direct_table_access_checks_evidence_lines_unless_and_ignores_lookalike_dir() {
    let graph = Graph {
        schema_version: 1,
        root: "/direct".into(),
        nodes: vec![
            Node {
                id: NodeId(0),
                name: "ui/orders_page.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(1),
                name: "ui/admin/report.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(2),
                name: "ui_extra/query.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
        ],
        edges: vec![],
        semantic: None,
        review_kpis: None,
    };
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let paths = BTreeMap::from([
        ("ui/orders_page.ts".into(), "src/ui/orders_page.ts".into()),
        ("ui/admin/report.ts".into(), "src/ui/admin/report.ts".into()),
        ("ui_extra/query.ts".into(), "src/ui_extra/query.ts".into()),
    ]);
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };

    let mut topo = ServiceTopology::default();
    topo.datastores.accesses.push(TableAccess {
        service: "web".into(),
        table: "orders".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![
            ServiceEvidence {
                file: "src/ui/orders_page.ts".into(),
                pointer: String::new(),
                line: Some(42),
                description: "SELECT * FROM orders".into(),
            },
            ServiceEvidence {
                file: "src/ui/admin/report.ts".into(),
                pointer: String::new(),
                line: Some(15),
                description: "SELECT * FROM orders".into(),
            },
            ServiceEvidence {
                file: "src/ui_extra/query.ts".into(),
                pointer: String::new(),
                line: Some(9),
                description: "SELECT * FROM orders".into(),
            },
        ],
    });
    topo.datastores.tables.push(ServiceTable {
        service: "web".into(),
        name: "sessions".into(),
        evidence: vec![ServiceEvidence {
            file: "src/ui/orders_page.ts".into(),
            pointer: String::new(),
            line: Some(77),
            description: "CREATE TABLE sessions".into(),
        }],
        ..ServiceTable::default()
    });

    let rule = CustomRule {
        id: "ui-no-sql".into(),
        kind: Some(FitnessRuleKind::ForbidDirectTableAccess),
        scope: Some(StringOrList::from(&["ui/**"][..])),
        unless: Some(StringOrList::from(&["ui/admin/**"][..])),
        access_mode: Some(TableRuleMode::Any),
        ..CustomRule::default()
    };

    let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
    // ui/orders_page.ts hits `orders` (accesses, line 42) and `sessions` (tables, line 77).
    // ui/admin/report.ts is exempted by unless; ui_extra/query.ts is a lookalike (ignored).
    assert_eq!(findings.len(), 2, "{findings:?}");
    let lines: Vec<u32> = findings
        .iter()
        .flat_map(|f| f.evidence.iter().map(|e| e.line))
        .collect();
    assert!(lines.contains(&42), "{lines:?}");
    assert!(lines.contains(&77), "{lines:?}");
    assert!(findings.iter().all(|f| f.nodes == ["ui/orders_page.ts"]));
}

#[test]
fn forbid_sync_call_from_event_handler_allows_event_forwarding_and_honors_unless() {
    let attrs = empty_attrs();
    let paths = BTreeMap::new();
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };

    let mut topo = ServiceTopology::default();
    topo.routes.push(ServiceRoute {
        service: "billing".into(),
        method: "EVENT".into(),
        path: "order.created".into(),
        file: "services/billing/consumer.ts".into(),
        line: 10,
        steps: vec![
            RouteStep {
                to: "analytics".into(),
                method: "EVENT".into(),
                path: "invoice.issued".into(),
                line: 14,
                parallel: false,
            },
            RouteStep {
                to: "inventory".into(),
                method: "POST".into(),
                path: "/reserve".into(),
                line: 18,
                parallel: false,
            },
            RouteStep {
                to: "notifications".into(),
                method: "POST".into(),
                path: "/email".into(),
                line: 22,
                parallel: false,
            },
        ],
        failures: vec![],
        catches: false,
    });
    // Non-event HTTP route making sync call must be ignored.
    topo.routes.push(ServiceRoute {
        service: "api".into(),
        method: "POST".into(),
        path: "/checkout".into(),
        file: "services/api/checkout.ts".into(),
        line: 5,
        steps: vec![RouteStep {
            to: "inventory".into(),
            method: "POST".into(),
            path: "/reserve".into(),
            line: 9,
            parallel: false,
        }],
        failures: vec![],
        catches: false,
    });

    let rule = CustomRule {
        id: "no-sync-in-events".into(),
        kind: Some(FitnessRuleKind::ForbidSyncCallFromEventHandler),
        unless: Some(StringOrList::from(
            &["billing -> service:notifications"][..],
        )),
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    };

    let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
    // EVENT->EVENT (analytics) allowed, billing->notifications exempted, only billing->inventory violates.
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::FitnessRule);
    assert_eq!(findings[0].nodes, ["billing", "inventory"]);
    assert_eq!(findings[0].evidence[0].line, 18);
}

#[test]
fn service_topology_loader_is_strictly_lazy() {
    let attrs = empty_attrs();
    let paths = BTreeMap::new();
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };

    // Non-service rule must NOT invoke topology loader.
    let non_service = CustomRule {
        id: "metric-only".into(),
        kind: Some(FitnessRuleKind::Metric),
        ..CustomRule::default()
    };
    let mut calls = 0usize;
    let res = evaluate_service_rules_with(&ctx, &[non_service], || {
        calls += 1;
        Ok(ServiceTopology::default())
    })
    .unwrap();
    assert!(res.is_empty());
    assert_eq!(calls, 0);

    // Two service rules invoke topology loader at most ONCE.
    let two_service_rules = vec![
        CustomRule {
            id: "s1".into(),
            kind: Some(FitnessRuleKind::ForbidSharedTable),
            ..CustomRule::default()
        },
        CustomRule {
            id: "s2".into(),
            kind: Some(FitnessRuleKind::ForbidSyncCallFromEventHandler),
            ..CustomRule::default()
        },
    ];
    let _ = evaluate_service_rules_with(&ctx, &two_service_rules, || {
        calls += 1;
        Ok(ServiceTopology::default())
    })
    .unwrap();
    assert_eq!(calls, 1);
}

#[test]
fn forbid_direct_table_access_treats_bare_globs_strictly_as_paths_not_service_names() {
    let mut attrs = empty_attrs();
    attrs.nodes.insert(
        NodeId(1),
        svelo_analysis::NodeMeta {
            path: "repositories/order_repo.ts".into(),
            layer: None,
            owners: vec![],
            service: Some("controllers".into()),
        },
    );
    let mut paths = BTreeMap::new();
    paths.insert(
        "repositories/order_repo.ts".into(),
        "repositories/order_repo.ts".into(),
    );
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };

    let mut topo = ServiceTopology::default();
    topo.datastores.accesses.push(TableAccess {
        service: "controllers".into(),
        table: "orders".into(),
        schema: Some("public".into()),
        mode: AccessMode::Read,
        evidence: vec![ServiceEvidence {
            file: "repositories/order_repo.ts".into(),
            pointer: String::new(),
            line: Some(12),
            description: "SELECT * FROM orders".into(),
        }],
    });

    // Bare glob "controllers" is strictly a path selector (ADR 0032 §2): must NOT match
    // repositories/order_repo.ts just because its service is named "controllers".
    let bare_rule = CustomRule {
        id: "bare-path-only".into(),
        kind: Some(FitnessRuleKind::ForbidDirectTableAccess),
        scope: Some(StringOrList::from("controllers")),
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    };
    let bare_findings =
        evaluate_service_rules_with(&ctx, &[bare_rule], || Ok(topo.clone())).unwrap();
    assert!(
        bare_findings
            .iter()
            .all(|f| !f.id.starts_with("fitness:bare-path-only:")),
        "bare glob must not match service name: {bare_findings:?}"
    );

    // Explicit `service:controllers` DOES match.
    let svc_rule = CustomRule {
        id: "explicit-service".into(),
        kind: Some(FitnessRuleKind::ForbidDirectTableAccess),
        scope: Some(StringOrList::from("service:controllers")),
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    };
    let svc_findings = evaluate_service_rules_with(&ctx, &[svc_rule], || Ok(topo)).unwrap();
    assert_eq!(svc_findings.len(), 1, "{svc_findings:?}");
    assert!(svc_findings[0].id.starts_with("fitness:explicit-service:"));
}

fn service_coupling_fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/deep-analysis/service-coupling")
        .join(name)
}

#[test]
fn forbid_service_self_call_triggers_on_direct_self_call_fixture() {
    let root = service_coupling_fixture("direct-self-call");
    let loaded = crate::config::load_config(None, &root).expect("load default config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analyze fixture");

    let mut cfg = Config::default();
    cfg.rules.custom.push(CustomRule {
        id: "no-self-calls".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        severity: FitnessSeverity::Error,
        message: "Services must not call themselves over HTTP or gRPC.".into(),
        ..CustomRule::default()
    });

    let findings = evaluate_fitness_rules(&root, &cfg, &run.graph, &run.report)
        .expect("evaluate forbid_service_self_call");
    assert_eq!(findings.len(), 2, "{findings:?}");
    for finding in &findings {
        assert_eq!(finding.kind, FindingKind::FitnessRule);
        assert_eq!(finding.severity, Severity::Error);
        assert!(
            finding.id.starts_with("fitness:no-self-calls:"),
            "unexpected id: {}",
            finding.id
        );
        let suffix = finding.id.strip_prefix("fitness:no-self-calls:").unwrap();
        assert_eq!(
            suffix.len(),
            64,
            "expected sha256 fingerprint: {}",
            finding.id
        );
        assert_eq!(finding.nodes, vec!["compose.yaml::orders"]);
    }
    assert_ne!(
        findings[0].id, findings[1].id,
        "HTTP and gRPC self-calls must produce distinct stable fingerprints"
    );
    let lines: Vec<u32> = findings
        .iter()
        .flat_map(|f| {
            f.evidence
                .iter()
                .filter(|e| e.file == "orders/main.go")
                .map(|e| e.line)
        })
        .collect();
    assert!(
        lines.contains(&10),
        "missing HTTP self-call line 10: {findings:?}"
    );
    assert!(
        lines.contains(&21),
        "missing gRPC self-call line 21: {findings:?}"
    );

    // Deterministic repeat run.
    let repeat = evaluate_fitness_rules(&root, &cfg, &run.graph, &run.report).unwrap();
    assert_eq!(findings, repeat);
}

#[test]
fn forbid_service_self_call_honors_scope_unless_and_emits_empty_scope() {
    let attrs = empty_attrs();
    let paths = BTreeMap::new();
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };

    let mut topo = ServiceTopology::default();
    topo.services.push(Service {
        id: "compose.yaml::orders".into(),
        name: "orders".into(),
        compose_file: "compose.yaml".into(),
        build_context: Some("./orders".into()),
        networks: vec![],
        profiles: vec![],
        project: None,
    });
    topo.services.push(Service {
        id: "compose.yaml::billing".into(),
        name: "billing".into(),
        compose_file: "compose.yaml".into(),
        build_context: Some("./billing".into()),
        networks: vec![],
        profiles: vec![],
        project: None,
    });
    topo.self_calls.push(ServiceSelfCall {
        service: "compose.yaml::orders".into(),
        kind: ServiceDependencyKind::HttpCall,
        evidence: vec![ServiceEvidence {
            file: "orders/main.go".into(),
            pointer: "http.NewRequest".into(),
            line: Some(10),
            description: "GET http://orders:8080/health".into(),
        }],
    });
    topo.self_calls.push(ServiceSelfCall {
        service: "compose.yaml::orders".into(),
        kind: ServiceDependencyKind::GrpcCall,
        evidence: vec![ServiceEvidence {
            file: "orders/main.go".into(),
            pointer: "grpc.NewClient".into(),
            line: Some(21),
            description: "orders:5000".into(),
        }],
    });
    topo.self_calls.push(ServiceSelfCall {
        service: "compose.yaml::billing".into(),
        kind: ServiceDependencyKind::HttpCall,
        evidence: vec![ServiceEvidence {
            file: "billing/main.go".into(),
            pointer: "http.NewRequest".into(),
            line: Some(14),
            description: "GET http://billing:8080/ping".into(),
        }],
    });

    // 1. scope = "service:orders" selects only orders (2 findings).
    let scoped_prefix = CustomRule {
        id: "orders-only".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        scope: Some(StringOrList::from("service:orders")),
        ..CustomRule::default()
    };
    let scoped_res =
        evaluate_service_rules_with(&ctx, &[scoped_prefix], || Ok(topo.clone())).unwrap();
    assert_eq!(scoped_res.len(), 2, "{scoped_res:?}");
    assert!(
        scoped_res
            .iter()
            .all(|f| f.nodes == vec!["compose.yaml::orders"])
    );

    // 2. Plain glob scope = "billing" selects only billing (1 finding).
    let scoped_plain = CustomRule {
        id: "billing-only".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        scope: Some(StringOrList::from("billing")),
        ..CustomRule::default()
    };
    let billing_res =
        evaluate_service_rules_with(&ctx, &[scoped_plain], || Ok(topo.clone())).unwrap();
    assert_eq!(billing_res.len(), 1, "{billing_res:?}");
    assert_eq!(billing_res[0].nodes, vec!["compose.yaml::billing"]);

    // 3. scope matching zero known services emits `fitness-empty-scope:<rule_id>`.
    let empty_scope = CustomRule {
        id: "ghost-scope".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        scope: Some(StringOrList::from("service:nonexistent")),
        ..CustomRule::default()
    };
    let empty_res = evaluate_service_rules_with(&ctx, &[empty_scope], || Ok(topo.clone())).unwrap();
    assert_eq!(empty_res.len(), 1, "{empty_res:?}");
    assert_eq!(empty_res[0].id, "fitness-empty-scope:ghost-scope");
    assert_eq!(empty_res[0].severity, Severity::Info);

    // 4. Lookalike scope "order" (missing trailing 's') does NOT match "orders" -> empty scope.
    let lookalike_scope = CustomRule {
        id: "lookalike-scope".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        scope: Some(StringOrList::from("service:order")),
        ..CustomRule::default()
    };
    let lookalike_res =
        evaluate_service_rules_with(&ctx, &[lookalike_scope], || Ok(topo.clone())).unwrap();
    assert_eq!(lookalike_res.len(), 1, "{lookalike_res:?}");
    assert_eq!(lookalike_res[0].id, "fitness-empty-scope:lookalike-scope");

    // 5. unless = "service:orders" exempts orders and keeps only billing.
    let unless_svc = CustomRule {
        id: "no-self-except-orders".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        unless: Some(StringOrList::from("service:orders")),
        ..CustomRule::default()
    };
    let unless_res = evaluate_service_rules_with(&ctx, &[unless_svc], || Ok(topo.clone())).unwrap();
    assert_eq!(unless_res.len(), 1, "{unless_res:?}");
    assert_eq!(unless_res[0].nodes, vec!["compose.yaml::billing"]);

    // 6. unless = "path:orders/main.go" exempts orders' evidence and keeps only billing.
    let unless_path = CustomRule {
        id: "no-self-except-path".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        unless: Some(StringOrList::from("path:orders/main.go")),
        ..CustomRule::default()
    };
    let path_res = evaluate_service_rules_with(&ctx, &[unless_path], || Ok(topo)).unwrap();
    assert_eq!(path_res.len(), 1, "{path_res:?}");
    assert_eq!(path_res[0].nodes, vec!["compose.yaml::billing"]);
}

#[test]
fn forbid_service_self_call_honors_shared_libraries_without_false_positives() {
    // 1. shared-library fixture: calls in `libs/shared-*` must never trigger self-call findings.
    let shared_root = service_coupling_fixture("shared-library");
    let loaded = crate::config::load_config(None, &shared_root).expect("load config");
    let run = analyze_run_quiet(&shared_root, &loaded, Level::Module).expect("analyze fixture");
    let mut cfg = Config {
        services: ServicesConfig {
            shared_libraries: vec!["libs/shared-*".into()],
            module_mappings: BTreeMap::new(),
        },
        ..Config::default()
    };
    cfg.rules.custom.push(CustomRule {
        id: "no-self-calls".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    });
    let shared_findings =
        evaluate_fitness_rules(&shared_root, &cfg, &run.graph, &run.report).unwrap();
    assert!(
        shared_findings.is_empty(),
        "configured shared_libraries must prevent false self-call findings: {shared_findings:?}"
    );

    // 2. module-mappings fixture: CoreSdk is a shared library (no false gRPC self-call),
    //    while direct HTTP self-call in src/Orders/Program.cs:1 IS reported.
    let mapped_root = service_coupling_fixture("module-mappings");
    let mapped_loaded = crate::config::load_config(None, &mapped_root).expect("load config");
    let mapped_run =
        analyze_run_quiet(&mapped_root, &mapped_loaded, Level::Module).expect("analyze fixture");
    let mut mapped_cfg = Config {
        services: ServicesConfig {
            shared_libraries: vec!["CoreSdk".into()],
            module_mappings: BTreeMap::from([("*.Shared".into(), "orders".into())]),
        },
        ..Config::default()
    };
    mapped_cfg.rules.custom.push(CustomRule {
        id: "no-self-calls".into(),
        kind: Some(FitnessRuleKind::ForbidServiceSelfCall),
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    });
    let mapped_findings = evaluate_fitness_rules(
        &mapped_root,
        &mapped_cfg,
        &mapped_run.graph,
        &mapped_run.report,
    )
    .unwrap();
    assert_eq!(mapped_findings.len(), 1, "{mapped_findings:?}");
    assert!(
        mapped_findings[0]
            .evidence
            .iter()
            .any(|e| e.file == "src/Orders/Program.cs" && e.line == 1),
        "expected direct orders HTTP self-call evidence: {:?}",
        mapped_findings[0].evidence
    );
}

fn compose_service(id: &str, name: &str) -> Service {
    Service {
        id: id.into(),
        name: name.into(),
        compose_file: "docker-compose.yml".into(),
        build_context: None,
        networks: vec![],
        profiles: vec![],
        project: None,
    }
}

fn compose_shared_topology() -> ServiceTopology {
    let mut topo = ServiceTopology::default();
    topo.services.extend([
        compose_service("docker-compose.yml::orders", "order-svc"),
        compose_service("docker-compose.yml::billing", "billing"),
        compose_service("docker-compose.yml::orders-archive", "orders-archive"),
    ]);
    let shared = |svc: &str, table: &str| SharedDatastore {
        datastore: "postgres".into(),
        scope: SharedDatastoreScope::Table,
        database: Some("shop".into()),
        services: vec![svc.into(), "docker-compose.yml::billing".into()],
        tables: vec![table.into()],
        disjoint_tables: false,
        writers: vec![],
        contracts: vec![],
    };
    topo.datastores.shared.extend([
        shared("docker-compose.yml::orders", "orders_tbl"),
        shared("docker-compose.yml::orders-archive", "archive_tbl"),
    ]);
    topo
}

#[test]
fn forbid_shared_table_matches_compose_id_short_name_and_explicit_name() {
    let (attrs, paths) = (empty_attrs(), BTreeMap::new());
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };
    let topo = compose_shared_topology();

    for scope in [
        "orders",
        "order-svc",
        "docker-compose.yml::orders",
        "service:orders",
    ] {
        let rule = CustomRule {
            id: "shared-orders".into(),
            kind: Some(FitnessRuleKind::ForbidSharedTable),
            scope: Some(StringOrList::from(scope)),
            ..CustomRule::default()
        };
        let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
        assert_eq!(findings.len(), 1, "scope={scope:?}: {findings:?}");
        assert!(
            findings[0].id.starts_with("fitness:shared-orders:"),
            "scope={scope:?}: {findings:?}"
        );
        let msg = findings[0].message.as_deref().unwrap_or_default();
        assert!(msg.contains("orders_tbl"), "scope={scope:?}: {msg}");
        assert!(!msg.contains("archive_tbl"), "scope={scope:?}: {msg}");
    }
}

#[test]
fn forbid_shared_table_unless_matches_compose_names_and_ignores_lookalike() {
    let (attrs, paths) = (empty_attrs(), BTreeMap::new());
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };
    let topo = compose_shared_topology();

    for unless in [
        "orders -> table:orders_tbl",
        "service:order-svc -> table:orders_tbl",
    ] {
        let rule = CustomRule {
            id: "exempt-orders".into(),
            kind: Some(FitnessRuleKind::ForbidSharedTable),
            unless: Some(StringOrList::from(unless)),
            ..CustomRule::default()
        };
        let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
        assert_eq!(findings.len(), 1, "unless={unless:?}: {findings:?}");
        let msg = findings[0].message.as_deref().unwrap_or_default();
        assert!(msg.contains("archive_tbl"), "unless={unless:?}: {msg}");
    }

    let lookalike_unless = CustomRule {
        id: "lookalike-unless".into(),
        kind: Some(FitnessRuleKind::ForbidSharedTable),
        unless: Some(StringOrList::from("orders -> table:archive_tbl")),
        ..CustomRule::default()
    };
    let kept = evaluate_service_rules_with(&ctx, &[lookalike_unless], || Ok(topo)).unwrap();
    assert_eq!(
        kept.len(),
        2,
        "orders must not exempt lookalike orders-archive: {kept:?}"
    );
}

#[test]
fn forbid_shared_table_emits_empty_scope_only_when_no_service_or_table_matches() {
    let (attrs, paths) = (empty_attrs(), BTreeMap::new());
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };
    let mut topo = ServiceTopology::default();
    topo.services.extend([
        compose_service("docker-compose.yml::orders-archive", "orders-archive"),
        compose_service("docker-compose.yml::billing", "billing"),
    ]);
    topo.datastores.tables.push(ServiceTable {
        service: "docker-compose.yml::billing".into(),
        name: "invoices".into(),
        ..ServiceTable::default()
    });

    for (rule_id, scope) in [
        ("ghost-svc", "nonexistent"),
        ("ghost-tbl", "table:ghost_table"),
        ("lookalike-only", "orders"),
    ] {
        let rule = CustomRule {
            id: rule_id.into(),
            kind: Some(FitnessRuleKind::ForbidSharedTable),
            scope: Some(StringOrList::from(scope)),
            ..CustomRule::default()
        };
        let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
        assert_eq!(findings.len(), 1, "scope={scope:?}: {findings:?}");
        assert_eq!(findings[0].id, format!("fitness-empty-scope:{rule_id}"));
        assert_eq!(findings[0].severity, Severity::Info);
        assert_eq!(findings[0].kind, FindingKind::FitnessRule);
    }

    for (rule_id, scope) in [("known-svc", "billing"), ("known-tbl", "table:invoices")] {
        let rule = CustomRule {
            id: rule_id.into(),
            kind: Some(FitnessRuleKind::ForbidSharedTable),
            scope: Some(StringOrList::from(scope)),
            ..CustomRule::default()
        };
        let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
        assert!(
            findings.is_empty(),
            "known scope {scope:?} must not emit empty-scope finding: {findings:?}"
        );
    }
}

#[test]
fn forbid_direct_table_access_matches_compose_service_prefix_not_bare_or_lookalike() {
    let (attrs, paths) = (empty_attrs(), BTreeMap::new());
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };
    let mut topo = ServiceTopology::default();
    topo.services.extend([
        compose_service("docker-compose.yml::orders", "order-svc"),
        compose_service("docker-compose.yml::orders-archive", "orders-archive"),
    ]);
    let mk_access = |svc: &str, tbl: &str, file: &str, line: u32| TableAccess {
        service: svc.into(),
        table: tbl.into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![ServiceEvidence {
            file: file.into(),
            pointer: String::new(),
            line: Some(line),
            description: format!("SELECT * FROM {tbl}"),
        }],
    };
    topo.datastores.accesses.extend([
        mk_access(
            "docker-compose.yml::orders",
            "orders_tbl",
            "repositories/order_repo.ts",
            11,
        ),
        mk_access(
            "docker-compose.yml::orders-archive",
            "archive_tbl",
            "repositories/archive_repo.ts",
            22,
        ),
    ]);

    for scope in ["service:orders", "service:order-svc"] {
        let rule = CustomRule {
            id: "direct-orders".into(),
            kind: Some(FitnessRuleKind::ForbidDirectTableAccess),
            scope: Some(StringOrList::from(scope)),
            ..CustomRule::default()
        };
        let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
        assert_eq!(findings.len(), 1, "scope={scope:?}: {findings:?}");
        assert_eq!(findings[0].nodes, ["repositories/order_repo.ts"]);
        assert_eq!(findings[0].evidence[0].line, 11);
    }

    let unless_rule = CustomRule {
        id: "direct-unless".into(),
        kind: Some(FitnessRuleKind::ForbidDirectTableAccess),
        scope: Some(StringOrList::from("repositories/**")),
        unless: Some(StringOrList::from("service:orders")),
        ..CustomRule::default()
    };
    let unless_res =
        evaluate_service_rules_with(&ctx, &[unless_rule], || Ok(topo.clone())).unwrap();
    assert_eq!(unless_res.len(), 1, "{unless_res:?}");
    assert_eq!(unless_res[0].nodes, ["repositories/archive_repo.ts"]);

    let bare_rule = CustomRule {
        id: "direct-bare".into(),
        kind: Some(FitnessRuleKind::ForbidDirectTableAccess),
        scope: Some(StringOrList::from("orders")),
        ..CustomRule::default()
    };
    let bare_res = evaluate_service_rules_with(&ctx, &[bare_rule], || Ok(topo)).unwrap();
    assert!(
        bare_res
            .iter()
            .all(|f| !f.id.starts_with("fitness:direct-bare:")),
        "bare glob must remain a file path selector: {bare_res:?}"
    );
}

#[test]
fn forbid_sync_call_from_event_handler_matches_compose_scope_and_step_to() {
    let (attrs, paths) = (empty_attrs(), BTreeMap::new());
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };
    let mut topo = ServiceTopology::default();
    topo.services.extend([
        compose_service("docker-compose.yml::orders", "order-svc"),
        compose_service("docker-compose.yml::billing", "billing-svc"),
        compose_service("docker-compose.yml::orders-archive", "orders-archive"),
    ]);
    let mk_step = |to: &str, path: &str, line: u32| RouteStep {
        to: to.into(),
        method: "POST".into(),
        path: path.into(),
        line,
        parallel: false,
    };
    let mk_ev = |svc: &str, path: &str, file: &str, steps: Vec<RouteStep>| ServiceRoute {
        service: svc.into(),
        method: "EVENT".into(),
        path: path.into(),
        file: file.into(),
        line: 5,
        steps,
        failures: vec![],
        catches: false,
    };
    topo.routes.extend([
        mk_ev(
            "docker-compose.yml::orders",
            "order.created",
            "services/orders/ev.ts",
            vec![mk_step("docker-compose.yml::billing", "/charge", 10)],
        ),
        mk_ev(
            "docker-compose.yml::orders-archive",
            "order.archived",
            "services/archive/ev.ts",
            vec![mk_step("docker-compose.yml::billing", "/charge", 11)],
        ),
        mk_ev(
            "docker-compose.yml::billing",
            "invoice.paid",
            "services/billing/ev.ts",
            vec![
                mk_step("docker-compose.yml::orders", "/mark-paid", 20),
                mk_step("docker-compose.yml::orders-archive", "/archive", 25),
            ],
        ),
    ]);

    for scope in ["service:orders", "service:order-svc"] {
        let rule = CustomRule {
            id: "event-orders".into(),
            kind: Some(FitnessRuleKind::ForbidSyncCallFromEventHandler),
            scope: Some(StringOrList::from(scope)),
            ..CustomRule::default()
        };
        let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
        assert_eq!(findings.len(), 1, "scope={scope:?}: {findings:?}");
        assert_eq!(
            findings[0].nodes,
            ["docker-compose.yml::orders", "docker-compose.yml::billing"]
        );
    }

    for unless in [
        "docker-compose.yml::billing -> service:orders",
        "service:billing-svc -> service:order-svc",
    ] {
        let rule = CustomRule {
            id: "event-unless-step-to".into(),
            kind: Some(FitnessRuleKind::ForbidSyncCallFromEventHandler),
            scope: Some(StringOrList::from("service:billing")),
            unless: Some(StringOrList::from(unless)),
            ..CustomRule::default()
        };
        let findings = evaluate_service_rules_with(&ctx, &[rule], || Ok(topo.clone())).unwrap();
        assert_eq!(findings.len(), 1, "unless={unless:?}: {findings:?}");
        assert_eq!(
            findings[0].nodes,
            [
                "docker-compose.yml::billing",
                "docker-compose.yml::orders-archive"
            ]
        );
        assert_eq!(findings[0].evidence[0].line, 25);
    }
}

#[test]
fn forbid_shared_table_many_services_same_short_name_scales_linearly() {
    let (attrs, paths) = (empty_attrs(), BTreeMap::new());
    let ctx = ServiceEvalContext {
        root: Path::new("."),
        attrs: &attrs,
        source_paths: &paths,
    };
    let build = |n: usize| {
        let mut topo = ServiceTopology::default();
        for i in 0..n {
            let orders_id = format!("compose-{i}.yml::orders");
            let billing_id = format!("compose-{i}.yml::billing");
            topo.services.push(compose_service(&orders_id, "orders"));
            topo.services.push(compose_service(&billing_id, "billing"));
            topo.datastores.shared.push(SharedDatastore {
                datastore: format!("pg-{i}"),
                scope: SharedDatastoreScope::Table,
                database: Some("shop".into()),
                services: vec![orders_id, billing_id],
                tables: vec![format!("t_{i}")],
                disjoint_tables: false,
                writers: vec![],
                contracts: vec![],
            });
        }
        topo
    };
    let rule = CustomRule {
        id: "shared-many-orders".into(),
        kind: Some(FitnessRuleKind::ForbidSharedTable),
        scope: Some(StringOrList::from("orders")),
        unless: Some(StringOrList::from("other -> table:t_*")),
        ..CustomRule::default()
    };
    let (small, large) = (build(200), build(800));
    let run = |topo: &ServiceTopology, expected: usize| {
        let res =
            evaluate_service_rules_with(&ctx, std::slice::from_ref(&rule), || Ok(topo.clone()))
                .unwrap();
        assert_eq!(
            res.len(),
            expected,
            "all services sharing short name 'orders' must match"
        );
    };
    run(&small, 200);
    let (small_cpu, large_cpu) = fastest_pair(3, || run(&small, 200), || run(&large, 800));
    assert!(small_cpu >= MIN_SMALL_SECS, "small_cpu={small_cpu:.4}s");
    let ratio = large_cpu / small_cpu;
    assert!(
        ratio < 8.0,
        "4x services sharing short name took {ratio:.2}x CPU ({small_cpu:.4}s vs {large_cpu:.4}s)"
    );
}
