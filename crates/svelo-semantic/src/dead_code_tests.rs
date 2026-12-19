use svelo_core::{
    CallAnalysis, CallAnalyzer, CallClass, CallMethod, DEEP_ANALYSIS_SCHEMA_VERSION,
    DeadCodeReport, MethodCall, SemanticDetails, SemanticTypeUse, SveloError, SymbolExposure,
};

use crate::dead_code::{DeadCodeEntryPoints, analyze_dead_code};

fn make_class(
    language: &str,
    id: &str,
    file: &str,
    kind: &str,
    visibility: Option<&str>,
    supertypes: &[&str],
) -> CallClass {
    let name = id
        .split_once("::")
        .map_or(id, |(_, rest)| rest)
        .rsplit_once('/')
        .map_or_else(|| id.split_once("::").map_or(id, |(_, r)| r), |(_, n)| n);
    CallClass {
        language: Some(language.into()),
        id: id.into(),
        name: name.into(),
        package: file.rsplit_once('/').map_or("", |(dir, _)| dir).into(),
        file: file.into(),
        graph_node: file.into(),
        line: 1,
        kind: kind.into(),
        is_abstract: Some(matches!(kind, "interface" | "trait")),
        visibility: visibility.map(String::from),
        supertypes: supertypes.iter().map(|s| (*s).to_string()).collect(),
        supertype_sites: None,
        declaration_files: None,
    }
}

fn make_method(
    id: &str,
    class_id: &str,
    name: &str,
    file: &str,
    line: u32,
    is_static: bool,
) -> CallMethod {
    CallMethod {
        id: id.into(),
        class_id: class_id.into(),
        name: name.into(),
        signature: format!("{name}()"),
        file: file.into(),
        line,
        end_line: Some(line + 3),
        is_static,
        complexity: None,
    }
}

fn make_call(
    from_class: &str,
    from_method: Option<&str>,
    to_class: Option<&str>,
    to_method: Option<&str>,
    resolution: &str,
    file: &str,
) -> MethodCall {
    MethodCall {
        from_class: from_class.into(),
        from_method: from_method.map(String::from),
        to_class: to_class.map(String::from),
        to_method: to_method.map(String::from),
        target_label: to_method.unwrap_or("unknown").into(),
        dispatch: "instance".into(),
        resolution: resolution.into(),
        file: file.into(),
        line: 5,
        column: 1,
        code: String::new(),
    }
}

fn analyzer(language: &str, status: &str, files: usize) -> CallAnalyzer {
    CallAnalyzer {
        language: language.into(),
        backend: "test".into(),
        status: status.into(),
        files,
        version: None,
        project: None,
        diagnostics: vec![],
    }
}

fn symbol_ids(items: &[svelo_core::UnreferencedSymbol]) -> Vec<&str> {
    items.iter().map(|s| s.symbol_id.as_str()).collect()
}

