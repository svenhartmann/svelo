use crate::service_coupling::{ServiceMapper, safe_resolve_relative};
use crate::services::{analyze_services, analyze_services_with_config};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use svelo_core::{
    CanonicalPath, Edge, Graph, Node, NodeId, NodeKind, Ref, ServiceDependencyKind as Kind,
    ServicesConfig, SveloError,
};

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/deep-analysis/service-coupling")
        .join(name)
}

fn graph_with_edges(root: &Path, files: &[&str], edges: &[(usize, usize)]) -> Graph {
    let nodes = files
        .iter()
        .enumerate()
        .map(|(idx, name)| Node {
            id: NodeId(idx as u32),
            name: (*name).to_string(),
            kind: NodeKind::File,
            parent: None,
            lang: None,
        })
        .collect();
    let edges = edges
        .iter()
        .map(|&(from, to)| Edge {
            from: NodeId(from as u32),
            to: NodeId(to as u32),
            refs: vec![Ref {
                file: files[from].to_string(),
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
fn direct_go_http_and_grpc_self_calls_recorded_without_altering_dependencies_or_cycles() {
    let root = fixture_dir("direct-self-call");
    let report = analyze_services(&root).expect("direct self-call fixture should analyze");

    assert!(
        report.dependencies.iter().all(|d| d.from != d.to),
        "self-calls must never appear in dependencies: {:?}",
        report.dependencies
    );
    assert!(
        report.cycles.is_empty(),
        "self-calls must not alter service cycles: {:?}",
        report.cycles
    );
    assert!(
        report.dependencies.iter().any(|d| {
            d.from == "compose.yaml::orders"
                && d.to == "compose.yaml::billing"
                && d.kind == Kind::HttpCall
        }),
        "normal orders -> billing HttpCall must remain intact: {:?}",
        report.dependencies
    );

    assert_eq!(report.self_calls.len(), 2, "{:?}", report.self_calls);
    assert_eq!(report.self_calls[0].service, "compose.yaml::orders");
    assert_eq!(report.self_calls[0].kind, Kind::HttpCall);
    assert!(
        report.self_calls[0]
            .evidence
            .iter()
            .any(|e| e.file == "orders/main.go" && e.line == Some(10)),
        "expected orders/main.go:10 HTTP self-call evidence: {:?}",
        report.self_calls[0].evidence
    );

    assert_eq!(report.self_calls[1].service, "compose.yaml::orders");
    assert_eq!(report.self_calls[1].kind, Kind::GrpcCall);
    assert!(
        report.self_calls[1]
            .evidence
            .iter()
            .any(|e| e.file == "orders/main.go" && e.line == Some(21)),
        "expected orders/main.go:21 gRPC self-call evidence: {:?}",
        report.self_calls[1].evidence
    );

    // Deterministic repeat run.
    assert_eq!(report, analyze_services(&root).unwrap());
}

#[test]
fn shared_library_calls_attributed_to_consuming_services_with_zero_false_self_calls() {
    let root = fixture_dir("shared-library");
    let graph = graph_with_edges(
        &root,
        &[
            "billing/main.go",
            "orders/main.go",
            "libs/shared-client/client.go",
        ],
        &[(0, 2), (1, 2)],
    );
    let config = ServicesConfig {
        shared_libraries: vec!["libs/shared-*".into()],
        module_mappings: BTreeMap::new(),
    };

    let report =
        analyze_services_with_config(&root, &config, Some(&graph)).expect("shared library fixture");

    assert!(
        report.self_calls.is_empty(),
        "calls from shared library must never produce false self-calls: {:?}",
        report.self_calls
    );
    assert!(
        report
            .dependencies
            .iter()
            .all(|d| !d.from.starts_with("shared-lib:")),
        "temporary shared-lib markers must not leak: {:?}",
        report.dependencies
    );
    for kind in [Kind::HttpCall, Kind::GrpcCall] {
        let edge = report
            .dependencies
            .iter()
            .find(|d| {
                d.from == "compose.yaml::billing"
                    && d.to == "compose.yaml::orders"
                    && d.kind == kind
            })
            .unwrap_or_else(|| {
                panic!(
                    "expected billing -> orders ({kind:?}) attributed from shared library: {:?}",
                    report.dependencies
                )
            });
        assert!(
            edge.evidence
                .iter()
                .any(|e| e.file == "libs/shared-client/client.go" && e.line.is_some()),
            "expected shared-library file:line evidence: {:?}",
            edge.evidence
        );
    }
}

#[test]
fn shared_library_without_consumers_produces_zero_self_calls_and_diagnostic() {
    let root = fixture_dir("shared-library");
    let config = ServicesConfig {
        shared_libraries: vec!["libs/shared-*".into()],
        module_mappings: BTreeMap::new(),
    };

    let report = analyze_services_with_config(&root, &config, None).expect("unattributed run");

    assert!(report.self_calls.is_empty(), "{:?}", report.self_calls);
    assert!(
        report
            .dependencies
            .iter()
            .all(|d| !matches!(d.kind, Kind::HttpCall | Kind::GrpcCall)),
        "unattributed shared library calls must not fabricate edges: {:?}",
        report.dependencies
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.message.contains("shared library") && d.message.contains("unattributed")),
        "expected unattributed diagnostic: {:?}",
        report.diagnostics
    );
}

#[test]
fn module_mappings_and_dotnet_project_references_attribute_calls_and_reject_lookalikes() {
    let root = fixture_dir("module-mappings");
    let config = ServicesConfig {
        shared_libraries: vec!["CoreSdk".into()],
        module_mappings: BTreeMap::from([("*.Shared".into(), "orders".into())]),
    };

    let report =
        analyze_services_with_config(&root, &config, None).expect("module-mappings fixture");

    let orders_id = "aspire:src/Host/AppHost.cs::orders";
    let billing_id = "aspire:src/Host/AppHost.cs::billing";

    // Direct self-call in src/Orders/Program.cs:1 (HttpCall only — no false GrpcCall self-call from CoreSdk).
    assert_eq!(report.self_calls.len(), 1, "{:?}", report.self_calls);
    assert_eq!(report.self_calls[0].service, orders_id);
    assert_eq!(report.self_calls[0].kind, Kind::HttpCall);
    assert!(
        report.self_calls[0]
            .evidence
            .iter()
            .any(|e| e.file == "src/Orders/Program.cs" && e.line == Some(1)),
        "{:?}",
        report.self_calls[0].evidence
    );

    // Orders.Shared mapped via "*.Shared" -> "orders" calls billing; SharedHelper lookalike is NOT mapped.
    let orders_to_billing = report
        .dependencies
        .iter()
        .find(|d| d.from == orders_id && d.to == billing_id && d.kind == Kind::HttpCall)
        .unwrap_or_else(|| {
            panic!(
                "expected orders -> billing from Orders.Shared: {:?}",
                report.dependencies
            )
        });
    assert!(
        orders_to_billing
            .evidence
            .iter()
            .any(|e| e.file == "src/Orders.Shared/BillingClient.cs" && e.line == Some(1)),
        "{:?}",
        orders_to_billing.evidence
    );
    assert!(
        orders_to_billing
            .evidence
            .iter()
            .all(|e| !e.file.contains("SharedHelper")),
        "lookalike SharedHelper must not match *.Shared: {:?}",
        orders_to_billing.evidence
    );

    // CoreSdk shared library imported by Billing & Orders via ProjectReference -> billing -> orders (GrpcCall).
    let billing_to_orders = report
        .dependencies
        .iter()
        .find(|d| d.from == billing_id && d.to == orders_id && d.kind == Kind::GrpcCall)
        .unwrap_or_else(|| {
            panic!(
                "expected billing -> orders GrpcCall from CoreSdk: {:?}",
                report.dependencies
            )
        });
    assert!(
        billing_to_orders
            .evidence
            .iter()
            .any(|e| e.file == "src/CoreSdk/OrdersSdkClient.cs" && e.line == Some(1)),
        "{:?}",
        billing_to_orders.evidence
    );
}

#[test]
fn module_mappings_remaps_deployed_service_and_promotes_mapped_self_call() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("orders")).unwrap();
    fs::create_dir_all(root.join("orders-shared")).unwrap();
    fs::write(
        root.join("compose.yaml"),
        "services:\n  orders:\n    build: ./orders\n  orders.shared:\n    build: ./orders-shared\n",
    )
    .unwrap();
    fs::write(root.join("orders/go.mod"), "module orders\n").unwrap();
    fs::write(
        root.join("orders/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    fs::write(root.join("orders-shared/go.mod"), "module orders.shared\n").unwrap();
    fs::write(
        root.join("orders-shared/main.go"),
        "package main\nimport \"net/http\"\nfunc f(c *http.Client) {\n\treq, _ := http.NewRequest(\"GET\", \"http://orders:8080/ping\", nil)\n\tc.Do(req)\n}\n",
    )
    .unwrap();

    let config = ServicesConfig {
        shared_libraries: Vec::new(),
        module_mappings: BTreeMap::from([("orders.shared".into(), "orders".into())]),
    };
    let report = analyze_services_with_config(root, &config, None).unwrap();

    assert!(
        report.dependencies.iter().all(|d| d.from != d.to),
        "{:?}",
        report.dependencies
    );
    assert_eq!(report.self_calls.len(), 1, "{:?}", report.self_calls);
    assert_eq!(report.self_calls[0].service, "compose.yaml::orders");
    assert_eq!(report.self_calls[0].kind, Kind::HttpCall);
    assert!(
        report.self_calls[0]
            .evidence
            .iter()
            .any(|e| e.file == "orders-shared/main.go" && e.line == Some(4))
    );
}

#[test]
fn service_mapper_resolves_files_respects_specificity_and_rejects_invalid_globs() {
    let root = fixture_dir("module-mappings");
    let topo = analyze_services(&root).unwrap();
    let config = ServicesConfig {
        shared_libraries: vec!["CoreSdk".into()],
        module_mappings: BTreeMap::from([
            ("*".into(), "fallback".into()),
            ("*.Shared".into(), "orders".into()),
        ]),
    };
    let mapper = ServiceMapper::new(&topo, &config).unwrap();

    assert!(mapper.is_shared_library("src/CoreSdk/OrdersSdkClient.cs"));
    assert!(mapper.is_shared_library("CoreSdk"));
    assert!(!mapper.is_shared_library("src/Orders/Program.cs"));
    assert_eq!(
        mapper.resolve_file_service("src/Orders.Shared/BillingClient.cs"),
        Some("aspire:src/Host/AppHost.cs::orders".to_string())
    );
    assert_eq!(
        mapper.resolve_file_service("src/CoreSdk/OrdersSdkClient.cs"),
        None
    );

    let invalid = ServicesConfig {
        shared_libraries: vec!["[broken".into()],
        module_mappings: BTreeMap::new(),
    };
    assert!(matches!(
        ServiceMapper::new(&topo, &invalid),
        Err(SveloError::Config(_))
    ));
}

#[test]
fn default_analyze_services_omits_self_calls_when_none_exist() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("compose.yaml"),
        "services:\n  a:\n    image: a\n  b:\n    image: b\n",
    )
    .unwrap();
    let report = analyze_services(dir.path()).unwrap();
    assert!(report.self_calls.is_empty());
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("self_calls"), "{json}");
}

#[test]
fn self_call_evidence_is_sorted_by_file_and_line_and_configured_http_is_excluded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("orders")).unwrap();
    fs::write(
        root.join("compose.yaml"),
        "services:\n  orders:\n    build: ./orders\n    environment:\n      HEALTH: http://orders:8080/health\n",
    )
    .unwrap();
    fs::write(root.join("orders/go.mod"), "module orders\n").unwrap();
    fs::write(
        root.join("orders/z.go"),
        "package main\nimport \"net/http\"\nfunc z(c *http.Client) {\n\treq, _ := http.NewRequest(\"GET\", \"http://orders:8080/z\", nil)\n\tc.Do(req)\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("orders/a.go"),
        "package main\nimport \"net/http\"\nfunc a1(c *http.Client) {\n\tr1, _ := http.NewRequest(\"GET\", \"http://orders:8080/1\", nil)\n\tc.Do(r1)\n}\nfunc a2(c *http.Client) {\n\tr2, _ := http.NewRequest(\"GET\", \"http://orders:8080/2\", nil)\n\tc.Do(r2)\n}\n",
    )
    .unwrap();

    let report = analyze_services(root).unwrap();
    assert_eq!(report.self_calls.len(), 1, "{:?}", report.self_calls);
    assert_eq!(report.self_calls[0].kind, Kind::HttpCall);
    let sites: Vec<(&str, Option<u32>)> = report.self_calls[0]
        .evidence
        .iter()
        .filter(|e| e.file.ends_with(".go"))
        .map(|e| (e.file.as_str(), e.line))
        .collect();
    assert_eq!(
        sites,
        vec![
            ("orders/a.go", Some(4)),
            ("orders/a.go", Some(8)),
            ("orders/z.go", Some(4)),
        ]
    );
}

