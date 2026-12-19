use std::path::PathBuf;

use svelo_core::{
    AccessMode, CallAnalysis, CallAnalyzer, CallClass, CallLoopSite, CallMethod, Config,
    MethodCall, MethodLoopDepth, NPlusOneKind, SemanticDetails, ServiceDependency,
    ServiceDependencyKind, ServiceEvidence, ServiceSelfCall, ServiceTopology, TableAccess,
};

use crate::loop_depth::{analyze_loops_and_n_plus_one, analyze_loops_and_n_plus_one_with_inputs};

fn fixture_dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/deep-analysis/n-plus-one")
        .join(name)
}

fn synthetic_method(
    id: &str,
    name: &str,
    file: &str,
    line: u32,
    end_line: Option<u32>,
) -> CallMethod {
    CallMethod {
        id: id.into(),
        class_id: "python:app".into(),
        name: name.into(),
        signature: format!("{name}()"),
        file: file.into(),
        line,
        end_line,
        is_static: false,
        complexity: None,
    }
}

fn synthetic_calls(
    methods: Vec<CallMethod>,
    calls: Vec<MethodCall>,
    method_loops: Vec<(&str, u32)>,
    call_loops: Vec<(&str, Option<&str>, &str, u32, u32)>,
) -> CallAnalysis {
    CallAnalysis {
        details: Some(SemanticDetails {
            method_loops: method_loops
                .into_iter()
                .map(|(method_id, max_loop_depth)| MethodLoopDepth {
                    method_id: method_id.into(),
                    max_loop_depth,
                })
                .collect(),
            call_loops: call_loops
                .into_iter()
                .map(
                    |(from_method, to_method, file, line, loop_depth)| CallLoopSite {
                        from_method: from_method.into(),
                        to_method: to_method.map(str::to_owned),
                        file: file.into(),
                        line,
                        loop_depth,
                    },
                )
                .collect(),
            ..Default::default()
        }),
        status: "ready".into(),
        java_release: 0,
        analyzers: vec![CallAnalyzer {
            language: "python".into(),
            backend: "python ast".into(),
            status: "ready".into(),
            files: 1,
            version: None,
            project: None,
            diagnostics: vec![],
        }],
        files: 1,
        classes: vec![CallClass {
            language: Some("python".into()),
            id: "python:app".into(),
            name: "app".into(),
            package: String::new(),
            file: "orders/app.py".into(),
            graph_node: "orders/app.py".into(),
            line: 1,
            kind: "module".into(),
            is_abstract: None,
            visibility: None,
            supertypes: vec![],
            supertype_sites: None,
            declaration_files: None,
        }],
        methods,
        calls,
        diagnostics: vec![],
    }
}

fn project_call(from: &str, to: &str, file: &str, line: u32) -> MethodCall {
    MethodCall {
        from_class: "python:app".into(),
        from_method: Some(from.into()),
        to_class: Some("python:app".into()),
        to_method: Some(to.into()),
        target_label: to.into(),
        dispatch: "static".into(),
        resolution: "project".into(),
        file: file.into(),
        line,
        column: 5,
        code: format!("{to}()"),
    }
}

fn ev(file: &str, line: u32) -> ServiceEvidence {
    ServiceEvidence {
        file: file.into(),
        pointer: "call".into(),
        line: Some(line),
        description: "evidence".into(),
    }
}