#[test]
fn detects_unreferenced_internal_and_exported_symbols_separately() {
    let calls = CallAnalysis {
        status: "ready".into(),
        analyzers: vec![
            analyzer("java", "ready", 1),
            analyzer("go", "ready", 1),
            analyzer("python", "partial", 1),
            analyzer("rust", "ready", 1),
            analyzer("typescript", "ready", 1),
        ],
        files: 5,
        classes: vec![
            make_class(
                "java",
                "com.acme.InternalHelper",
                "src/InternalHelper.java",
                "class",
                Some("package"),
                &[],
            ),
            make_class(
                "java",
                "com.acme.PublicApi",
                "src/PublicApi.java",
                "class",
                Some("public"),
                &[],
            ),
            make_class(
                "go",
                "go:pkg/@file/util.go",
                "pkg/util.go",
                "package",
                Some("package"),
                &[],
            ),
            make_class(
                "python",
                "python:svc.py::(module)",
                "svc.py",
                "module",
                None,
                &[],
            ),
            make_class(
                "rust",
                "rust:core.rs::InternalType",
                "src/core.rs",
                "struct",
                Some("private"),
                &[],
            ),
            make_class(
                "rust",
                "rust:core.rs::ExportedType",
                "src/core.rs",
                "struct",
                Some("public"),
                &[],
            ),
            make_class(
                "typescript",
                "typescript:web.ts::LocalClass",
                "web.ts",
                "class",
                Some("module"),
                &[],
            ),
            make_class(
                "typescript",
                "typescript:web.ts::ExportedClass",
                "web.ts",
                "class",
                Some("public"),
                &[],
            ),
        ],
        methods: vec![
            make_method(
                "com.acme.InternalHelper#dead()",
                "com.acme.InternalHelper",
                "dead",
                "src/InternalHelper.java",
                5,
                false,
            ),
            make_method(
                "com.acme.PublicApi#serve()",
                "com.acme.PublicApi",
                "serve",
                "src/PublicApi.java",
                8,
                false,
            ),
            make_method(
                "go:pkg/@file/util.go#helper",
                "go:pkg/@file/util.go",
                "helper",
                "pkg/util.go",
                12,
                true,
            ),
            make_method(
                "go:pkg/@file/util.go#Exported",
                "go:pkg/@file/util.go",
                "Exported",
                "pkg/util.go",
                20,
                true,
            ),
            make_method(
                "python:svc.py::(module)#_private_fn",
                "python:svc.py::(module)",
                "_private_fn",
                "svc.py",
                4,
                true,
            ),
            make_method(
                "python:svc.py::(module)#public_fn",
                "python:svc.py::(module)",
                "public_fn",
                "svc.py",
                10,
                true,
            ),
        ],
        calls: vec![],
        ..Default::default()
    };

    let report: DeadCodeReport =
        analyze_dead_code(&calls, &[], &DeadCodeEntryPoints::default()).expect("dead code");

    assert_eq!(report.schema_version, DEEP_ANALYSIS_SCHEMA_VERSION);
    let internal = symbol_ids(&report.internal_unreferenced);
    let exported = symbol_ids(&report.exported_unreferenced);

    // Container classes `(module)` and `package` must never be emitted as dead types.
    assert!(!internal.contains(&"python:svc.py::(module)"));
    assert!(!internal.contains(&"go:pkg/@file/util.go"));
    assert!(!exported.contains(&"python:svc.py::(module)"));

    // Internal symbols.
    assert!(internal.contains(&"com.acme.InternalHelper"));
    assert!(internal.contains(&"com.acme.InternalHelper#dead()"));
    assert!(internal.contains(&"go:pkg/@file/util.go#helper"));
    assert!(internal.contains(&"python:svc.py::(module)#_private_fn"));
    assert!(internal.contains(&"rust:core.rs::InternalType"));
    assert!(internal.contains(&"typescript:web.ts::LocalClass"));
    assert!(
        report
            .internal_unreferenced
            .iter()
            .all(|s| s.exposure == SymbolExposure::Internal)
    );

    // Exported symbols.
    assert!(exported.contains(&"com.acme.PublicApi"));
    assert!(exported.contains(&"com.acme.PublicApi#serve()"));
    assert!(exported.contains(&"go:pkg/@file/util.go#Exported"));
    assert!(exported.contains(&"python:svc.py::(module)#public_fn"));
    assert!(exported.contains(&"rust:core.rs::ExportedType"));
    assert!(exported.contains(&"typescript:web.ts::ExportedClass"));
    assert!(
        report
            .exported_unreferenced
            .iter()
            .all(|s| s.exposure == SymbolExposure::Exported)
    );

    // Deterministic sorting by (file, line, kind, name, symbol_id).
    let mut expected_sorted = report.internal_unreferenced.clone();
    expected_sorted.sort_by(|a, b| {
        (&a.file, a.line, &a.kind, &a.name, &a.symbol_id).cmp(&(
            &b.file,
            b.line,
            &b.kind,
            &b.name,
            &b.symbol_id,
        ))
    });
    assert_eq!(report.internal_unreferenced, expected_sorted);
}

