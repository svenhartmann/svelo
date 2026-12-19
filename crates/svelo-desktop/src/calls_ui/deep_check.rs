//! Unit tests for Calls tab deep-analysis view models (Loop Depth & N+1,
//! Unreferenced Symbols / Dead-Code Screening) and DE/EN localization parity.

use slint::Model;
use svelo_engine::core::{
    DeadCodeLanguageCoverage, DeadCodeReport, LanguageLoopCoverage, LoopCallStep, LoopDepthReport,
    MethodTransitiveLoop, NPlusOneCandidate, NPlusOneKind, SymbolExposure, UnreferencedSymbol,
};

use super::deep::{DEEP_PAGE, DeepState, build_dead_code_model, build_loops_model};

fn sample_n_plus_one() -> Vec<NPlusOneCandidate> {
    vec![
        NPlusOneCandidate {
            kind: NPlusOneKind::Sql,
            method_id: "java:Orders.java::Orders#sync@10".into(),
            file: "src/Orders.java".into(),
            line: 18,
            target: "orders".into(),
            loop_depth: 2,
            call_chain: vec![LoopCallStep {
                from_method: "java:Orders.java::Orders#sync@10".into(),
                to_method: "java:Repo.java::Repo#fetch@30".into(),
                file: "src/Orders.java".into(),
                line: 18,
                loop_depth: 2,
            }],
            reason: "Indirect SQL access in loop".into(),
        },
        NPlusOneCandidate {
            kind: NPlusOneKind::Http,
            method_id: "java:Orders.java::Orders#sync@10".into(),
            file: "src/Client.java".into(),
            line: 25,
            target: "billing".into(),
            loop_depth: 1,
            call_chain: Vec::new(),
            reason: "Direct HTTP call inside loop".into(),
        },
        NPlusOneCandidate {
            kind: NPlusOneKind::Grpc,
            method_id: "java:Orders.java::Orders#sync@10".into(),
            file: "src/Grpc.java".into(),
            line: 40,
            target: "inventory".into(),
            loop_depth: 1,
            call_chain: Vec::new(),
            reason: "Direct gRPC call inside loop".into(),
        },
    ]
}

fn sample_loop_report() -> LoopDepthReport {
    LoopDepthReport {
        schema_version: 1,
        methods: Vec::new(),
        nested_loop_hotspots: vec![MethodTransitiveLoop {
            method_id: "java:Orders.java::Orders#sync@10".into(),
            class_id: "java:Orders.java::Orders".into(),
            name: "sync".into(),
            file: "src/Orders.java".into(),
            line: 10,
            local_loop_depth: 1,
            transitive_loop_depth: 3,
            in_recursive_loop_cycle: true,
            call_chain: vec![LoopCallStep {
                from_method: "java:Orders.java::Orders#sync@10".into(),
                to_method: "java:Orders.java::Orders#loadItem@42".into(),
                file: "src/Orders.java".into(),
                line: 14,
                loop_depth: 1,
            }],
        }],
        n_plus_one_candidates: sample_n_plus_one(),
        language_coverage: vec![
            LanguageLoopCoverage {
                language: "java".into(),
                status: "ready".into(),
                measured: true,
                methods_analyzed: 12,
                reason: String::new(),
            },
            LanguageLoopCoverage {
                language: "ruby".into(),
                status: "unmeasured".into(),
                measured: false,
                methods_analyzed: 0,
                reason: "Loop depth is not instrumented for ruby.".into(),
            },
        ],
        limitations: vec!["Dynamic dispatch is not resolved statically.".into()],
    }
}

fn sample_dead_code_report() -> DeadCodeReport {
    DeadCodeReport {
        schema_version: 1,
        internal_unreferenced: vec![UnreferencedSymbol {
            symbol_id: "rust:a.rs::(module)#orphan@5".into(),
            kind: "method".into(),
            name: "orphan".into(),
            file: "src/a.rs".into(),
            line: 5,
            exposure: SymbolExposure::Internal,
            module: "core/a".into(),
            reason: "No static callers in analyzed project.".into(),
        }],
        exported_unreferenced: vec![UnreferencedSymbol {
            symbol_id: "rust:api.rs::PublicHelper".into(),
            kind: "type".into(),
            name: "PublicHelper".into(),
            file: "src/api.rs".into(),
            line: 22,
            exposure: SymbolExposure::Exported,
            module: "core/api".into(),
            reason: "Public symbol with no in-project references.".into(),
        }],
        excluded_entry_points: 7,
        language_coverage: vec![
            DeadCodeLanguageCoverage {
                language: "rust".into(),
                status: "partial".into(),
                measured: true,
                total_symbols: 30,
                unresolved_calls: 4,
                unreferenced_internal: 1,
                unreferenced_exported: 1,
                reason: "rust-analyzer unavailable".into(),
            },
            DeadCodeLanguageCoverage {
                language: "php".into(),
                status: "unmeasured".into(),
                measured: false,
                total_symbols: 0,
                unresolved_calls: 0,
                unreferenced_internal: 0,
                unreferenced_exported: 0,
                reason: "No call analyzer active.".into(),
            },
        ],
        limitations: vec!["Reflection and dependency injection are not tracked statically.".into()],
    }
}