#[test]
fn fixture_python_shop_detects_direct_indirect_nested_cycle_and_unmeasured() {
    let report =
        analyze_loops_and_n_plus_one(&fixture_dir("python-shop"), &Config::default()).unwrap();

    let direct = report
        .n_plus_one_candidates
        .iter()
        .find(|c| c.target == "items" && c.method_id.contains("direct_n_plus_one"))
        .unwrap_or_else(|| {
            panic!(
                "missing direct SQL N+1 for items: {:?}",
                report.n_plus_one_candidates
            )
        });
    assert_eq!(direct.kind, NPlusOneKind::Sql);
    assert_eq!(direct.loop_depth, 1);
    assert_eq!(direct.line, 16);
    assert!(direct.call_chain.is_empty());

    let indirect = report
        .n_plus_one_candidates
        .iter()
        .find(|c| c.target == "line_items" && c.method_id.contains("indirect_n_plus_one"))
        .unwrap_or_else(|| {
            panic!(
                "missing indirect SQL N+1 for line_items: {:?}",
                report.n_plus_one_candidates
            )
        });
    assert_eq!(indirect.kind, NPlusOneKind::Sql);
    assert_eq!(indirect.loop_depth, 1);
    assert_eq!(indirect.line, 9);
    assert_eq!(indirect.call_chain.len(), 1);
    assert!(
        indirect.call_chain[0]
            .to_method
            .contains("fetch_line_items")
    );
    assert_eq!(indirect.call_chain[0].line, 24);

    assert!(
        report
            .n_plus_one_candidates
            .iter()
            .all(|c| c.target != "customers" && c.target != "settings"),
        "non-loop and outside-loop queries must not be flagged: {:?}",
        report.n_plus_one_candidates
    );

    let outer = report
        .nested_loop_hotspots
        .iter()
        .find(|m| m.name == "outer_nested")
        .expect("outer_nested must be a nested_loop_hotspot");
    assert_eq!(
        (outer.local_loop_depth, outer.transitive_loop_depth),
        (1, 2)
    );
    assert_eq!(outer.call_chain.len(), 1);

    assert!(
        report
            .methods
            .iter()
            .any(|m| m.name == "recursive_loop_a" && m.in_recursive_loop_cycle)
    );
    assert!(
        report
            .methods
            .iter()
            .any(|m| m.name == "recursive_loop_b" && m.in_recursive_loop_cycle)
    );

    let php = report
        .language_coverage
        .iter()
        .find(|c| c.language == "php")
        .expect("php language coverage must be present");
    assert_eq!(php.status, "unmeasured");
    assert!(!php.measured);
    assert!(
        report
            .methods
            .iter()
            .all(|m| !m.method_id.starts_with("php:"))
    );
}

#[test]
fn fixture_no_loop_shop_produces_zero_hotspots_and_zero_n_plus_one() {
    let report =
        analyze_loops_and_n_plus_one(&fixture_dir("no-loop-shop"), &Config::default()).unwrap();
    assert!(report.nested_loop_hotspots.is_empty());
    assert!(report.n_plus_one_candidates.is_empty());
    let py = report
        .language_coverage
        .iter()
        .find(|c| c.language == "python")
        .expect("python coverage");
    assert!(py.measured);
    assert!(py.methods_analyzed >= 2);
}