#[test]
fn incoming_calls_type_uses_and_supertypes_mark_symbols_referenced() {
    let calls = CallAnalysis {
        status: "ready".into(),
        analyzers: vec![analyzer("java", "ready", 3)],
        files: 3,
        details: Some(SemanticDetails {
            type_uses: vec![
                SemanticTypeUse {
                    from_class: "p.Caller".into(),
                    from_method: Some("p.Caller#main()".into()),
                    to_class: Some("p.UsedDto".into()),
                    target_label: "UsedDto".into(),
                    role: "parameter".into(),
                    resolution: "project".into(),
                    file: "src/Caller.java".into(),
                    line: 4,
                    code: String::new(),
                },
                // Self-reference must NOT keep an unreferenced type alive.
                SemanticTypeUse {
                    from_class: "p.SelfRefNode".into(),
                    from_method: None,
                    to_class: Some("p.SelfRefNode".into()),
                    target_label: "SelfRefNode".into(),
                    role: "field".into(),
                    resolution: "project".into(),
                    file: "src/SelfRefNode.java".into(),
                    line: 2,
                    code: String::new(),
                },
            ],
            ..Default::default()
        }),
        classes: vec![
            make_class(
                "java",
                "p.Caller",
                "src/Caller.java",
                "class",
                Some("package"),
                &[],
            ),
            make_class(
                "java",
                "p.UsedDto",
                "src/UsedDto.java",
                "class",
                Some("package"),
                &[],
            ),
            make_class(
                "java",
                "p.BasePort",
                "src/BasePort.java",
                "interface",
                Some("package"),
                &[],
            ),
            make_class(
                "java",
                "p.ChildImpl",
                "src/ChildImpl.java",
                "class",
                Some("package"),
                &["p.BasePort"],
            ),
            make_class(
                "java",
                "p.SelfRefNode",
                "src/SelfRefNode.java",
                "class",
                Some("package"),
                &[],
            ),
        ],
        methods: vec![
            make_method(
                "p.Caller#main()",
                "p.Caller",
                "main",
                "src/Caller.java",
                3,
                true,
            ),
            make_method(
                "p.Caller#usedHelper()",
                "p.Caller",
                "usedHelper",
                "src/Caller.java",
                8,
                false,
            ),
            make_method(
                "p.Caller#selfRecursiveDead()",
                "p.Caller",
                "selfRecursiveDead",
                "src/Caller.java",
                14,
                false,
            ),
            make_method(
                "p.BasePort#run()",
                "p.BasePort",
                "run",
                "src/BasePort.java",
                2,
                false,
            ),
            make_method(
                "p.ChildImpl#run()",
                "p.ChildImpl",
                "run",
                "src/ChildImpl.java",
                3,
                false,
            ),
        ],
        calls: vec![
            make_call(
                "p.Caller",
                Some("p.Caller#main()"),
                Some("p.Caller"),
                Some("p.Caller#usedHelper()"),
                "project",
                "src/Caller.java",
            ),
            make_call(
                "p.Caller",
                Some("p.Caller#main()"),
                Some("p.BasePort"),
                Some("p.BasePort#run()"),
                "project",
                "src/Caller.java",
            ),
            // Self-recursive call alone must not count as an external caller.
            make_call(
                "p.Caller",
                Some("p.Caller#selfRecursiveDead()"),
                Some("p.Caller"),
                Some("p.Caller#selfRecursiveDead()"),
                "project",
                "src/Caller.java",
            ),
        ],
        ..Default::default()
    };

    let report = analyze_dead_code(&calls, &[], &DeadCodeEntryPoints::default()).expect("ok");
    let internal = symbol_ids(&report.internal_unreferenced);

    assert!(!internal.contains(&"p.Caller#usedHelper()"));
    assert!(!internal.contains(&"p.UsedDto"));
    assert!(!internal.contains(&"p.BasePort"));
    assert!(!internal.contains(&"p.BasePort#run()"));
    assert!(!internal.contains(&"p.ChildImpl#run()"));
    assert!(!internal.contains(&"p.Caller#main()"));
    assert!(!internal.contains(&"p.Caller"));

    assert!(internal.contains(&"p.Caller#selfRecursiveDead()"));
    assert!(internal.contains(&"p.SelfRefNode"));
}

