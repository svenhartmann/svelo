use std::collections::BTreeMap;
use std::path::PathBuf;

use svelo_analysis::{NodeAttributes, fitness_finding_id};
use svelo_core::{
    CallAnalyzer, CustomRule, Edge, FindingKind, FitnessRuleKind, FitnessSeverity, Graph,
    MetricLevel, ModuleMetrics, Node, NodeId, NodeKind, OnUnmeasured, Severity, StringOrList,
};
use svelo_semantic::code_metrics::{ClassMetrics, CodeMetricsReport, CountMetric};

use crate::fitness_metrics::{MetricEvalContext, evaluate_metric_rules_with};

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fitness-functions/03")
}

fn sample_graph() -> Graph {
    Graph {
        schema_version: 1,
        root: "/fixture/03".into(),
        nodes: vec![
            Node {
                id: NodeId(0),
                name: "domain".into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            },
            Node {
                id: NodeId(1),
                name: "domain/small.ts".into(),
                kind: NodeKind::File,
                parent: Some(NodeId(0)),
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(2),
                name: "domain/large.ts".into(),
                kind: NodeKind::File,
                parent: Some(NodeId(0)),
                lang: Some("ts".into()),
            },
            Node {
                id: NodeId(3),
                name: "app/caller.ts".into(),
                kind: NodeKind::File,
                parent: None,
                lang: Some("ts".into()),
            },
        ],
        edges: vec![
            Edge {
                from: NodeId(3),
                to: NodeId(1),
                refs: vec![],
                count: Some(1),
            },
            Edge {
                from: NodeId(3),
                to: NodeId(2),
                refs: vec![],
                count: Some(1),
            },
            Edge {
                from: NodeId(2),
                to: NodeId(1),
                refs: vec![],
                count: Some(1),
            },
        ],
        semantic: None,
        review_kpis: None,
    }
}

fn source_paths() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("domain/small.ts".into(), "src/domain/small.ts".into()),
        ("domain/large.ts".into(), "src/domain/large.ts".into()),
    ])
}

fn ready_count(value: u64) -> CountMetric {
    CountMetric {
        value: Some(value),
        observed: value,
        status: "ready".into(),
        evidence: vec![],
    }
}

fn partial_count() -> CountMetric {
    CountMetric {
        value: None,
        observed: 0,
        status: "partial".into(),
        evidence: vec![],
    }
}

#[test]
fn max_file_lines_checks_boundary_and_never_starts_semantic_compiler() {
    let root = fixture_root();
    let graph = sample_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let module_metrics = BTreeMap::new();
    let paths = source_paths();
    let ctx = MetricEvalContext {
        root: &root,
        graph: &graph,
        attrs: &attrs,
        module_metrics: &module_metrics,
        source_paths: &paths,
        modules_depth: 1,
    };

    // small.ts has 4 lines (== limit -> allowed), large.ts has 10 lines (> 4 -> violation).
    let rule = CustomRule {
        id: "short-domain-files".into(),
        kind: Some(FitnessRuleKind::Metric),
        scope: Some(StringOrList::from(&["domain/**"][..])),
        max_file_lines: Some(4),
        severity: FitnessSeverity::Error,
        ..CustomRule::default()
    };

    let mut compiler_called = false;
    let findings = evaluate_metric_rules_with(&ctx, &[rule], || {
        compiler_called = true;
        unreachable!("max_file_lines must not invoke semantic analyzer")
    })
    .unwrap();

    assert!(!compiler_called);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::FitnessRule);
    assert_eq!(
        findings[0].id,
        fitness_finding_id(
            "short-domain-files",
            FitnessRuleKind::Metric,
            &["max_file_lines", "domain/large.ts"]
        )
    );
    assert_eq!(findings[0].evidence.len(), 1);
    assert_eq!(findings[0].evidence[0].file, "src/domain/large.ts");
    assert_eq!(findings[0].evidence[0].line, 1);
    assert!(findings[0].evidence[0].raw.contains("10"));
    assert!(findings[0].evidence[0].raw.contains("4"));
}