#[test]
fn loops_model_maps_hotspots_n_plus_one_and_unmeasured_coverage() {
    let model = build_loops_model(&sample_loop_report(), DEEP_PAGE, DEEP_PAGE);
    assert!(model.ready);
    assert_eq!((model.hotspot_count, model.n_plus_one_count), (1, 3));
    assert!(model.has_unmeasured);
    assert_eq!(model.unmeasured_languages.as_str(), "ruby");

    let hotspot = model.hotspots.row_data(0).expect("hotspot row");
    assert_eq!(hotspot.local_depth, 1);
    assert_eq!(hotspot.transitive_depth, 3);
    assert!(hotspot.recursive);
    assert_eq!(hotspot.file.as_str(), "src/Orders.java");
    assert_eq!(hotspot.line, 10);
    assert_eq!(hotspot.location.as_str(), "src/Orders.java:10");
    assert!(hotspot.call_chain.contains("Orders#sync"));
    assert!(hotspot.call_chain.contains("Orders#loadItem"));

    let kinds: Vec<String> = model.n_plus_one.iter().map(|r| r.kind.into()).collect();
    assert_eq!(kinds, vec!["sql", "http", "grpc"]);
    let sql = model.n_plus_one.row_data(0).expect("sql row");
    assert_eq!(sql.target.as_str(), "orders");
    assert_eq!(sql.effective_depth, 2);
    assert_eq!(sql.file.as_str(), "src/Orders.java");
    assert_eq!(sql.line, 18);
    assert!(sql.call_chain.contains("Repo#fetch"));
    assert_eq!(model.coverage.row_count(), 2);
    assert_eq!(model.limitations.row_count(), 1);
}

#[test]
fn dead_code_model_toggles_internal_and_exported_with_coverage() {
    let report = sample_dead_code_report();
    let mut state = DeepState::new(LoopDepthReport::default(), report.clone());

    let internal = state.dead_code_model();
    assert!(internal.ready);
    assert!(!internal.show_exported);
    assert_eq!((internal.internal_count, internal.exported_count), (1, 1));
    assert_eq!(internal.excluded_entry_points, 7);
    assert!(internal.has_unmeasured);
    assert_eq!(internal.rows.row_count(), 1);
    let row = internal.rows.row_data(0).expect("internal row");
    assert_eq!(row.name.as_str(), "orphan");
    assert_eq!(row.kind.as_str(), "method");
    assert_eq!(row.file.as_str(), "src/a.rs");
    assert_eq!(row.line, 5);
    assert!(!row.exported);

    state.set_dead_code_exported(true);
    let exported = state.dead_code_model();
    assert!(exported.show_exported);
    let exp_row = exported.rows.row_data(0).expect("exported row");
    assert_eq!(exp_row.name.as_str(), "PublicHelper");
    assert_eq!(exp_row.kind.as_str(), "type");
    assert_eq!(exp_row.location.as_str(), "src/api.rs:22");
    assert!(exp_row.exported);

    let cov = exported.coverage.row_data(0).expect("rust coverage");
    assert_eq!(cov.language.as_str(), "rust");
    assert_eq!(cov.unresolved_calls, 4);
    assert_eq!(exported.limitations.row_count(), 1);
    let direct = build_dead_code_model(&report, false, 1);
    assert!(!direct.more);
}

#[test]
fn compute_reuses_calls_and_topology_on_python_shop_fixture() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/deep-analysis/n-plus-one/python-shop");
    let loaded = svelo_engine::load_config(None, &root).expect("config");
    let calls = svelo_engine::analyze_calls(&root, &loaded.config);
    let topology = svelo_engine::analyze_services(&root).expect("topology");
    let deep = DeepState::compute(&root, &loaded.config, &calls, Ok(&topology));
    let loops = deep.loops_model();
    assert!(loops.ready);
    assert!(loops.n_plus_one_count >= 1, "python-shop has static N+1");
    let dead = deep.dead_code_model();
    assert!(dead.ready);
    assert!(dead.coverage.row_count() >= 1);
}

#[test]
fn deep_slint_labels_have_german_translations() {
    let po = crate::tab_support::texts_check::po_de();
    for key in [
        "Loop depth & N+1",
        "Loop depth & N+1 ({})",
        "Unreferenced symbols",
        "Unreferenced symbols ({})",
        "unmeasured",
        "type",
        "Static N+1 candidates ({})",
        "Nested loop hotspots ({})",
        "Internal ({})",
        "Exported ({})",
        "Static dead-code screening only: reflection, dependency injection, dynamic dispatch and external callers are not statically visible. Verify references before removing any symbol.",
        "Service coupling & self-calls",
        "Service self-calls",
        "Per-service coupling metrics",
        "Pairwise shared public types",
        "Detect interprocedural nested loop hotspots and static SQL/HTTP/gRPC N+1 candidates.",
        "Screen the static call graph for unreferenced internal and exported symbols.",
    ] {
        assert!(po.contains_key(key), "missing DE translation for `{key}`");
    }
}