#[test]
fn excludes_entry_points_main_constructors_tests_overrides_and_handlers() {
    let calls = CallAnalysis {
        status: "ready".into(),
        analyzers: vec![analyzer("java", "ready", 5)],
        files: 5,
        classes: vec![
            make_class(
                "java",
                "app.Boot",
                "src/boot/Boot.java",
                "class",
                Some("package"),
                &["java.lang.Object"],
            ),
            make_class(
                "java",
                "app.OrdersController",
                "src/api/OrdersController.java",
                "class",
                Some("package"),
                &["java.lang.Object"],
            ),
            make_class(
                "java",
                "app.OrderPaidHandler",
                "src/events/OrderPaidHandler.java",
                "class",
                Some("package"),
                &["java.lang.Object"],
            ),
            make_class(
                "java",
                "app.ExternalWorker",
                "src/worker/ExternalWorker.java",
                "class",
                Some("package"),
                &["java.lang.Object", "java.lang.Runnable"],
            ),
            make_class(
                "java",
                "app.ServiceTest",
                "src/test/ServiceTest.java",
                "class",
                Some("package"),
                &[],
            ),
            make_class(
                "java",
                "app.PlainService",
                "src/PlainService.java",
                "class",
                Some("package"),
                &["java.lang.Object"],
            ),
        ],
        methods: vec![
            make_method(
                "app.Boot#start()",
                "app.Boot",
                "start",
                "src/boot/Boot.java",
                4,
                true,
            ),
            make_method(
                "app.OrdersController#list()",
                "app.OrdersController",
                "list",
                "src/api/OrdersController.java",
                10,
                false,
            ),
            make_method(
                "app.OrdersController#deadHelper()",
                "app.OrdersController",
                "deadHelper",
                "src/api/OrdersController.java",
                20,
                false,
            ),
            make_method(
                "app.OrderPaidHandler#handle()",
                "app.OrderPaidHandler",
                "handle",
                "src/events/OrderPaidHandler.java",
                5,
                false,
            ),
            make_method(
                "app.ExternalWorker#run()",
                "app.ExternalWorker",
                "run",
                "src/worker/ExternalWorker.java",
                4,
                false,
            ),
            make_method(
                "app.ServiceTest#testWorks()",
                "app.ServiceTest",
                "testWorks",
                "src/test/ServiceTest.java",
                4,
                false,
            ),
            make_method(
                "app.PlainService#<init>()",
                "app.PlainService",
                "<init>",
                "src/PlainService.java",
                3,
                false,
            ),
            make_method(
                "app.PlainService#unused()",
                "app.PlainService",
                "unused",
                "src/PlainService.java",
                9,
                false,
            ),
        ],
        calls: vec![],
        ..Default::default()
    };

    let mut extra = DeadCodeEntryPoints::default();
    extra.add_site("src/api/OrdersController.java", 10);
    extra.add_symbol("OrdersController.list");
    extra.add_symbol("OrderPaidHandler");

    let globs = vec!["src/boot/**".to_string()];
    let report = analyze_dead_code(&calls, &globs, &extra).expect("ok");
    let internal = symbol_ids(&report.internal_unreferenced);

    assert!(!internal.contains(&"app.Boot"));
    assert!(!internal.contains(&"app.Boot#start()"));
    assert!(!internal.contains(&"app.OrdersController"));
    assert!(!internal.contains(&"app.OrdersController#list()"));
    assert!(!internal.contains(&"app.OrderPaidHandler"));
    assert!(!internal.contains(&"app.OrderPaidHandler#handle()"));
    assert!(!internal.contains(&"app.ExternalWorker#run()"));
    assert!(!internal.contains(&"app.ServiceTest"));
    assert!(!internal.contains(&"app.ServiceTest#testWorks()"));
    assert!(!internal.contains(&"app.PlainService#<init>()"));

    // Plain class extending only java.lang.Object must NOT be treated as external override.
    assert!(internal.contains(&"app.PlainService"));
    assert!(internal.contains(&"app.PlainService#unused()"));
    // Dead helper inside an HTTP controller is still caught.
    assert!(internal.contains(&"app.OrdersController#deadHelper()"));
    assert!(report.excluded_entry_points >= 8);

    // Invalid glob must return SveloError::Config.
    let err = analyze_dead_code(&calls, &["[invalid".into()], &extra).unwrap_err();
    assert!(matches!(err, SveloError::Config(_)), "{err:?}");
}