#[test]
fn transitive_shared_library_imports_attribute_to_consuming_service_without_false_self_calls() {
    let root = fixture_dir("shared-library");
    let graph = graph_with_edges(
        &root,
        &[
            "billing/main.go",
            "orders/main.go",
            "libs/shared-facade/facade.go",
            "libs/shared-client/client.go",
        ],
        &[(0, 2), (1, 2), (2, 3)],
    );
    let config = ServicesConfig {
        shared_libraries: vec!["libs/shared-*".into()],
        module_mappings: BTreeMap::new(),
    };

    let report = analyze_services_with_config(&root, &config, Some(&graph)).unwrap();
    assert!(report.self_calls.is_empty(), "{:?}", report.self_calls);
    assert!(report.dependencies.iter().any(|d| {
        d.from == "compose.yaml::billing"
            && d.to == "compose.yaml::orders"
            && d.kind == Kind::HttpCall
    }));
}

#[test]
fn deployed_service_in_shared_libraries_is_attributed_to_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for svc in ["billing", "orders", "core-sdk"] {
        fs::create_dir_all(root.join(svc)).unwrap();
        fs::write(root.join(svc).join("go.mod"), format!("module {svc}\n")).unwrap();
    }
    fs::write(
        root.join("compose.yaml"),
        "services:\n  billing:\n    build: ./billing\n  orders:\n    build: ./orders\n  core-sdk:\n    build: ./core-sdk\n",
    )
    .unwrap();
    fs::write(
        root.join("billing/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("orders/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("core-sdk/main.go"),
        "package main\nimport \"net/http\"\nfunc f(c *http.Client) {\n\treq, _ := http.NewRequest(\"GET\", \"http://orders:8080/x\", nil)\n\tc.Do(req)\n}\n",
    )
    .unwrap();

    let graph = graph_with_edges(
        root,
        &["billing/main.go", "orders/main.go", "core-sdk/main.go"],
        &[(0, 2), (1, 2)],
    );
    let config = ServicesConfig {
        shared_libraries: vec!["core-sdk".into()],
        module_mappings: BTreeMap::new(),
    };
    let report = analyze_services_with_config(root, &config, Some(&graph)).unwrap();

    assert!(report.self_calls.is_empty(), "{:?}", report.self_calls);
    assert!(
        report
            .dependencies
            .iter()
            .all(|d| d.from != "compose.yaml::core-sdk"),
        "shared library service call must be attributed to consumers: {:?}",
        report.dependencies
    );
    assert!(report.dependencies.iter().any(|d| {
        d.from == "compose.yaml::billing"
            && d.to == "compose.yaml::orders"
            && d.kind == Kind::HttpCall
    }));
}

