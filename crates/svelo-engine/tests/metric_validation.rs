//! Stage 1 public textbook and spec golden metric validation suite (R6).
//!
//! Validates Svelo's core metrics against canonical literature and specification
//! references under `fixtures/metric-validation/`:
//! - SonarSource Cognitive Complexity Whitepaper (Appendix B/C)
//! - Lakos (1996) CCD/ACD/NCCD & MacCormack (2006) System Propagation Cost
//! - Mo, Cai, Kazman (ICSE 2016) Decoupling Level (DRH)
//! - MacCormack Core-Periphery, Arcan Hub-Like Dependencies & Wen/Tzerpos MoJoFM
//! - R. C. Martin (Ca/Ce/I/A/D', Zones, SDP)
//! - Chidamber & Kemerer (1994) / Hitz & Montazeri (1995) LCOM4
//!
//! Every fixture run stages files into an isolated `tempfile::TempDir` so the
//! repository checkout is never mutated.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use svelo_engine::analysis::{
    ClusteringConfig, ClusteringInput, SimulationContext, cluster_bounded_contexts,
    decoupling_level, lakos_metrics, sdp_violations, system_propagation_cost, tangledness,
    zone_stats,
};
use svelo_engine::core::{
    AbstractionMetric, CallAnalysis, Cut, Edge, Graph, LayerConfig, LayerOrigin, Node, NodeId,
    NodeKind, ZoneStats,
};
use svelo_engine::{
    ClassMetrics, CodeMetricsReport, DecomposeOptions, Level, analyze_bounded_contexts,
    analyze_calls, analyze_run_quiet, class_cohesion, code_metrics, load_config,
    measure_review_zones, review_performance,
};

fn fixture_dir(rel: &str) -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let path = root.join("fixtures/metric-validation").join(rel);
    assert!(
        path.exists(),
        "missing Stage 1 metric validation fixture: {}",
        path.display()
    );
    path
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create staging dir");
    for entry in fs::read_dir(src).expect("read fixture dir") {
        let entry = entry.expect("dir entry");
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).expect("copy fixture file");
        }
    }
}

fn stage_fixture(rel: &str) -> tempfile::TempDir {
    let src = fixture_dir(rel);
    let dir = tempfile::tempdir().expect("tempdir");
    copy_dir_recursive(&src, dir.path());
    dir
}

fn tool_on_path(bin: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let candidate = dir.join(bin);
        candidate.is_file() || (cfg!(windows) && dir.join(format!("{bin}.exe")).is_file())
    })
}

fn method_cognitive(calls: &CallAnalysis, report: &CodeMetricsReport, name: &str) -> u32 {
    let call_method = calls
        .methods
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| {
            let names: Vec<_> = calls.methods.iter().map(|m| m.name.as_str()).collect();
            panic!("missing method `{name}` in call analysis; found {names:?}");
        });
    report
        .methods
        .iter()
        .find(|m| m.method_id == call_method.id)
        .and_then(|m| m.cognitive)
        .unwrap_or_else(|| {
            panic!(
                "method `{name}` ({}) has no cognitive metric",
                call_method.id
            )
        })
}

fn assert_cognitive_suite(calls: &CallAnalysis, expected: &[(&str, u32)], lang: &str) {
    let report = code_metrics(calls);
    for &(name, want) in expected {
        let got = method_cognitive(calls, &report, name);
        assert_eq!(
            got, want,
            "{lang}: cognitive complexity mismatch for `{name}`"
        );
    }
    let flat = method_cognitive(calls, &report, expected[1].0);
    let nested = method_cognitive(calls, &report, expected[2].0);
    assert!(
        flat < nested,
        "{lang}: flat switch/match ({flat}) must score below nested if/else ({nested})"
    );
}