#[test]
fn reports_language_coverage_unresolved_calls_and_honest_limitations() {
    let calls = CallAnalysis {
        status: "partial".into(),
        analyzers: vec![
            analyzer("java", "ready", 1),
            analyzer("python", "partial", 1),
            analyzer("typescript", "unavailable", 2),
        ],
        files: 4,
        classes: vec![
            make_class("java", "p.A", "A.java", "class", Some("package"), &[]),
            make_class(
                "python",
                "python:b.py::(module)",
                "b.py",
                "module",
                None,
                &[],
            ),
        ],
        methods: vec![
            make_method("p.A#dead()", "p.A", "dead", "A.java", 3, false),
            make_method(
                "python:b.py::(module)#_dead",
                "python:b.py::(module)",
                "_dead",
                "b.py",
                2,
                true,
            ),
        ],
        calls: vec![
            make_call(
                "p.A",
                Some("p.A#dead()"),
                None,
                None,
                "unresolved",
                "A.java",
            ),
            make_call(
                "python:b.py::(module)",
                Some("python:b.py::(module)#_dead"),
                None,
                None,
                "unresolved",
                "b.py",
            ),
        ],
        ..Default::default()
    };

    let report = analyze_dead_code(&calls, &[], &DeadCodeEntryPoints::default()).expect("ok");
    let by_lang: std::collections::BTreeMap<_, _> = report
        .language_coverage
        .iter()
        .map(|c| (c.language.as_str(), c))
        .collect();

    assert_eq!(by_lang["java"].status, "ready");
    assert!(by_lang["java"].measured);
    assert_eq!(by_lang["java"].unresolved_calls, 1);
    assert_eq!(by_lang["java"].unreferenced_internal, 2);

    assert_eq!(by_lang["python"].status, "partial");
    assert!(by_lang["python"].measured);
    assert_eq!(by_lang["python"].unresolved_calls, 1);
    assert_eq!(by_lang["python"].unreferenced_internal, 1);

    assert_eq!(by_lang["typescript"].status, "unmeasured");
    assert!(!by_lang["typescript"].measured);

    let joined = report.limitations.join(" ").to_ascii_lowercase();
    assert!(joined.contains("reflection"), "{joined}");
    assert!(
        joined.contains("di") || joined.contains("dependency injection"),
        "{joined}"
    );
    assert!(joined.contains("dynamic dispatch"), "{joined}");
    assert!(joined.contains("unresolved"), "{joined}");
    assert!(joined.contains("typescript"), "{joined}");
}

#[test]
fn empty_call_analysis_returns_honest_empty_report() {
    let report = analyze_dead_code(
        &CallAnalysis::default(),
        &[],
        &DeadCodeEntryPoints::default(),
    )
    .expect("empty report");
    assert_eq!(report.schema_version, DEEP_ANALYSIS_SCHEMA_VERSION);
    assert!(report.internal_unreferenced.is_empty());
    assert!(report.exported_unreferenced.is_empty());
    assert_eq!(report.excluded_entry_points, 0);
    assert!(!report.limitations.is_empty());
}