#[test]
fn correlates_direct_and_indirect_sql_http_grpc_and_self_calls() {
    let calls = synthetic_calls(
        vec![
            synthetic_method("m:controller", "controller", "orders/app.py", 1, Some(6)),
            synthetic_method("m:batch", "batch", "orders/app.py", 8, Some(15)),
            synthetic_method("m:outer", "outer", "orders/app.py", 17, Some(25)),
            synthetic_method("m:mid", "mid", "orders/app.py", 27, Some(33)),
            synthetic_method("m:leaf", "leaf", "orders/app.py", 35, Some(45)),
        ],
        vec![
            project_call("m:controller", "m:outer", "orders/app.py", 3),
            project_call("m:batch", "m:outer", "orders/app.py", 11),
            project_call("m:outer", "m:mid", "orders/app.py", 20),
            project_call("m:mid", "m:leaf", "orders/app.py", 30),
        ],
        vec![
            ("m:controller", 0),
            ("m:batch", 1),
            ("m:outer", 1),
            ("m:mid", 0),
            ("m:leaf", 1),
        ],
        vec![
            ("m:batch", Some("m:outer"), "orders/app.py", 11, 1),
            ("m:outer", Some("m:mid"), "orders/app.py", 20, 1),
            ("m:leaf", None, "orders/app.py", 40, 1),
        ],
    );
    let mut topology = ServiceTopology::default();
    topology.datastores.accesses.push(TableAccess {
        service: "orders".into(),
        table: "items".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![ev("orders/app.py", 37)],
    });
    topology.dependencies.push(ServiceDependency {
        from: "orders".into(),
        to: "billing".into(),
        kind: ServiceDependencyKind::HttpCall,
        evidence: vec![ev("orders/app.py", 40)],
    });
    topology.self_calls.push(ServiceSelfCall {
        service: "orders".into(),
        kind: ServiceDependencyKind::GrpcCall,
        evidence: vec![ev("orders/app.py", 40)],
    });

    let report = analyze_loops_and_n_plus_one_with_inputs(&calls, &topology);
    assert!(
        report
            .n_plus_one_candidates
            .iter()
            .all(|c| c.method_id != "m:controller"),
        "non-loop wrapper must not be flagged: {:?}",
        report.n_plus_one_candidates
    );
    assert!(report.n_plus_one_candidates.iter().any(|c| {
        c.kind == NPlusOneKind::Http
            && c.method_id == "m:leaf"
            && c.target == "billing"
            && c.loop_depth == 1
            && c.call_chain.is_empty()
    }));
    assert!(report.n_plus_one_candidates.iter().any(|c| {
        c.kind == NPlusOneKind::Grpc
            && c.method_id == "m:leaf"
            && c.target == "orders"
            && c.loop_depth == 1
    }));
    assert!(report.n_plus_one_candidates.iter().any(|c| {
        c.kind == NPlusOneKind::Sql
            && c.method_id == "m:batch"
            && c.target == "items"
            && c.loop_depth == 2
            && c.call_chain.len() == 3
    }));
}

#[test]
fn distinguishes_outside_loop_calls_and_supports_multiline_and_none_end_line() {
    let mut multi_call = project_call("m:multi", "external_exec", "orders/svc.py", 20);
    multi_call.resolution = "unresolved".into();
    multi_call.to_method = None;
    multi_call.code = "cur.execute(\n    \"SELECT * FROM orders\"\n)".into();

    let mut outside_call = project_call("m:mixed", "external_exec", "orders/svc.py", 5);
    outside_call.resolution = "unresolved".into();
    outside_call.to_method = None;
    outside_call.code = "cur.execute(\"SELECT * FROM config\")".into();

    let calls = synthetic_calls(
        vec![
            synthetic_method("m:mixed", "mixed", "orders/svc.py", 1, None),
            synthetic_method("m:multi", "multi", "orders/svc.py", 18, None),
        ],
        vec![outside_call, multi_call],
        vec![("m:mixed", 1), ("m:multi", 1)],
        vec![
            ("m:mixed", None, "orders/svc.py", 10, 1),
            ("m:multi", None, "orders/svc.py", 20, 1),
        ],
    );
    let mut topology = ServiceTopology::default();
    topology.datastores.accesses.push(TableAccess {
        service: "orders".into(),
        table: "config".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![ev("src/orders/svc.py", 5)],
    });
    topology.datastores.accesses.push(TableAccess {
        service: "orders".into(),
        table: "orders".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![ev("src/orders/svc.py", 21)],
    });

    let report = analyze_loops_and_n_plus_one_with_inputs(&calls, &topology);
    assert_eq!(report.n_plus_one_candidates.len(), 1);
    let cand = &report.n_plus_one_candidates[0];
    assert_eq!(cand.method_id, "m:multi");
    assert_eq!(cand.target, "orders");
    assert_eq!(cand.line, 21);
    assert_eq!(cand.loop_depth, 1);
}