fn make_graph(names: &[&str], edges: &[(&str, &str)]) -> Graph {
    let id_of = |name: &str| -> NodeId {
        NodeId(
            names
                .iter()
                .position(|n| *n == name)
                .unwrap_or_else(|| panic!("unknown test node `{name}`")) as u32,
        )
    };
    Graph {
        schema_version: 1,
        root: "/metric-validation".into(),
        nodes: names
            .iter()
            .enumerate()
            .map(|(i, name)| Node {
                id: NodeId(i as u32),
                name: (*name).into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            })
            .collect(),
        edges: edges
            .iter()
            .map(|(from, to)| Edge {
                from: id_of(from),
                to: id_of(to),
                refs: Vec::new(),
                count: Some(1),
            })
            .collect(),
        semantic: None,
        review_kpis: None,
    }
}

fn find_class<'a>(report: &'a CodeMetricsReport, short: &str) -> &'a ClassMetrics {
    report
        .classes
        .iter()
        .find(|c| {
            c.class_id == short
                || c.class_id.ends_with(&format!(".{short}"))
                || c.class_id.ends_with(&format!("${short}"))
        })
        .unwrap_or_else(|| {
            let ids: Vec<_> = report.classes.iter().map(|c| c.class_id.as_str()).collect();
            panic!("missing class `{short}` in code metrics; found {ids:?}");
        })
}

#[test]
fn readme_documents_all_canonical_sources() {
    // SPEC: R6
    let path = fixture_dir("README.md");
    let text = fs::read_to_string(&path).expect("read fixtures/metric-validation/README.md");
    for source in [
        "SonarSource",
        "Lakos",
        "Martin",
        "Chidamber",
        "Hitz",
        "MacCormack",
        "Mo",
        "Arcan",
        "Wen",
    ] {
        assert!(
            text.contains(source),
            "README.md must cite literature/spec source `{source}`"
        );
    }
    let mentions_recursion = text.contains("recursion")
        || text.contains("Recursion")
        || text.contains("Rekursion")
        || text.contains("rekursion");
    assert!(
        mentions_recursion && text.contains("+0"),
        "README.md must explicitly document Svelo's direct-recursion +0 cognitive gap"
    );
}

#[test]
fn cognitive_complexity_rust_matches_sonarsource_whitepaper() {
    // SPEC: R6
    let dir = stage_fixture("cognitive/rust");
    assert!(
        dir.path().join("src/lib.rs").is_file(),
        "expected cognitive/rust/src/lib.rs"
    );
    let loaded = load_config(None, dir.path()).expect("load config");
    let calls = analyze_calls(dir.path(), &loaded.config);
    assert_ne!(
        calls.status, "unavailable",
        "Rust syn-AST cognitive scanner must run offline: {:?}",
        calls.diagnostics
    );
    // SonarSource Whitepaper Appendix B/C:
    // - sum_of_primes: for(+1) + nested for(+2) + nested if(+3) + labeled continue(+1) = 7
    // - flat_match: match(+1) = 1 vs nested_if: if(+1)+if(+2)+if(+3)+else(+1) = 7
    // - same_boolean_chain (a && b && c && d): +1 vs mixed_boolean_chain (a && b || c && d): +3
    // - early_return: if(+1) + return(+0) = 1
    // - direct_recursion: if(+1) + recursion(+0 characterized gap vs SonarSource +1) = 1
    assert_cognitive_suite(
        &calls,
        &[
            ("sum_of_primes", 7),
            ("flat_match", 1),
            ("nested_if", 7),
            ("same_boolean_chain", 1),
            ("mixed_boolean_chain", 3),
            ("early_return", 1),
            ("direct_recursion", 1),
        ],
        "rust",
    );
}

fn check_optional_cognitive(rel: &str, file: &str, tool: Option<&str>, expected: &[(&str, u32)]) {
    let dir = stage_fixture(rel);
    let src = fs::read_to_string(dir.path().join(file))
        .unwrap_or_else(|e| panic!("read {rel}/{file}: {e}"));
    for &(symbol, _) in expected {
        assert!(src.contains(symbol), "{rel}/{file} missing `{symbol}`");
    }
    let loaded = load_config(None, dir.path()).expect("load config");
    let calls = analyze_calls(dir.path(), &loaded.config);
    let required = tool.is_some_and(tool_on_path);
    if calls.status != "unavailable" || required {
        assert_ne!(
            calls.status, "unavailable",
            "{rel}: required tool on PATH but call analysis failed: {:?}",
            calls.diagnostics
        );
        assert_cognitive_suite(&calls, expected, rel);
    } else {
        eprintln!(
            "metric_validation [{rel}]: optional toolchain unavailable; status={} diagnostics={:?}",
            calls.status, calls.diagnostics
        );
        assert!(!calls.diagnostics.is_empty());
    }
}