fn analyzer_with_backend(
    language: &str,
    backend: &str,
    status: &str,
    files: usize,
    diagnostics: Vec<String>,
) -> CallAnalyzer {
    CallAnalyzer {
        language: language.into(),
        backend: backend.into(),
        status: status.into(),
        files,
        version: None,
        project: None,
        diagnostics,
    }
}

fn syn_only_rust_calls(diagnostics: Vec<String>) -> CallAnalysis {
    let mut pub_fn = make_method(
        "rust:core.rs::(module)#public_fn",
        "rust:core.rs::(module)",
        "public_fn",
        "src/core.rs",
        10,
        true,
    );
    pub_fn.signature = "pub fn public_fn()".into();
    CallAnalysis {
        status: "partial".into(),
        analyzers: vec![analyzer_with_backend(
            "rust",
            "syn",
            "partial",
            1,
            diagnostics,
        )],
        files: 1,
        classes: vec![
            make_class(
                "rust",
                "rust:core.rs::(module)",
                "src/core.rs",
                "module",
                None,
                &[],
            ),
            make_class(
                "rust",
                "rust:core.rs::InternalType",
                "src/core.rs",
                "struct",
                Some("private"),
                &[],
            ),
            make_class(
                "rust",
                "rust:core.rs::ExportedType",
                "src/core.rs",
                "struct",
                Some("public"),
                &[],
            ),
        ],
        methods: vec![
            make_method(
                "rust:core.rs::(module)#private_fn",
                "rust:core.rs::(module)",
                "private_fn",
                "src/core.rs",
                4,
                true,
            ),
            pub_fn,
        ],
        calls: vec![],
        ..Default::default()
    }
}

#[test]
fn rust_syn_only_without_call_resolution_is_unmeasured_with_zero_candidates() {
    let cases = [
        vec![
            CallAnalyzer::RUST_SYNTAX.into(),
            CallAnalyzer::RUST_UNTRUSTED.into(),
        ],
        vec![],
    ];
    for diagnostics in cases {
        let calls = syn_only_rust_calls(diagnostics);
        let report =
            analyze_dead_code(&calls, &[], &DeadCodeEntryPoints::default()).expect("dead code");
        let rust = report
            .language_coverage
            .iter()
            .find(|c| c.language == "rust")
            .expect("rust language coverage");

        assert_eq!(
            rust.status, "unmeasured",
            "syn-only rust must be unmeasured"
        );
        assert!(!rust.measured, "syn-only rust must have measured == false");
        assert!(
            rust.reason.contains("SVELO_TRUST_PROJECT_COMPILER=1"),
            "reason must hint SVELO_TRUST_PROJECT_COMPILER=1, got: {:?}",
            rust.reason
        );
        assert_eq!(rust.unreferenced_internal, 0);
        assert_eq!(rust.unreferenced_exported, 0);
        assert!(report.internal_unreferenced.is_empty());
        assert!(report.exported_unreferenced.is_empty());
        assert!(
            report
                .limitations
                .iter()
                .any(|l| l.to_ascii_lowercase().contains("rust")),
            "limitations should mention unmeasured rust: {:?}",
            report.limitations
        );
    }
}