#[test]
fn recursive_cycle_with_io_terminates_and_flags_recursive_n_plus_one() {
    let calls = synthetic_calls(
        vec![
            synthetic_method("m:a", "a", "orders/rec.py", 1, Some(10)),
            synthetic_method("m:b", "b", "orders/rec.py", 12, Some(20)),
        ],
        vec![
            project_call("m:a", "m:b", "orders/rec.py", 6),
            project_call("m:b", "m:a", "orders/rec.py", 16),
        ],
        vec![("m:a", 1), ("m:b", 0)],
        vec![("m:a", Some("m:b"), "orders/rec.py", 6, 1)],
    );
    let mut topology = ServiceTopology::default();
    topology.datastores.accesses.push(TableAccess {
        service: "orders".into(),
        table: "nodes".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![ev("orders/rec.py", 3)],
    });
    topology.dependencies.push(ServiceDependency {
        from: "orders".into(),
        to: "billing".into(),
        kind: ServiceDependencyKind::HttpCall,
        evidence: vec![ev("orders/rec.py", 14)],
    });

    let report = analyze_loops_and_n_plus_one_with_inputs(&calls, &topology);
    assert!(
        report
            .n_plus_one_candidates
            .iter()
            .any(|c| c.kind == NPlusOneKind::Http && c.method_id == "m:a" && c.target == "billing")
    );
    assert!(
        report
            .n_plus_one_candidates
            .iter()
            .any(|c| c.kind == NPlusOneKind::Sql && c.method_id == "m:a" && c.target == "nodes")
    );
}

#[test]
fn self_recursive_indirect_sql_and_grpc_n_plus_one_emit_finite_chains() {
    let calls = synthetic_calls(
        vec![
            synthetic_method("m:walk", "walk", "orders/tree.py", 1, Some(10)),
            synthetic_method("m:fetch_sql", "fetch_sql", "orders/tree.py", 12, Some(18)),
            synthetic_method("m:walk_g", "walk_g", "orders/tree.py", 48, Some(56)),
            synthetic_method("m:fetch_grpc", "fetch_grpc", "orders/tree.py", 58, Some(64)),
        ],
        vec![
            project_call("m:walk", "m:fetch_sql", "orders/tree.py", 4),
            project_call("m:walk", "m:walk", "orders/tree.py", 7),
            project_call("m:walk_g", "m:fetch_grpc", "orders/tree.py", 51),
            project_call("m:walk_g", "m:walk_g", "orders/tree.py", 54),
        ],
        vec![
            ("m:walk", 1),
            ("m:fetch_sql", 0),
            ("m:walk_g", 1),
            ("m:fetch_grpc", 0),
        ],
        vec![
            ("m:walk", Some("m:walk"), "orders/tree.py", 7, 1),
            ("m:walk_g", Some("m:walk_g"), "orders/tree.py", 54, 1),
        ],
    );
    let mut topology = ServiceTopology::default();
    topology.datastores.accesses.push(TableAccess {
        service: "orders".into(),
        table: "details".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![ev("orders/tree.py", 15)],
    });
    topology.dependencies.push(ServiceDependency {
        from: "orders".into(),
        to: "inventory".into(),
        kind: ServiceDependencyKind::GrpcCall,
        evidence: vec![ev("orders/tree.py", 61)],
    });

    let report = analyze_loops_and_n_plus_one_with_inputs(&calls, &topology);
    let sql = report
        .n_plus_one_candidates
        .iter()
        .find(|c| c.kind == NPlusOneKind::Sql && c.method_id == "m:walk")
        .expect("self-recursive indirect SQL N+1 must be emitted");
    assert_eq!(sql.loop_depth, 1);
    let sql_edges: Vec<(&str, &str)> = sql
        .call_chain
        .iter()
        .map(|s| (s.from_method.as_str(), s.to_method.as_str()))
        .collect();
    assert_eq!(
        sql_edges,
        vec![("m:walk", "m:walk"), ("m:walk", "m:fetch_sql")]
    );
    let grpc = report
        .n_plus_one_candidates
        .iter()
        .find(|c| c.kind == NPlusOneKind::Grpc && c.method_id == "m:walk_g")
        .expect("self-recursive indirect gRPC N+1 must be emitted");
    assert_eq!(grpc.loop_depth, 1);
    assert_eq!(grpc.call_chain.len(), 2);
}