#[test]
fn shared_library_inside_service_directory_attributes_consumers_without_false_self_call() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("orders/shared")).unwrap();
    fs::create_dir_all(root.join("billing")).unwrap();
    fs::write(
        root.join("compose.yaml"),
        "services:\n  orders:\n    build: ./orders\n    environment:\n      ORDERS_URL: http://orders:8080\n  billing:\n    build: ./billing\n",
    )
    .unwrap();
    fs::write(root.join("orders/go.mod"), "module example.com/orders\n").unwrap();
    fs::write(
        root.join("orders/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("orders/shared/client.go"),
        "package shared\nimport (\"net/http\"; \"os\")\nfunc Fetch(c *http.Client) {\n\treq, _ := http.NewRequest(\"GET\", os.Getenv(\"ORDERS_URL\")+\"/items\", nil)\n\tc.Do(req)\n}\n",
    )
    .unwrap();
    fs::write(root.join("billing/go.mod"), "module example.com/billing\n").unwrap();
    fs::write(
        root.join("billing/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();

    let graph = graph_with_edges(
        root,
        &[
            "billing/main.go",
            "orders/main.go",
            "orders/shared/client.go",
        ],
        &[(0, 2), (1, 2)],
    );
    let config = ServicesConfig {
        shared_libraries: vec!["orders/shared".into()],
        module_mappings: BTreeMap::new(),
    };
    let report = analyze_services_with_config(root, &config, Some(&graph)).unwrap();

    assert!(
        report.self_calls.is_empty(),
        "nested shared library must not leave a false self-call with unlined proof: {:?}",
        report.self_calls
    );
    let edge = report
        .dependencies
        .iter()
        .find(|d| {
            d.from == "compose.yaml::billing"
                && d.to == "compose.yaml::orders"
                && d.kind == Kind::HttpCall
        })
        .unwrap_or_else(|| {
            panic!(
                "expected billing -> orders attributed from orders/shared: {:?}",
                report.dependencies
            )
        });
    assert!(
        edge.evidence
            .iter()
            .any(|e| e.file == "orders/shared/client.go" && e.line == Some(4)),
        "{:?}",
        edge.evidence
    );
}

#[test]
fn module_mappings_to_undeployed_logical_service_emits_logical_dependency() {
    let root = fixture_dir("module-mappings");
    let config = ServicesConfig {
        shared_libraries: Vec::new(),
        module_mappings: BTreeMap::from([("*.Shared".into(), "platform".into())]),
    };
    let report = analyze_services_with_config(&root, &config, None).unwrap();
    assert!(
        report.dependencies.iter().any(|d| {
            d.from == "platform"
                && d.to == "aspire:src/Host/AppHost.cs::billing"
                && d.kind == Kind::HttpCall
                && d.evidence
                    .iter()
                    .any(|e| e.file == "src/Orders.Shared/BillingClient.cs" && e.line == Some(1))
        }),
        "expected platform -> billing from *.Shared mapping: {:?}",
        report.dependencies
    );

    // Also verify Go helper project mapped to a logical service not present in Compose.
    let dir = tempfile::tempdir().unwrap();
    let go_root = dir.path();
    fs::create_dir_all(go_root.join("billing")).unwrap();
    fs::create_dir_all(go_root.join("platform-shared")).unwrap();
    fs::write(
        go_root.join("compose.yaml"),
        "services:\n  billing:\n    build: ./billing\n",
    )
    .unwrap();
    fs::write(go_root.join("billing/go.mod"), "module billing\n").unwrap();
    fs::write(
        go_root.join("billing/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    fs::write(
        go_root.join("platform-shared/go.mod"),
        "module Orders.Shared\n",
    )
    .unwrap();
    fs::write(
        go_root.join("platform-shared/client.go"),
        "package shared\nimport \"net/http\"\nfunc Call(c *http.Client) {\n\treq, _ := http.NewRequest(\"GET\", \"http://billing:8080/pay\", nil)\n\tc.Do(req)\n}\n",
    )
    .unwrap();

    let go_report = analyze_services_with_config(go_root, &config, None).unwrap();
    assert!(
        go_report.dependencies.iter().any(|d| {
            d.from == "platform" && d.to == "compose.yaml::billing" && d.kind == Kind::HttpCall
        }),
        "expected platform -> billing from Go helper mapping: {:?}",
        go_report.dependencies
    );
}

#[test]
fn commented_out_go_mod_replace_is_not_treated_as_shared_library_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("billing")).unwrap();
    fs::create_dir_all(root.join("orders")).unwrap();
    fs::create_dir_all(root.join("libs/shared-client")).unwrap();
    fs::write(
        root.join("compose.yaml"),
        "services:\n  billing:\n    build: ./billing\n  orders:\n    build: ./orders\n",
    )
    .unwrap();
    fs::write(
        root.join("billing/go.mod"),
        "module example.com/billing\n// replace example.com/shared-client => ../libs/shared-client\n",
    )
    .unwrap();
    fs::write(
        root.join("billing/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    fs::write(root.join("orders/go.mod"), "module example.com/orders\n").unwrap();
    fs::write(
        root.join("orders/main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("libs/shared-client/go.mod"),
        "module example.com/shared-client\n",
    )
    .unwrap();
    fs::write(
        root.join("libs/shared-client/client.go"),
        "package sharedclient\nimport \"net/http\"\nfunc Fetch(c *http.Client) {\n\treq, _ := http.NewRequest(\"GET\", \"http://orders:8080/orders\", nil)\n\tc.Do(req)\n}\n",
    )
    .unwrap();

    let config = ServicesConfig {
        shared_libraries: vec!["libs/shared-*".into()],
        module_mappings: BTreeMap::new(),
    };
    let report = analyze_services_with_config(root, &config, None).unwrap();
    assert!(
        report
            .dependencies
            .iter()
            .all(|d| !matches!(d.kind, Kind::HttpCall | Kind::GrpcCall)),
        "commented-out replace must not attribute billing -> orders: {:?}",
        report.dependencies
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unattributed")),
        "{:?}",
        report.diagnostics
    );

    // Uncommenting the replace with an inline comment attributes billing -> orders.
    fs::write(
        root.join("billing/go.mod"),
        "module example.com/billing\nreplace example.com/shared-client => ../libs/shared-client // active\n",
    )
    .unwrap();
    let active = analyze_services_with_config(root, &config, None).unwrap();
    assert!(active.dependencies.iter().any(|d| {
        d.from == "compose.yaml::billing"
            && d.to == "compose.yaml::orders"
            && d.kind == Kind::HttpCall
    }));
}

#[test]
fn safe_resolve_relative_rejects_rooted_and_escaping_paths_and_mapper_rejects_blank_targets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonical().unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(root.join("inside")).unwrap();
    fs::write(root.join("inside/lib.csproj"), "<Project/>").unwrap();

    assert_eq!(
        safe_resolve_relative(&root, Path::new("sub"), "/etc/passwd"),
        None
    );
    assert_eq!(
        safe_resolve_relative(&root, Path::new("sub"), "\\etc\\passwd"),
        None
    );
    assert_eq!(
        safe_resolve_relative(&root, Path::new("sub"), "../../outside/secret"),
        None
    );
    assert_eq!(
        safe_resolve_relative(&root, Path::new("sub"), "../inside/lib.csproj"),
        Some("inside/lib.csproj".to_string())
    );

    let topo = svelo_core::ServiceTopology::default();
    for blank in ["", "   ", "\t\n"] {
        let cfg = ServicesConfig {
            shared_libraries: Vec::new(),
            module_mappings: BTreeMap::from([("*.Shared".into(), blank.into())]),
        };
        assert!(
            matches!(ServiceMapper::new(&topo, &cfg), Err(SveloError::Config(_))),
            "blank target {blank:?} must fail with SveloError::Config"
        );
    }
}