#[test]
fn rust_with_call_resolver_still_screens_unreferenced_symbols() {
    for backend in ["syn + rust-analyzer scip", "rust-analyzer", "scip"] {
        let calls = CallAnalysis {
            status: "partial".into(),
            analyzers: vec![analyzer_with_backend("rust", backend, "partial", 1, vec![])],
            files: 1,
            classes: vec![
                make_class(
                    "rust",
                    "rust:core.rs::(module)",
                    "src/core.rs",
                    "module",
                    None,
                    &[],
                ),
                make_class(
                    "rust",
                    "rust:core.rs::UnusedInternal",
                    "src/core.rs",
                    "struct",
                    Some("private"),
                    &[],
                ),
                make_class(
                    "rust",
                    "rust:core.rs::ExportedApi",
                    "src/core.rs",
                    "struct",
                    Some("public"),
                    &[],
                ),
            ],
            methods: vec![
                make_method(
                    "rust:core.rs::(module)#main",
                    "rust:core.rs::(module)",
                    "main",
                    "src/core.rs",
                    1,
                    true,
                ),
                make_method(
                    "rust:core.rs::(module)#used_helper",
                    "rust:core.rs::(module)",
                    "used_helper",
                    "src/core.rs",
                    6,
                    true,
                ),
                make_method(
                    "rust:core.rs::(module)#dead_helper",
                    "rust:core.rs::(module)",
                    "dead_helper",
                    "src/core.rs",
                    12,
                    true,
                ),
            ],
            calls: vec![make_call(
                "rust:core.rs::(module)",
                Some("rust:core.rs::(module)#main"),
                Some("rust:core.rs::(module)"),
                Some("rust:core.rs::(module)#used_helper"),
                "project",
                "src/core.rs",
            )],
            ..Default::default()
        };

        let report =
            analyze_dead_code(&calls, &[], &DeadCodeEntryPoints::default()).expect("dead code");
        let rust = report
            .language_coverage
            .iter()
            .find(|c| c.language == "rust")
            .expect("rust language coverage");
        let internal = symbol_ids(&report.internal_unreferenced);
        let exported = symbol_ids(&report.exported_unreferenced);

        assert!(rust.measured, "backend {backend} must be measured");
        assert_eq!(rust.status, "partial", "backend {backend}");
        assert_eq!(rust.unreferenced_internal, 2, "backend {backend}");
        assert_eq!(rust.unreferenced_exported, 1, "backend {backend}");
        assert!(internal.contains(&"rust:core.rs::(module)#dead_helper"));
        assert!(internal.contains(&"rust:core.rs::UnusedInternal"));
        assert!(!internal.contains(&"rust:core.rs::(module)#used_helper"));
        assert!(!internal.contains(&"rust:core.rs::(module)#main"));
        assert!(exported.contains(&"rust:core.rs::ExportedApi"));
    }
}

#[test]
fn mixed_language_syn_only_rust_unmeasured_while_other_language_screened() {
    let mut calls = syn_only_rust_calls(vec![
        CallAnalyzer::RUST_SYNTAX.into(),
        CallAnalyzer::RUST_UNTRUSTED.into(),
    ]);
    calls
        .analyzers
        .push(analyzer_with_backend("java", "javac", "ready", 2, vec![]));
    calls.files = 3;
    calls.classes.extend([
        make_class(
            "java",
            "com.acme.Caller",
            "src/Caller.java",
            "class",
            Some("package"),
            &[],
        ),
        make_class(
            "java",
            "com.acme.InternalHelper",
            "src/InternalHelper.java",
            "class",
            Some("package"),
            &[],
        ),
        make_class(
            "java",
            "com.acme.PublicApi",
            "src/PublicApi.java",
            "class",
            Some("public"),
            &[],
        ),
    ]);
    calls.methods.extend([
        make_method(
            "com.acme.Caller#main()",
            "com.acme.Caller",
            "main",
            "src/Caller.java",
            3,
            true,
        ),
        make_method(
            "com.acme.Caller#usedHelper()",
            "com.acme.Caller",
            "usedHelper",
            "src/Caller.java",
            8,
            false,
        ),
        make_method(
            "com.acme.InternalHelper#dead()",
            "com.acme.InternalHelper",
            "dead",
            "src/InternalHelper.java",
            5,
            false,
        ),
    ]);
    calls.calls.push(make_call(
        "com.acme.Caller",
        Some("com.acme.Caller#main()"),
        Some("com.acme.Caller"),
        Some("com.acme.Caller#usedHelper()"),
        "project",
        "src/Caller.java",
    ));

    let report =
        analyze_dead_code(&calls, &[], &DeadCodeEntryPoints::default()).expect("dead code");
    let by_lang: std::collections::BTreeMap<_, _> = report
        .language_coverage
        .iter()
        .map(|c| (c.language.as_str(), c))
        .collect();
    let internal = symbol_ids(&report.internal_unreferenced);
    let exported = symbol_ids(&report.exported_unreferenced);

    assert_eq!(by_lang["rust"].status, "unmeasured");
    assert!(!by_lang["rust"].measured);
    assert!(
        by_lang["rust"]
            .reason
            .contains("SVELO_TRUST_PROJECT_COMPILER=1")
    );
    assert_eq!(by_lang["rust"].unreferenced_internal, 0);
    assert_eq!(by_lang["rust"].unreferenced_exported, 0);

    assert_eq!(by_lang["java"].status, "ready");
    assert!(by_lang["java"].measured);
    assert_eq!(by_lang["java"].unreferenced_internal, 2);
    assert_eq!(by_lang["java"].unreferenced_exported, 1);

    assert!(internal.contains(&"com.acme.InternalHelper"));
    assert!(internal.contains(&"com.acme.InternalHelper#dead()"));
    assert!(!internal.contains(&"com.acme.Caller#usedHelper()"));
    assert!(exported.contains(&"com.acme.PublicApi"));
    assert!(!internal.iter().any(|id| id.starts_with("rust:")));
    assert!(!exported.iter().any(|id| id.starts_with("rust:")));
}