#[test]
fn mutually_recursive_indirect_http_n_plus_one_emits_finite_chain() {
    let calls = synthetic_calls(
        vec![
            synthetic_method("m:walk_a", "walk_a", "orders/tree.py", 20, Some(30)),
            synthetic_method("m:walk_b", "walk_b", "orders/tree.py", 32, Some(38)),
            synthetic_method("m:fetch_http", "fetch_http", "orders/tree.py", 40, Some(46)),
        ],
        vec![
            project_call("m:walk_a", "m:fetch_http", "orders/tree.py", 23),
            project_call("m:walk_a", "m:walk_b", "orders/tree.py", 26),
            project_call("m:walk_b", "m:walk_a", "orders/tree.py", 35),
        ],
        vec![("m:walk_a", 1), ("m:walk_b", 0), ("m:fetch_http", 0)],
        vec![("m:walk_a", Some("m:walk_b"), "orders/tree.py", 26, 1)],
    );
    let mut topology = ServiceTopology::default();
    topology.dependencies.push(ServiceDependency {
        from: "orders".into(),
        to: "billing".into(),
        kind: ServiceDependencyKind::HttpCall,
        evidence: vec![ev("orders/tree.py", 43)],
    });

    let report = analyze_loops_and_n_plus_one_with_inputs(&calls, &topology);
    let http = report
        .n_plus_one_candidates
        .iter()
        .find(|c| c.kind == NPlusOneKind::Http && c.method_id == "m:walk_a")
        .expect("mutually-recursive indirect HTTP N+1 must be emitted");
    assert_eq!(http.loop_depth, 1);
    let http_edges: Vec<(&str, &str)> = http
        .call_chain
        .iter()
        .map(|s| (s.from_method.as_str(), s.to_method.as_str()))
        .collect();
    assert_eq!(
        http_edges,
        vec![
            ("m:walk_a", "m:walk_b"),
            ("m:walk_b", "m:walk_a"),
            ("m:walk_a", "m:fetch_http")
        ]
    );
}

#[test]
fn scc_shortcut_does_not_freeze_indirect_n_plus_one_depth() {
    let calls = synthetic_calls(
        vec![
            synthetic_method("m:outer", "outer", "orders/scc.py", 1, Some(8)),
            synthetic_method("m:target", "target", "orders/scc.py", 10, Some(18)),
            synthetic_method("m:b", "b", "orders/scc.py", 20, Some(28)),
            synthetic_method("m:c", "c", "orders/scc.py", 30, Some(38)),
        ],
        vec![
            project_call("m:outer", "m:c", "orders/scc.py", 4),
            project_call("m:c", "m:target", "orders/scc.py", 32),
            project_call("m:b", "m:target", "orders/scc.py", 24),
            project_call("m:c", "m:b", "orders/scc.py", 34),
            project_call("m:target", "m:c", "orders/scc.py", 15),
        ],
        vec![("m:outer", 1), ("m:target", 0), ("m:b", 1), ("m:c", 0)],
        vec![
            ("m:outer", Some("m:c"), "orders/scc.py", 4, 1),
            ("m:b", Some("m:target"), "orders/scc.py", 24, 1),
        ],
    );
    let mut topology = ServiceTopology::default();
    topology.datastores.accesses.push(TableAccess {
        service: "orders".into(),
        table: "items".into(),
        schema: None,
        mode: AccessMode::Read,
        evidence: vec![ev("orders/scc.py", 12)],
    });

    let report = analyze_loops_and_n_plus_one_with_inputs(&calls, &topology);
    let outer = report
        .n_plus_one_candidates
        .iter()
        .find(|c| c.method_id == "m:outer" && c.target == "items")
        .expect("outer indirect SQL N+1");
    assert_eq!(outer.loop_depth, 2);
    let chain_targets: Vec<&str> = outer
        .call_chain
        .iter()
        .map(|s| s.to_method.as_str())
        .collect();
    assert_eq!(chain_targets, vec!["m:c", "m:b", "m:target"]);
}
