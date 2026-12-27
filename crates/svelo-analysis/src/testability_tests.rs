use std::collections::{BTreeMap, BTreeSet, HashSet};

use svelo_core::{
    Finding, FindingKind, Graph, GraphBuilder, NodeId, QualitySubAttribute, Ref, Report, Severity,
    Status, Summary,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::testability::{
    TestabilityFinding, TestabilityReport, analyze_testability,
    analyze_testability_with_inline_tests,
};

fn empty_report() -> Report {
    Report {
        schema_version: 1,
        summary: Summary {
            nodes: 0,
            edges: 0,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: None,
    }
}

fn cycle_finding(id: &str, nodes: &[&str]) -> Finding {
    Finding {
        kind: FindingKind::Cycle,
        id: id.to_string(),
        severity: Severity::Error,
        message: Some("dependency cycle".to_string()),
        evidence: Vec::new(),
        nodes: nodes.iter().map(|n| (*n).to_string()).collect(),
        edge_count: nodes.len() as u32,
        cycles_sampled: 1,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

fn build_graph(files: &[&str], edges: &[(&str, &str)]) -> Graph {
    let mut builder = GraphBuilder::new();
    let mut ids: BTreeMap<&str, NodeId> = BTreeMap::new();
    for &file in files {
        let id = if let Some(prefix) = file.strip_suffix("/*") {
            builder.ensure_pseudo(prefix)
        } else {
            builder.ensure_path(file, Some("rust"))
        };
        ids.insert(file, id);
    }
    for (idx, &(from, to)) in edges.iter().enumerate() {
        let from_id = ids[from];
        let to_id = ids[to];
        let reference = Ref {
            file: from.to_string(),
            line: (idx + 1) as u32,
            raw: format!("use {to};"),
        };
        builder
            .edge(from_id, to_id, reference)
            .expect("valid test edge");
    }
    builder.build("/project".to_string())
}

fn assert_valid_finding(finding: &TestabilityFinding, expected_rule: &str) {
    assert_eq!(finding.rule, expected_rule, "rule mismatch: {finding:?}");
    assert_eq!(
        finding.id,
        format!("{expected_rule}:{}", finding.node),
        "id format mismatch: {finding:?}"
    );
    assert_eq!(finding.severity, Severity::Warning, "{finding:?}");
    assert_eq!(
        finding.sub_attribute,
        QualitySubAttribute::Testability,
        "{finding:?}"
    );
    assert!(!finding.message.is_empty(), "empty message: {finding:?}");
    assert!(
        finding.fingerprint.len() >= 16
            && finding.fingerprint.chars().all(|c| c.is_ascii_hexdigit()),
        "fingerprint must be a stable hex digest: {finding:?}"
    );
}

#[test]
fn empty_graph_returns_zero_findings_zero_kpis_and_limitation_note() {
    let _: fn(&Graph, &Report) -> TestabilityReport = analyze_testability;
    let graph = build_graph(&[], &[]);
    let report = empty_report();

    let result = analyze_testability(&graph, &report);
    assert!(result.findings.is_empty(), "{result:?}");
    assert_eq!(result.production_modules, 0);
    assert_eq!(result.modules_with_tests, 0);
    assert_eq!(result.untested_high_fan_in, 0);
    assert_eq!(result.high_concrete_fan_out, 0);

    let note = result.limitation.to_ascii_lowercase();
    assert!(
        note.contains("static") && note.contains("coverage"),
        "expected explicit static-vs-coverage limitation note, got: {:?}",
        result.limitation
    );
    assert!(serde_json::to_string(&result).is_ok());
}

#[test]
fn flags_untested_module_at_fan_in_threshold_and_ignores_below_threshold() {
    let files = [
        "src/core/hot.rs",
        "src/core/warm.rs",
        "src/app/c0.rs",
        "src/app/c1.rs",
        "src/app/c2.rs",
        "src/app/c3.rs",
    ];
    let edges = [
        ("src/app/c0.rs", "src/core/hot.rs"),
        ("src/app/c1.rs", "src/core/hot.rs"),
        ("src/app/c2.rs", "src/core/hot.rs"),
        ("src/app/c3.rs", "src/core/hot.rs"),
        ("src/app/c0.rs", "src/core/warm.rs"),
        ("src/app/c1.rs", "src/core/warm.rs"),
        ("src/app/c2.rs", "src/core/warm.rs"),
    ];
    let graph = build_graph(&files, &edges);
    let result = analyze_testability(&graph, &empty_report());

    assert_eq!(result.findings.len(), 1, "{result:?}");
    assert_valid_finding(&result.findings[0], "testability-untested-module");
    assert_eq!(result.findings[0].node, "src/core/hot.rs");
    assert_eq!(result.production_modules, 6);
    assert_eq!(result.modules_with_tests, 0);
    assert_eq!(result.untested_high_fan_in, 1);
    assert_eq!(result.high_concrete_fan_out, 0);
}

#[test]
fn flags_untested_module_in_cycle_even_with_low_fan_in() {
    let files = [
        "src/billing/cycle_a.rs",
        "src/billing/cycle_b.rs",
        "src/billing/cycle_b_tests.rs",
        "src/billing/isolated.rs",
    ];
    let edges = [
        ("src/billing/cycle_a.rs", "src/billing/cycle_b.rs"),
        ("src/billing/cycle_b.rs", "src/billing/cycle_a.rs"),
    ];
    let graph = build_graph(&files, &edges);
    let mut report = empty_report();
    report.findings.push(cycle_finding(
        "scc-1",
        &["src/billing/cycle_a.rs", "src/billing/cycle_b.rs"],
    ));

    let result = analyze_testability(&graph, &report);
    assert_eq!(result.findings.len(), 1, "{result:?}");
    assert_valid_finding(&result.findings[0], "testability-untested-module");
    assert_eq!(result.findings[0].node, "src/billing/cycle_a.rs");
    assert_eq!(result.production_modules, 3);
    assert_eq!(result.modules_with_tests, 1);
}

#[test]
fn flags_high_concrete_fan_out_at_twelve_and_ignores_eleven() {
    let files = [
        "src/app/orchestrator.rs",
        "src/app/facade.rs",
        "src/dep/d0.rs",
        "src/dep/d1.rs",
        "src/dep/d2.rs",
        "src/dep/d3.rs",
        "src/dep/d4.rs",
        "src/dep/d5.rs",
        "src/dep/d6.rs",
        "src/dep/d7.rs",
        "ext/pkg0/*",
        "ext/pkg1/*",
        "ext/pkg2/*",
        "ext/pkg3/*",
    ];
    let mut edges = Vec::new();
    for dep in &files[2..] {
        edges.push(("src/app/orchestrator.rs", *dep));
    }
    for dep in &files[2..13] {
        edges.push(("src/app/facade.rs", *dep));
    }

    let graph = build_graph(&files, &edges);
    let result = analyze_testability(&graph, &empty_report());

    assert_eq!(result.findings.len(), 1, "{result:?}");
    assert_valid_finding(&result.findings[0], "testability-high-concrete-fan-out");
    assert_eq!(result.findings[0].node, "src/app/orchestrator.rs");
    assert_eq!(result.high_concrete_fan_out, 1);
    assert_eq!(result.untested_high_fan_in, 0);
}

#[test]
fn recognizes_standard_test_conventions_across_languages() {
    let tested_modules = [
        "src/orders/pricing.rs",
        "src/orders/tax.go",
        "src/web/cart.ts",
        "src/web/checkout.ts",
        "src/ui/button.tsx",
        "src/parser/lexer.rs",
        "src/main/java/com/acme/OrderService.java",
    ];
    let test_files = [
        "src/orders/pricing_tests.rs",
        "src/orders/tax_test.go",
        "src/web/cart.spec.ts",
        "src/web/checkout.test.ts",
        "src/ui/__tests__/button.test.tsx",
        "tests/lexer.rs",
        "src/test/java/com/acme/OrderServiceTest.java",
    ];
    let callers = [
        "src/callers/c0.rs",
        "src/callers/c1.rs",
        "src/callers/c2.rs",
        "src/callers/c3.rs",
    ];

    let mut files = Vec::new();
    files.extend_from_slice(&tested_modules);
    files.extend_from_slice(&test_files);
    files.extend_from_slice(&callers);

    let mut edges = Vec::new();
    for &target in &tested_modules {
        for &caller in &callers {
            edges.push((caller, target));
        }
    }

    let graph = build_graph(&files, &edges);
    let result = analyze_testability(&graph, &empty_report());

    assert!(result.findings.is_empty(), "{result:?}");
    assert_eq!(result.production_modules, 11);
    assert_eq!(result.modules_with_tests, 7);
    assert_eq!(result.untested_high_fan_in, 0);
    assert_eq!(result.high_concrete_fan_out, 0);
}

#[test]
fn excludes_test_and_fixture_modules_from_production_findings_and_counts() {
    let leaves: Vec<String> = (0..14).map(|i| format!("src/leaf/l{i:02}.rs")).collect();
    let test_callers = [
        "tests/suite_0.rs",
        "tests/suite_1.rs",
        "tests/suite_2.rs",
        "tests/suite_3.rs",
        "tests/suite_4.rs",
    ];
    let support = [
        "tests/shared_helper.rs",
        "fixtures/mock_repo.rs",
        "src/orders/pricing_tests.rs",
    ];

    let mut files: Vec<&str> = leaves.iter().map(String::as_str).collect();
    files.extend_from_slice(&test_callers);
    files.extend_from_slice(&support);

    let mut edges: Vec<(&str, &str)> = Vec::new();
    for leaf in &leaves {
        edges.push(("tests/shared_helper.rs", leaf.as_str()));
    }
    for leaf in leaves.iter().take(12) {
        edges.push(("src/orders/pricing_tests.rs", leaf.as_str()));
    }
    for &caller in &test_callers {
        for &target in &support {
            edges.push((caller, target));
        }
    }

    let graph = build_graph(&files, &edges);
    let result = analyze_testability(&graph, &empty_report());

    assert!(result.findings.is_empty(), "{result:?}");
    assert_eq!(result.production_modules, 14);
    assert_eq!(result.untested_high_fan_in, 0);
    assert_eq!(result.high_concrete_fan_out, 0);
}

#[test]
fn lookalike_names_containing_test_are_not_treated_as_test_files() {
    let lookalikes = [
        "src/security/attestation.rs",
        "src/game/contest.rs",
        "src/release/latest.rs",
        "src/game/con.rs",
    ];
    let callers = [
        "src/app/c0.rs",
        "src/app/c1.rs",
        "src/app/c2.rs",
        "src/app/c3.rs",
    ];

    let mut files = Vec::new();
    files.extend_from_slice(&lookalikes);
    files.extend_from_slice(&callers);

    let mut edges = Vec::new();
    for &target in &lookalikes {
        for &caller in &callers {
            edges.push((caller, target));
        }
    }

    let graph = build_graph(&files, &edges);
    let result = analyze_testability(&graph, &empty_report());

    let flagged: BTreeSet<&str> = result.findings.iter().map(|f| f.node.as_str()).collect();
    let expected: BTreeSet<&str> = lookalikes.into_iter().collect();
    assert_eq!(flagged, expected, "{result:?}");
    for finding in &result.findings {
        assert_valid_finding(finding, "testability-untested-module");
    }
    assert_eq!(result.production_modules, 8);
    assert_eq!(result.modules_with_tests, 0);
    assert_eq!(result.untested_high_fan_in, 4);
}

#[test]
fn aggregates_kpis_deterministically_with_sorted_ids_and_stable_fingerprints() {
    let deps: Vec<String> = (0..12).map(|i| format!("src/dep/d{i:02}.rs")).collect();
    let mut files = vec![
        "src/z/untested_z.rs",
        "src/b/untested_b.rs",
        "src/a/covered.rs",
        "src/a/covered_tests.rs",
        "src/m/wide.rs",
        "src/app/c0.rs",
        "src/app/c1.rs",
        "src/app/c2.rs",
        "src/app/c3.rs",
    ];
    files.extend(deps.iter().map(String::as_str));

    let mut edges: Vec<(&str, &str)> = Vec::new();
    for target in [
        "src/z/untested_z.rs",
        "src/b/untested_b.rs",
        "src/a/covered.rs",
    ] {
        for caller in [
            "src/app/c0.rs",
            "src/app/c1.rs",
            "src/app/c2.rs",
            "src/app/c3.rs",
        ] {
            edges.push((caller, target));
        }
    }
    for dep in &deps {
        edges.push(("src/m/wide.rs", dep.as_str()));
    }

    let graph = build_graph(&files, &edges);
    let mut reversed_graph = graph.clone();
    reversed_graph.edges.reverse();

    let first = analyze_testability(&graph, &empty_report());
    let second = analyze_testability(&reversed_graph, &empty_report());
    assert_eq!(first, second, "analysis must be deterministic");

    assert_eq!(first.production_modules, 20);
    assert_eq!(first.modules_with_tests, 1);
    assert_eq!(first.untested_high_fan_in, 2);
    assert_eq!(first.high_concrete_fan_out, 1);
    assert_eq!(first.findings.len(), 3, "{first:?}");
    assert!(
        first.findings.windows(2).all(|w| w[0].id < w[1].id),
        "findings must be strictly sorted by id: {:?}",
        first.findings
    );
    let fingerprints: BTreeSet<&str> = first
        .findings
        .iter()
        .map(|f| f.fingerprint.as_str())
        .collect();
    assert_eq!(fingerprints.len(), first.findings.len());
}

fn build_scaling_fixture(groups: usize) -> (Graph, Report) {
    let mut builder = GraphBuilder::new();
    let mut report = empty_report();
    let mut ref_line = 1u32;

    for g in 0..groups {
        let untested = builder.ensure_path(&format!("src/g{g:04}/hub.rs"), Some("rust"));
        let covered = builder.ensure_path(&format!("src/g{g:04}/tested.rs"), Some("rust"));
        builder.ensure_path(&format!("src/g{g:04}/tested_tests.rs"), Some("rust"));
        let wide = builder.ensure_path(&format!("src/g{g:04}/wide.rs"), Some("rust"));

        for d in 0..12 {
            let dep = builder.ensure_path(&format!("src/g{g:04}/dep_{d:02}.rs"), Some("rust"));
            let r = Ref {
                file: format!("src/g{g:04}/wide.rs"),
                line: ref_line,
                raw: format!("use dep_{d:02};"),
            };
            ref_line += 1;
            builder.edge(wide, dep, r).expect("wide edge");
            if d < 4 {
                let r_u = Ref {
                    file: format!("src/g{g:04}/dep_{d:02}.rs"),
                    line: ref_line,
                    raw: "use hub;".to_string(),
                };
                ref_line += 1;
                builder.edge(dep, untested, r_u).expect("fan-in edge");
                let r_c = Ref {
                    file: format!("src/g{g:04}/dep_{d:02}.rs"),
                    line: ref_line,
                    raw: "use tested;".to_string(),
                };
                ref_line += 1;
                builder.edge(dep, covered, r_c).expect("fan-in edge");
            }
        }
        report.findings.push(cycle_finding(
            &format!("scc-{g:04}"),
            &[&format!("src/g{g:04}/hub.rs")],
        ));
    }

    (builder.build("/project".to_string()), report)
}

#[test]
fn scales_linearly_with_graph_size() {
    let (small_graph, small_report) = build_scaling_fixture(25);
    let (large_graph, large_report) = build_scaling_fixture(100);

    let (small, large) = fastest_pair(
        3,
        || {
            let r = analyze_testability(&small_graph, &small_report);
            assert_eq!(r.untested_high_fan_in, 25);
            assert_eq!(r.high_concrete_fan_out, 25);
        },
        || {
            let r = analyze_testability(&large_graph, &large_report);
            assert_eq!(r.untested_high_fan_in, 100);
            assert_eq!(r.high_concrete_fan_out, 100);
        },
    );

    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    let ratio = large / small;
    assert!(
        ratio < 10.0,
        "4x graph size should scale linearly, got ratio={ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}

#[test]
fn inline_tested_modules_and_rust_facades_are_not_false_positives() {
    let mut files: Vec<String> = vec![
        "src/core/engine.rs".into(),
        "src/core/lib.rs".into(),
        "src/core/sub/mod.rs".into(),
        "src/core/god.rs".into(),
    ];
    let mut edges: Vec<(String, String)> = Vec::new();
    for i in 0..13 {
        let dep = format!("src/deps/d_{i:02}.rs");
        files.push(dep.clone());
        edges.push(("src/core/lib.rs".into(), dep.clone()));
        edges.push(("src/core/sub/mod.rs".into(), dep.clone()));
        edges.push(("src/core/god.rs".into(), dep.clone()));
        if i < 4 {
            edges.push((dep, "src/core/engine.rs".into()));
        }
    }
    let file_refs: Vec<&str> = files.iter().map(String::as_str).collect();
    let edge_refs: Vec<(&str, &str)> = edges
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let graph = build_graph(&file_refs, &edge_refs);
    let report = empty_report();
    let inline_tested = HashSet::from(["src/core/engine.rs".to_string()]);

    let result = analyze_testability_with_inline_tests(&graph, &report, &inline_tested);
    assert_eq!(result.modules_with_tests, 1);
    assert_eq!(result.untested_high_fan_in, 0);
    assert_eq!(result.high_concrete_fan_out, 1);
    assert_eq!(result.findings.len(), 1, "{:?}", result.findings);
    assert_eq!(result.findings[0].node, "src/core/god.rs");
    assert_valid_finding(&result.findings[0], "testability-high-concrete-fan-out");
}