#[test]
fn cognitive_complexity_java_ts_python_follow_pipeline() {
    // SPEC: R6
    let camel = [
        ("sumOfPrimes", 7),
        ("flatSwitch", 1),
        ("nestedIf", 7),
        ("sameBooleanChain", 1),
        ("mixedBooleanChain", 3),
        ("earlyReturn", 1),
        ("directRecursion", 1),
    ];
    let py = [
        ("sum_of_primes", 6),
        ("flat_match", 1),
        ("nested_if", 7),
        ("same_boolean_chain", 1),
        ("mixed_boolean_chain", 3),
        ("early_return", 1),
        ("direct_recursion", 1),
    ];
    check_optional_cognitive("cognitive/java", "CognitiveRef.java", Some("javac"), &camel);
    check_optional_cognitive("cognitive/python", "cognitive_ref.py", Some("python3"), &py);
    // TypeScript call analysis additionally requires a trusted local `typescript` package.
    check_optional_cognitive("cognitive/ts", "cognitive_ref.ts", None, &camel);
}

#[test]
fn lakos_and_maccormack_pc_on_chain_tree_cycle_and_isolated() {
    // SPEC: R6
    let chain_dir = stage_fixture("lakos-chain");
    let chain_cfg = load_config(None, chain_dir.path()).expect("chain config");
    let chain = analyze_run_quiet(chain_dir.path(), &chain_cfg, Level::Module).expect("chain run");
    assert_eq!(chain.report.summary.nodes, 4);
    assert_eq!(chain.report.summary.edges, 3);
    assert_eq!(chain.report.summary.ccd, 10);
    assert!((chain.report.summary.acd - 2.5).abs() < 1e-9);
    let expected_chain_nccd = 10.0 / (5.0 * 5.0f64.log2() - 4.0);
    assert!((chain.report.summary.nccd - expected_chain_nccd).abs() < 1e-9);
    let chain_kpis = chain.report.review_kpis.as_ref().expect("chain kpis");
    let chain_spc = chain_kpis
        .system_propagation_cost
        .as_ref()
        .expect("chain spc");
    assert_eq!((chain_spc.ccd, chain_spc.nodes), (10, 4));
    assert!((chain_spc.pc - 0.625).abs() < 1e-9);
    assert_eq!(
        chain_kpis.tangledness.as_ref().expect("tangledness").quote,
        0.0
    );

    let tree_dir = stage_fixture("lakos-tree");
    let tree_cfg = load_config(None, tree_dir.path()).expect("tree config");
    let tree = analyze_run_quiet(tree_dir.path(), &tree_cfg, Level::Module).expect("tree run");
    assert_eq!(tree.report.summary.nodes, 7);
    assert_eq!(tree.report.summary.edges, 6);
    assert_eq!(tree.report.summary.ccd, 17);
    assert!((tree.report.summary.acd - 17.0 / 7.0).abs() < 1e-9);
    assert!((tree.report.summary.nccd - 1.0).abs() < 1e-9);
    let tree_spc = tree
        .report
        .review_kpis
        .as_ref()
        .expect("tree kpis")
        .system_propagation_cost
        .as_ref()
        .expect("tree spc");
    assert_eq!((tree_spc.ccd, tree_spc.nodes), (17, 7));
    assert!((tree_spc.pc - 17.0 / 49.0).abs() < 1e-9);

    // Additional Lakos (1996) / MacCormack (2006) canonical bounds: full cycle and isolated.
    let cycle = make_graph(
        &["a", "b", "c", "d"],
        &[("a", "b"), ("b", "c"), ("c", "d"), ("d", "a")],
    );
    assert_eq!(lakos_metrics(&cycle).0, 16);
    assert!((system_propagation_cost(&cycle).pc - 1.0).abs() < 1e-9);
    assert!((tangledness(&cycle).quote - 1.0).abs() < 1e-9);

    let isolated = make_graph(&["a", "b", "c", "d"], &[]);
    assert_eq!(lakos_metrics(&isolated).0, 4);
    assert!((system_propagation_cost(&isolated).pc - 0.25).abs() < 1e-9);
    assert_eq!(tangledness(&isolated).quote, 0.0);
}