#[test]
fn max_fan_in_and_fan_out_support_module_default_and_file_level_without_compiler() {
    let root = fixture_root();
    let graph = sample_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let mut module_metrics = BTreeMap::new();
    module_metrics.insert(
        "domain".into(),
        ModuleMetrics {
            fan_in: 5,
            fan_out: 2,
            instability: 0.28,
            in_cycle: false,
        },
    );
    let paths = source_paths();
    let ctx = MetricEvalContext {
        root: &root,
        graph: &graph,
        attrs: &attrs,
        module_metrics: &module_metrics,
        source_paths: &paths,
        modules_depth: 1,
    };

    let rules = vec![
        // Default level = module: fan_in 5 > 4 violates, fan_out 2 == 2 passes.
        CustomRule {
            id: "mod-fan".into(),
            kind: Some(FitnessRuleKind::Metric),
            scope: Some(StringOrList::from(&["domain/**"][..])),
            max_fan_in: Some(4),
            max_fan_out: Some(2),
            ..CustomRule::default()
        },
        // Explicit level = file: domain/small.ts has fan_in 2 (> 1 violates), large.ts has fan_in 1 (== 1 passes).
        CustomRule {
            id: "file-fan".into(),
            kind: Some(FitnessRuleKind::Metric),
            scope: Some(StringOrList::from(&["domain/**"][..])),
            level: Some(MetricLevel::File),
            max_fan_in: Some(1),
            ..CustomRule::default()
        },
    ];

    let mut compiler_called = false;
    let findings = evaluate_metric_rules_with(&ctx, &rules, || {
        compiler_called = true;
        unreachable!("fan_in/fan_out must not invoke semantic analyzer")
    })
    .unwrap();

    assert!(!compiler_called);
    assert_eq!(findings.len(), 2, "{findings:?}");
    let nodes: Vec<&str> = findings.iter().map(|f| f.nodes[0].as_str()).collect();
    assert!(nodes.contains(&"domain"), "{nodes:?}");
    assert!(nodes.contains(&"domain/small.ts"), "{nodes:?}");
}

#[test]
fn semantic_metrics_evaluate_lazily_once_and_enforce_strict_greater_than_limit() {
    let root = fixture_root();
    let graph = sample_graph();
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let module_metrics = BTreeMap::new();
    let paths = source_paths();
    let ctx = MetricEvalContext {
        root: &root,
        graph: &graph,
        attrs: &attrs,
        module_metrics: &module_metrics,
        source_paths: &paths,
        modules_depth: 1,
    };

    let report = CodeMetricsReport {
        definition: "code-metrics/v1".into(),
        status: "ready".into(),
        classes: vec![
            ClassMetrics {
                class_id: "ts:domain/small.ts::Small".into(),
                node: "domain/small.ts".into(),
                file: "src/domain/small.ts".into(),
                cbo: ready_count(5),
                rfc: ready_count(1),
                dit: ready_count(0),
                noc: ready_count(0),
                wmc: ready_count(10),
                lcom4: Some(2), // == limit 2 -> allowed
            },
            ClassMetrics {
                class_id: "ts:domain/large.ts::LargeEntity".into(),
                node: "domain/large.ts".into(),
                file: "src/domain/large.ts".into(),
                cbo: ready_count(8), // > 5 -> violation
                rfc: ready_count(4),
                dit: ready_count(0),
                noc: ready_count(0),
                wmc: ready_count(15), // > 10 -> violation
                lcom4: Some(3),       // > 2 -> violation
            },
        ],
        methods: vec![],
        diagnostics: vec![],
        analyzers: vec![CallAnalyzer {
            language: "typescript".into(),
            backend: "tsc".into(),
            status: "ready".into(),
            files: 2,
            version: Some("5.6".into()),
            project: None,
            diagnostics: vec![],
        }],
        coverage: BTreeMap::new(),
        coverage_actions: vec![],
    };

    let rules = vec![
        CustomRule {
            id: "domain-cohesion".into(),
            kind: Some(FitnessRuleKind::Metric),
            scope: Some(StringOrList::from(&["domain/**"][..])),
            max_lcom4: Some(2),
            max_cbo: Some(5),
            ..CustomRule::default()
        },
        CustomRule {
            id: "domain-wmc".into(),
            kind: Some(FitnessRuleKind::Metric),
            scope: Some(StringOrList::from(&["domain/**"][..])),
            max_wmc: Some(10),
            ..CustomRule::default()
        },
    ];

    let mut calls = 0usize;
    let findings = evaluate_metric_rules_with(&ctx, &rules, || {
        calls += 1;
        Ok(report.clone())
    })
    .unwrap();

    assert_eq!(calls, 1, "semantic analyzer must run lazily at most once");
    assert_eq!(findings.len(), 3, "{findings:?}");
    assert!(findings.iter().all(|f| f.nodes == ["domain/large.ts"]));
}