fn build_test_path_calls(cases: &[(&str, &str, &str)]) -> CallAnalysis {
    let mut calls = CallAnalysis {
        status: "partial".into(),
        analyzers: vec![
            analyzer_with_backend("rust", "syn + rust-analyzer scip", "partial", 6, vec![]),
            analyzer("python", "partial", 1),
            analyzer("typescript", "ready", 3),
        ],
        files: cases.len(),
        ..Default::default()
    };
    for &(lang, file, name) in cases {
        let cls = format!("{lang}:{file}::(module)");
        calls
            .classes
            .push(make_class(lang, &cls, file, "module", None, &[]));
        calls.methods.push(make_method(
            &format!("{cls}#{name}"),
            &cls,
            name,
            file,
            10,
            true,
        ));
    }
    calls
}

#[test]
fn test_prefix_path_exclusion_applies_only_to_python_not_product_files() {
    let product = [
        (
            "rust",
            "crates/svelo-engine/src/test_coverage.rs",
            "compute_coverage_ratio",
        ),
        (
            "rust",
            "crates/svelo-engine/src/test_evidence.rs",
            "parse_evidence_row",
        ),
        (
            "rust",
            "crates/svelo-mcp/src/test_coverage_tools.rs",
            "format_coverage_tool",
        ),
        ("typescript", "src/test_runner.ts", "_collect_suite"),
    ];
    let tests = [
        ("python", "src/test_value.py", "_fixture_helper"),
        ("rust", "src/foo_test.rs", "helper_check"),
        ("rust", "src/foo_tests.rs", "helper_cases"),
        ("rust", "tests/integration.rs", "helper_setup"),
        ("typescript", "src/value.test.ts", "_helper_test"),
        ("typescript", "src/value.spec.ts", "_helper_spec"),
    ];
    let all_cases: Vec<_> = product.into_iter().chain(tests).collect();
    let calls = build_test_path_calls(&all_cases);
    let default_globs = svelo_core::ReviewConfig::default().entry_points;
    for globs in [&[][..], default_globs.as_slice()] {
        let report = analyze_dead_code(&calls, globs, &DeadCodeEntryPoints::default()).unwrap();
        let internal = symbol_ids(&report.internal_unreferenced);
        let exported = symbol_ids(&report.exported_unreferenced);
        for (lang, file, name) in product {
            let id = format!("{lang}:{file}::(module)#{name}");
            assert!(
                internal.contains(&id.as_str()),
                "{file} must not be excluded as test path"
            );
        }
        for (lang, file, name) in tests {
            let id = format!("{lang}:{file}::(module)#{name}");
            assert!(
                !internal.contains(&id.as_str()) && !exported.contains(&id.as_str()),
                "{file} must remain excluded as test path"
            );
        }
    }
}