#[test]
fn decoupling_level_and_core_periphery_on_design_rule_star() {
    // SPEC: R6
    let dir = stage_fixture("design-rule-star");
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze star");
    assert_eq!(run.report.summary.nodes, 5);
    assert_eq!(run.report.summary.edges, 4);

    let kpis = run.report.review_kpis.as_ref().expect("review_kpis");
    let dl = kpis.decoupling_level.as_ref().expect("decoupling_level");
    assert!(
        (dl.dl - 0.84).abs() < 1e-9,
        "expected DL=0.84, got {}",
        dl.dl
    );
    assert_eq!(dl.design_rule_nodes, 1);
    assert_eq!(dl.independent_modules, 4);
    assert_eq!(dl.layers, 2);
    assert_eq!(dl.total_nodes, 5);

    let cp = kpis.core_periphery.as_ref().expect("core_periphery");
    assert_eq!(
        (
            cp.core,
            cp.shared,
            cp.control,
            cp.periphery,
            cp.isolated,
            cp.total
        ),
        (0, 1, 0, 4, 0, 5)
    );
    let share_sum =
        cp.core_share + cp.shared_share + cp.control_share + cp.periphery_share + cp.isolated_share;
    assert!((share_sum - 1.0).abs() < 1e-9);
    assert!(
        kpis.hub_like_dependencies.is_empty(),
        "pure sink dr.ts must not be flagged as hub-like"
    );

    let monolith = make_graph(
        &["a", "b", "c", "d"],
        &[("a", "b"), ("b", "c"), ("c", "d"), ("d", "a")],
    );
    assert_eq!(decoupling_level(&monolith).dl, 0.0);
}

#[test]
fn hub_like_dependency_and_cyclic_core_on_hub_and_cycle() {
    // SPEC: R6
    let dir = stage_fixture("hub-and-cycle");
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze hub-and-cycle");
    assert_eq!(run.report.summary.nodes, 9);

    let kpis = run.report.review_kpis.as_ref().expect("review_kpis");
    let cp = kpis.core_periphery.as_ref().expect("core_periphery");
    assert!(
        cp.core >= 2,
        "cyclic core_a <-> core_b must land in core_periphery.core >= 2, got {}",
        cp.core
    );
    assert_eq!(
        cp.core + cp.shared + cp.control + cp.periphery + cp.isolated,
        cp.total
    );

    let hub = kpis
        .hub_like_dependencies
        .iter()
        .find(|h| h.module == "hub.ts")
        .expect("hub.ts must be detected as HubLikeDependency");
    assert!(hub.fan_in >= 3 && hub.fan_out >= 3);
    assert!(hub.balance_ratio >= 0.25);

    for non_hub in [
        "in1.ts", "in2.ts", "in3.ts", "out1.ts", "out2.ts", "out3.ts",
    ] {
        assert!(
            !kpis
                .hub_like_dependencies
                .iter()
                .any(|h| h.module == non_hub),
            "pure source/sink `{non_hub}` must not be flagged as HubLikeDependency"
        );
    }
}