#[test]
fn missing_or_partial_analyzer_emits_one_grouped_unmeasured_finding_per_rule_and_language() {
    let root = fixture_root();
    // 7 TypeScript files in scope -> unmeasured finding must report count 7 and cap samples at 5.
    let nodes: Vec<Node> = (0..7)
        .map(|i| Node {
            id: NodeId(i),
            name: format!("domain/f{i}.ts"),
            kind: NodeKind::File,
            parent: None,
            lang: Some("ts".into()),
        })
        .collect();
    let graph = Graph {
        schema_version: 1,
        root: "/unmeasured".into(),
        nodes,
        edges: vec![],
        semantic: None,
        review_kpis: None,
    };
    let attrs = NodeAttributes::build(&graph, &[], None, None).unwrap();
    let module_metrics = BTreeMap::new();
    let paths = BTreeMap::new();
    let ctx = MetricEvalContext {
        root: &root,
        graph: &graph,
        attrs: &attrs,
        module_metrics: &module_metrics,
        source_paths: &paths,
        modules_depth: 1,
    };

    let unavailable = CodeMetricsReport {
        definition: "code-metrics/v1".into(),
        status: "unavailable".into(),
        classes: vec![],
        methods: vec![],
        diagnostics: vec![],
        analyzers: vec![CallAnalyzer {
            language: "typescript".into(),
            backend: "tsc".into(),
            status: "unavailable".into(),
            files: 7,
            version: None,
            project: None,
            diagnostics: vec!["typescript compiler not installed".into()],
        }],
        coverage: BTreeMap::new(),
        coverage_actions: vec![],
    };

    let rules = vec![
        CustomRule {
            id: "report-mode".into(),
            kind: Some(FitnessRuleKind::Metric),
            scope: Some(StringOrList::from(&["domain/**"][..])),
            max_lcom4: Some(2),
            on_unmeasured: Some(OnUnmeasured::Report),
            ..CustomRule::default()
        },
        CustomRule {
            id: "fail-mode".into(),
            kind: Some(FitnessRuleKind::Metric),
            scope: Some(StringOrList::from(&["domain/**"][..])),
            max_cbo: Some(10),
            on_unmeasured: Some(OnUnmeasured::Fail),
            ..CustomRule::default()
        },
        CustomRule {
            id: "empty-scope-metric".into(),
            kind: Some(FitnessRuleKind::Metric),
            scope: Some(StringOrList::from(&["missing/**"][..])),
            max_file_lines: Some(100),
            ..CustomRule::default()
        },
    ];

    let findings = evaluate_metric_rules_with(&ctx, &rules, || Ok(unavailable.clone())).unwrap();
    assert_eq!(findings.len(), 3, "{findings:?}");

    let fail_finding = findings
        .iter()
        .find(|f| f.id == "fitness-unmeasured:fail-mode:typescript")
        .expect("fail unmeasured finding");
    assert_eq!(fail_finding.severity, Severity::Error);
    assert_eq!(fail_finding.nodes.len(), 5, "capped at 5 sample files");
    assert!(
        fail_finding
            .message
            .as_deref()
            .unwrap()
            .contains("7 typescript file(s)")
    );
    assert!(
        fail_finding
            .message
            .as_deref()
            .unwrap()
            .contains("typescript compiler not installed")
    );

    let report_finding = findings
        .iter()
        .find(|f| f.id == "fitness-unmeasured:report-mode:typescript")
        .expect("report unmeasured finding");
    assert_eq!(report_finding.severity, Severity::Info);

    let empty = findings
        .iter()
        .find(|f| f.id == "fitness-empty-scope:empty-scope-metric")
        .expect("empty scope diagnostic");
    assert_eq!(empty.severity, Severity::Info);

    // Partial class metric (CountMetric.value == None) must ALSO emit unmeasured, never 0.
    let partial_report = CodeMetricsReport {
        definition: "code-metrics/v1".into(),
        status: "partial".into(),
        classes: vec![ClassMetrics {
            class_id: "ts:domain/f0.ts::Foo".into(),
            node: "domain/f0.ts".into(),
            file: "domain/f0.ts".into(),
            cbo: partial_count(),
            rfc: partial_count(),
            dit: partial_count(),
            noc: partial_count(),
            wmc: partial_count(),
            lcom4: None,
        }],
        methods: vec![],
        diagnostics: vec![],
        analyzers: vec![CallAnalyzer {
            language: "typescript".into(),
            backend: "tsc".into(),
            status: "ready".into(),
            files: 7,
            version: None,
            project: None,
            diagnostics: vec![],
        }],
        coverage: BTreeMap::new(),
        coverage_actions: vec![],
    };
    let partial_findings =
        evaluate_metric_rules_with(&ctx, std::slice::from_ref(&rules[1]), || {
            Ok(partial_report.clone())
        })
        .unwrap();
    assert_eq!(partial_findings.len(), 1);
    assert_eq!(
        partial_findings[0].id,
        "fitness-unmeasured:fail-mode:typescript"
    );
    assert_eq!(partial_findings[0].severity, Severity::Error);
}