#[test]
fn modularity_alignment_and_mojofm_identical_vs_shifted() {
    // SPEC: R6
    let dir = stage_fixture("design-rule-star");
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze star");
    let opts = DecomposeOptions {
        enable_git: false,
        enable_tables: false,
        enable_ownership: false,
        ..DecomposeOptions::default()
    };
    let fixture_report =
        analyze_bounded_contexts(dir.path(), &run.config, &run.graph, &opts).expect("decompose");
    assert!(fixture_report.alignment.is_some());

    // Canonical Wen & Tzerpos (2004) MoJoFM reference on two disjoint components:
    // Optimal Leiden partition is {{alpha/a0, alpha/a1}, {beta/b0, beta/b1}}.
    let graph = make_graph(
        &["alpha/a0", "alpha/a1", "beta/b0", "beta/b1"],
        &[("alpha/a0", "alpha/a1"), ("beta/b0", "beta/b1")],
    );
    let cfg = ClusteringConfig::default();
    let identical = cluster_bounded_contexts(&ClusteringInput::from_view(&graph), &cfg)
        .expect("identical clustering")
        .alignment
        .expect("identical alignment");
    assert_eq!(identical.partition_source, "module_prefix");
    assert!((identical.mojofm - 100.0).abs() < 1e-9);
    assert!(identical.modularity_gap.abs() < 1e-9);

    let cut = Cut::new(graph.nodes.iter().map(|n| n.id));
    let shifted_layers = vec![
        LayerConfig {
            name: "first".into(),
            contains: vec!["alpha/a0".into(), "alpha/a1".into(), "beta/b0".into()],
            may_depend_on: Vec::new(),
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "second".into(),
            contains: vec!["beta/b1".into()],
            may_depend_on: Vec::new(),
            origin: LayerOrigin::Declared,
        },
    ];
    let mut shifted_input = ClusteringInput::from_view(&graph);
    shifted_input.simulation = Some(SimulationContext {
        full_graph: &graph,
        cut: &cut,
        layers: &shifted_layers,
    });
    let shifted = cluster_bounded_contexts(&shifted_input, &cfg)
        .expect("shifted clustering")
        .alignment
        .expect("shifted alignment");
    assert_eq!(shifted.partition_source, "declared_layers");
    assert!(
        shifted.mojofm < 100.0 && (shifted.mojofm - 50.0).abs() < 1e-9,
        "expected MoJoFM=50.0 for single-move shift, got {}",
        shifted.mojofm
    );
    assert!(shifted.modularity_gap > 0.0);
}

#[test]
fn martin_zones_and_sdp_violations_fixture_and_offline() {
    // SPEC: R6
    let dir = stage_fixture("martin-zones");
    let loaded = load_config(None, dir.path()).expect("load martin-zones config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze martin-zones");
    let metric_of = |needle: &str| {
        run.report
            .metrics
            .iter()
            .find(|(k, _)| k.contains(needle))
            .map(|(_, m)| m)
            .unwrap_or_else(|| panic!("missing `{needle}` metric in {:?}", run.report.metrics))
    };
    assert_eq!(metric_of("pain").instability, 0.0);
    assert!(metric_of("pain").fan_in >= 1);
    assert_eq!(metric_of("client").instability, 1.0);
    assert_eq!(metric_of("useless").instability, 1.0);

    if tool_on_path("javac") {
        let zones = measure_review_zones(dir.path(), &run.config, &run.graph, &run.view)
            .expect("measure_review_zones")
            .expect("javac must produce ZoneStats for martin-zones");
        assert_eq!(
            zones,
            ZoneStats {
                zone_of_pain: 1,
                zone_of_uselessness: 1,
                main_sequence: 1,
                unmeasured: 0,
            }
        );
        let perf = review_performance(dir.path(), &run.config, &run.graph, &run.view)
            .expect("review_performance");
        let abs_of = |needle: &str| {
            perf.abstractions
                .iter()
                .find(|a| a.scope == "node" && a.name.contains(needle))
                .and_then(|a| a.abstractness)
        };
        assert_eq!(abs_of("pain"), Some(0.0));
        assert_eq!(abs_of("useless"), Some(1.0));
        assert_eq!(abs_of("client"), Some(0.0));
    } else {
        eprintln!("metric_validation [martin-zones]: javac not on PATH; skipped compiler zones");
    }

    // Deterministic offline SDP + ZoneStats reference (always runs without javac).
    let g = make_graph(
        &["stable", "unstable", "c1", "c2", "c3", "l1", "l2", "l3"],
        &[
            ("c1", "stable"),
            ("c2", "stable"),
            ("c3", "stable"),
            ("stable", "unstable"),
            ("unstable", "l1"),
            ("unstable", "l2"),
            ("unstable", "l3"),
        ],
    );
    let sdp = sdp_violations(&g);
    assert_eq!(sdp.len(), 1);
    assert_eq!(
        (sdp[0].from.as_str(), sdp[0].to.as_str()),
        ("stable", "unstable")
    );
    assert!((sdp[0].i_from.unwrap() - 0.25).abs() < 1e-6);
    assert!((sdp[0].i_to.unwrap() - 0.75).abs() < 1e-6);

    let zone_graph = make_graph(&["pain", "useless", "main", "unknown"], &[]);
    let mk = |name: &str, a: Option<f64>, i: f64, cov: &str| AbstractionMetric {
        scope: "node".into(),
        name: name.into(),
        nodes: vec![name.into()],
        types: 1,
        abstract_types: u32::from(a.is_some_and(|v| v > 0.5)),
        fan_in: 0,
        fan_out: 0,
        instability: i,
        abstractness: a,
        distance: None,
        coverage: cov.into(),
        reason: None,
    };
    let stats = zone_stats(
        &zone_graph,
        &[
            mk("pain", Some(0.0), 0.0, "complete"),
            mk("useless", Some(1.0), 1.0, "complete"),
            mk("main", Some(0.5), 0.5, "complete"),
            mk("unknown", None, 0.5, "unavailable"),
        ],
    );
    assert_eq!(
        stats,
        ZoneStats {
            zone_of_pain: 1,
            zone_of_uselessness: 1,
            main_sequence: 1,
            unmeasured: 1,
        }
    );
}

fn offline_ck_analysis() -> CallAnalysis {
    let cls = |id: &str, line: u32| json!({"id":id,"name":id,"language":"java","package":"ck","file":"M.java","graph_node":"ck/M.java","line":line,"kind":"class"});
    let mth = |c: &str, n: &str, line: u32, cyc: u32| json!({"id":format!("{c}#{n}"),"class_id":c,"name":n,"signature":format!("{n}()"),"file":"M.java","line":line,"is_static":false,"complexity":{"cyclomatic":cyc,"max_nesting":usize::from(cyc > 1),"definition":"ast-decisions-v1"}});
    let fld =
        |n: &str, line: u32| json!({"id":n,"name":n,"is_static":false,"file":"M.java","line":line});
    let acc =
        |m: &str, f: &str, line: u32| json!({"method":m,"field":f,"file":"M.java","line":line});
    let inh = |id: &str, base: Option<&str>, depth: u32| json!({"class_id":id,"base_class":base,"depth":depth,"status":"ready"});
    serde_json::from_value(json!({
        "status": "ready", "files": 1, "diagnostics": [],
        "classes": [cls("Base",1), cls("Leaf",2), cls("DepA",3), cls("DepB",4), cls("L1",5), cls("L2",6), cls("L3",7)],
        "methods": [
            mth("Leaf","m1",10,2), mth("Leaf","m2",11,1),
            mth("L1","a",20,1), mth("L1","b",21,1),
            mth("L2","a",30,1), mth("L2","b",31,1),
            mth("L3","a",40,1), mth("L3","b",41,1), mth("L3","c",42,1)
        ],
        "calls": [
            {"from_class":"Leaf","from_method":"Leaf#m1","to_class":"DepA","to_method":"DepA#f","target_label":"DepA#f","dispatch":"instance","resolution":"project","file":"M.java","line":10,"column":1,"code":"a.f()"},
            {"from_class":"Leaf","from_method":"Leaf#m2","to_class":"DepB","to_method":"DepB#g","target_label":"DepB#g","dispatch":"instance","resolution":"project","file":"M.java","line":11,"column":1,"code":"b.g()"}
        ],
        "details": {
            "enumeration_complete": true, "definition": "source-types-state/v1",
            "type_uses": [
                {"from_class":"Leaf","from_method":null,"to_class":"DepA","target_label":"DepA","role":"field","resolution":"project","file":"M.java","line":2,"code":"DepA"},
                {"from_class":"Leaf","from_method":null,"to_class":"DepB","target_label":"DepB","role":"field","resolution":"project","file":"M.java","line":2,"code":"DepB"}
            ],
            "inheritance": [inh("Base",None,0), inh("Leaf",Some("Base"),1), inh("DepA",None,0), inh("DepB",None,0), inh("L1",None,0), inh("L2",None,0), inh("L3",None,0)],
            "class_states": [
                {"class_id":"Leaf","status":"ready","fields":[],"accesses":[]},
                {"class_id":"L1","status":"ready","fields":[fld("x",5)],"accesses":[acc("L1#a","x",20),acc("L1#b","x",21)]},
                {"class_id":"L2","status":"ready","fields":[fld("x",6),fld("y",6)],"accesses":[acc("L2#a","x",30),acc("L2#b","y",31)]},
                {"class_id":"L3","status":"ready","fields":[fld("x",7),fld("y",7),fld("z",7)],"accesses":[acc("L3#a","x",40),acc("L3#b","y",41),acc("L3#c","z",42)]}
            ]
        }
    }))
    .expect("parse offline CallAnalysis")
}

#[test]
fn ck_and_lcom4_metrics_java_fixture_and_offline_reference() {
    // SPEC: R6
    let dir = stage_fixture("ck-lcom4");
    assert!(dir.path().join("MetricsSample.java").is_file());
    let loaded = load_config(None, dir.path()).expect("ck-lcom4 config");
    if tool_on_path("javac") {
        let calls = analyze_calls(dir.path(), &loaded.config);
        assert_ne!(
            calls.status, "unavailable",
            "javac is on PATH but ck-lcom4 call analysis failed: {:?}",
            calls.diagnostics
        );
        let cm = code_metrics(&calls);
        assert_eq!(find_class(&cm, "Base").dit.value, Some(1));
        assert_eq!(find_class(&cm, "Base").noc.value, Some(1));
        assert_eq!(find_class(&cm, "Mid").dit.value, Some(2));
        assert_eq!(find_class(&cm, "Mid").noc.value, Some(1));
        let leaf = find_class(&cm, "Leaf");
        assert_eq!(leaf.dit.value, Some(3));
        assert_eq!(leaf.noc.value, Some(0));
        assert_eq!(leaf.cbo.value, Some(2));
        assert_eq!(leaf.rfc.value, Some(4));
        assert_eq!(leaf.wmc.value, Some(3));
        assert_eq!(find_class(&cm, "CohesiveOne").lcom4, Some(1));
        assert_eq!(find_class(&cm, "SplitTwo").lcom4, Some(2));
        assert_eq!(find_class(&cm, "SplitThree").lcom4, Some(3));
    } else {
        eprintln!("metric_validation [ck-lcom4]: javac not on PATH; skipped Java CK/LCOM4 run");
    }

    let offline = offline_ck_analysis();
    let cm = code_metrics(&offline);
    assert_eq!(find_class(&cm, "Leaf").cbo.value, Some(2));
    assert_eq!(find_class(&cm, "Leaf").rfc.value, Some(4));
    assert_eq!(find_class(&cm, "Leaf").dit.value, Some(1));
    assert_eq!(find_class(&cm, "Base").noc.value, Some(1));
    assert_eq!(find_class(&cm, "Leaf").wmc.value, Some(3));
    let coh = class_cohesion(&offline);
    let lcom4 = |id: &str| coh.iter().find(|r| r.class_id == id).and_then(|r| r.lcom4);
    assert_eq!(
        (lcom4("L1"), lcom4("L2"), lcom4("L3")),
        (Some(1), Some(2), Some(3))
    );
}
