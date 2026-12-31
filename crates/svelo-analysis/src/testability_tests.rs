use std::collections::{BTreeMap, BTreeSet, HashSet};

use svelo_core::{
    Finding, FindingKind, Graph, GraphBuilder, NodeId, QualitySubAttribute, Ref, Report, Severity,
    Status, Summary,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::testability::{
    FanOutBucket, HIGH_CONCRETE_FAN_OUT_THRESHOLD, HIGH_FAN_IN_THRESHOLD,
    RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE, TestabilityFinding, TestabilityHints,
    TestabilityReport, analyze_testability, analyze_testability_with_hints,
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

#[test]
fn excludes_test_and_fixture_targets_from_production_fan_out() {
    let mut files = vec![
        "src/app/service.rs",
        "src/app/over_coupled.rs",
        "src/app/service_tests.rs",
        "tests/integration.rs",
        "fixtures/mock.rs",
        "src/app/test_helpers.rs",
        "ext/pkg0/*",
        "ext/pkg1/*",
    ];
    let prod_deps: Vec<String> = (0..10).map(|i| format!("src/dep/d{i:02}.rs")).collect();
    files.extend(prod_deps.iter().map(String::as_str));

    let mut edges: Vec<(&str, &str)> = Vec::new();
    // service.rs: 9 internal + 2 external = 11 production/external (< 12),
    // plus 4 test/fixture targets that must not push fan_out >= 12.
    for dep in prod_deps.iter().take(9) {
        edges.push(("src/app/service.rs", dep.as_str()));
    }
    for extra in [
        "ext/pkg0/*",
        "ext/pkg1/*",
        "src/app/service_tests.rs",
        "tests/integration.rs",
        "fixtures/mock.rs",
        "src/app/test_helpers.rs",
    ] {
        edges.push(("src/app/service.rs", extra));
    }
    // over_coupled.rs: 10 internal + 2 external = 12 (>= 12), plus 2 test/fixture targets.
    for dep in &prod_deps {
        edges.push(("src/app/over_coupled.rs", dep.as_str()));
    }
    for extra in [
        "ext/pkg0/*",
        "ext/pkg1/*",
        "src/app/service_tests.rs",
        "fixtures/mock.rs",
    ] {
        edges.push(("src/app/over_coupled.rs", extra));
    }

    let graph = build_graph(&files, &edges);
    let result = analyze_testability(&graph, &empty_report());

    assert_eq!(result.high_concrete_fan_out, 1, "{result:?}");
    assert_eq!(result.findings.len(), 1, "{result:?}");
    assert_valid_finding(&result.findings[0], "testability-high-concrete-fan-out");
    assert_eq!(result.findings[0].node, "src/app/over_coupled.rs");
    assert!(
        result.findings[0]
            .message
            .contains("12 concrete outgoing dependencies"),
        "test/fixture targets must be excluded from fan_out count: {}",
        result.findings[0].message
    );
}

#[test]
fn exempts_rust_main_and_parent_module_hubs_but_flags_overcoupled_parents_and_lookalikes() {
    let mut files: Vec<String> = [
        "crates/app/src/main.rs",
        "src/cli/dispatch.rs",
        "src/cli/dispatch/sub/leaf.rs",
        "src/cli/god_parent.rs",
        "src/cli/god_parent/child_0.rs",
        "src/cli/god_parent/child_1.rs",
        "src/cli/foo.rs",
        "src/main.py",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let mut edges: Vec<(String, String)> = [
        ("src/cli/dispatch.rs", "src/cli/dispatch/sub/leaf.rs"),
        ("src/cli/god_parent.rs", "src/cli/god_parent/child_0.rs"),
        ("src/cli/god_parent.rs", "src/cli/god_parent/child_1.rs"),
    ]
    .into_iter()
    .map(|(a, b)| (a.into(), b.into()))
    .collect();
    for i in 0..14 {
        let shared = format!("src/shared/s{i:02}.rs");
        files.push(shared.clone());
        edges.push(("crates/app/src/main.rs".into(), shared.clone()));
        if i < 3 {
            edges.push(("src/cli/dispatch.rs".into(), shared.clone()));
        }
        if i < 12 {
            let child = format!("src/cli/dispatch/c{i:02}.rs");
            let look = format!("src/cli/foobar/m{i:02}.rs");
            files.extend([child.clone(), look.clone()]);
            edges.push(("src/cli/dispatch.rs".into(), child));
            edges.push(("src/cli/god_parent.rs".into(), shared.clone()));
            edges.push(("src/cli/foo.rs".into(), look));
            edges.push(("src/main.py".into(), shared));
        }
    }
    let fref: Vec<&str> = files.iter().map(String::as_str).collect();
    let eref: Vec<(&str, &str)> = edges
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let res = analyze_testability(&build_graph(&fref, &eref), &empty_report());
    let flagged: BTreeSet<&str> = res
        .findings
        .iter()
        .filter(|f| f.rule == "testability-high-concrete-fan-out")
        .map(|f| f.node.as_str())
        .collect();
    assert_eq!(
        flagged,
        BTreeSet::from(["src/cli/foo.rs", "src/cli/god_parent.rs", "src/main.py"]),
        "{res:?}"
    );
    assert_eq!(res.high_concrete_fan_out, 3, "{res:?}");
}

#[test]
fn classifies_test_helper_stems_dirs_standalone_and_keeps_production_lookalikes() {
    let non_prod = [
        "src/h/test_helper.rs",
        "src/h/test_helpers.rs",
        "src/h/tests_helper.rs",
        "src/h/tests_helpers.rs",
        "src/h/spec_helper.rb",
        "src/h/spec_helpers.rb",
        "src/h/test_support.rs",
        "src/h/test_util.rs",
        "src/h/test_utils.rs",
        "src/h/conftest.py",
        "src/py/test_helper.py",
        "src/test_support/clock.rs",
        "src/test-support/clock.rs",
        "svelo-test-support/src/test_clock.rs",
        "src/test_utils/builders.rs",
        "src/test-utils/builders.rs",
        "src/test_helpers/stubs.rs",
        "src/testhelpers/stubs.rs",
        "src/s1/test.rs",
        "src/s2/tests.rs",
        "src/s3/spec.ts",
        "src/s4/specs.rb",
    ];
    let prod_lookalikes = [
        "svelo-engine/src/test_coverage.rs",
        "svelo-engine/src/test_evidence.rs",
        "svelo-mcp/src/test_coverage_tools.rs",
        "src/test_coverage/parser.rs",
        "src/py/helper.py",
    ];
    let callers = [
        "src/app/c0.rs",
        "src/app/c1.rs",
        "src/app/c2.rs",
        "src/app/c3.rs",
    ];
    let mut files = Vec::new();
    files.extend_from_slice(&non_prod);
    files.extend_from_slice(&prod_lookalikes);
    files.extend_from_slice(&callers);
    let mut edges = Vec::new();
    for &target in non_prod.iter().chain(prod_lookalikes.iter()) {
        for &caller in &callers {
            edges.push((caller, target));
        }
    }
    let result = analyze_testability(&build_graph(&files, &edges), &empty_report());
    let flagged: BTreeSet<&str> = result.findings.iter().map(|f| f.node.as_str()).collect();
    let expected: BTreeSet<&str> = prod_lookalikes.into_iter().collect();
    assert_eq!(flagged, expected, "{result:?}");
    assert_eq!(
        result.production_modules,
        callers.len() + expected.len(),
        "{result:?}"
    );
    assert_eq!(result.untested_high_fan_in, expected.len(), "{result:?}");
}

#[test]
fn recognizes_split_sibling_test_files_without_matching_lookalikes() {
    let covered = [
        "src/parser/decl.rs",
        "src/parser/plan.rs",
        "src/engine/plan_validation.rs",
    ];
    let split_tests = [
        "src/parser/decl_rules_tests.rs",
        "src/parser/plan_merge_test.rs",
        "src/engine/plan_validation_layer_edge_tests.rs",
    ];
    let uncovered_lookalikes = [
        "src/parser/de.rs",
        "src/parser/decl_other.rs",
        "src/parser/rules.rs",
        "src/other/decl.rs",
        "src/parser/untested.rs",
    ];
    let prod_sibling = ["src/parser/untested_extra.rs"];
    let callers = [
        "src/app/c0.rs",
        "src/app/c1.rs",
        "src/app/c2.rs",
        "src/app/c3.rs",
    ];
    let mut files = Vec::new();
    files.extend_from_slice(&covered);
    files.extend_from_slice(&split_tests);
    files.extend_from_slice(&uncovered_lookalikes);
    files.extend_from_slice(&prod_sibling);
    files.extend_from_slice(&callers);
    let mut edges = Vec::new();
    for &target in covered.iter().chain(uncovered_lookalikes.iter()) {
        for &caller in &callers {
            edges.push((caller, target));
        }
    }
    let result = analyze_testability(&build_graph(&files, &edges), &empty_report());
    let flagged: BTreeSet<&str> = result.findings.iter().map(|f| f.node.as_str()).collect();
    let expected: BTreeSet<&str> = uncovered_lookalikes.into_iter().collect();
    assert_eq!(flagged, expected, "{result:?}");
    assert_eq!(result.modules_with_tests, covered.len(), "{result:?}");
    assert_eq!(result.untested_high_fan_in, expected.len(), "{result:?}");
}

#[test]
fn split_siblings_and_parent_hubs_scale_linearly() {
    let make = |groups: usize| {
        let (mut files, mut edges) = (Vec::new(), Vec::new());
        for g in 0..groups {
            let hub = format!("src/g{g:04}/hub.rs");
            let decl = format!("src/g{g:04}/decl.rs");
            let helper = format!("src/g{g:04}/test_helpers.rs");
            files.extend([hub.clone(), decl.clone(), helper.clone()]);
            files.push(format!("src/g{g:04}/decl_rules_tests.rs"));
            edges.push((hub.clone(), helper));
            for c in 0..14 {
                let child = format!("src/g{g:04}/hub/c{c:02}.rs");
                files.push(child.clone());
                edges.push((hub.clone(), child.clone()));
                if c < 4 {
                    edges.push((child, decl.clone()));
                }
            }
        }
        let f: Vec<&str> = files.iter().map(String::as_str).collect();
        let e: Vec<(&str, &str)> = edges
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        build_graph(&f, &e)
    };
    let (sg, lg, rep) = (make(30), make(120), empty_report());
    let chk = analyze_testability(&sg, &rep);
    assert_eq!(
        (
            chk.untested_high_fan_in,
            chk.high_concrete_fan_out,
            chk.modules_with_tests
        ),
        (0, 0, 30)
    );
    let run = |g: &Graph| {
        for _ in 0..3 {
            std::hint::black_box(analyze_testability(g, &rep).modules_with_tests);
        }
    };
    let (small, large) = fastest_pair(3, || run(&sg), || run(&lg));
    assert!(small >= MIN_SMALL_SECS, "small={small}s");
    assert!(large / small < 10.0, "ratio={:.2}", large / small);
}

// SPEC: R4
#[test]
fn nested_src_tests_dir_covers_sibling_modules_without_matching_other_dirs() {
    let covered = [
        "svelo-desktop/src/config_editor/save.rs",
        "svelo-desktop/src/config_editor/edit.rs",
        "svelo-desktop/src/ui/forms/field.rs",
    ];
    let uncovered = [
        "svelo-desktop/src/config_editor/untested.rs",
        "svelo-desktop/src/other_dir/save.rs",
        "other-crate/src/config_editor/save.rs",
    ];
    let callers = [
        "svelo-desktop/src/app/c0.rs",
        "svelo-desktop/src/app/c1.rs",
        "svelo-desktop/src/app/c2.rs",
        "svelo-desktop/src/app/c3.rs",
    ];
    let mut files = vec!["svelo-desktop/src/ui/forms/tests/field.rs"];
    files.extend_from_slice(&covered);
    files.extend_from_slice(&uncovered);
    files.extend_from_slice(&callers);

    let mut edges = Vec::new();
    for &target in covered.iter().chain(uncovered.iter()) {
        for &caller in &callers {
            edges.push((caller, target));
        }
    }

    let hints = TestabilityHints {
        extra_test_files: vec![
            "svelo-desktop/src/config_editor/tests/save.rs".into(),
            "svelo-desktop/src/config_editor/tests/edit_tests.rs".into(),
        ],
        ..TestabilityHints::default()
    };

    let result =
        analyze_testability_with_hints(&build_graph(&files, &edges), &empty_report(), &hints);
    let flagged: BTreeSet<&str> = result.findings.iter().map(|f| f.node.as_str()).collect();
    let expected: BTreeSet<&str> = uncovered.into_iter().collect();

    assert_eq!(result.production_modules, 10, "{result:?}");
    assert_eq!(result.modules_with_tests, 3, "{result:?}");
    assert_eq!(result.untested_high_fan_in, 3, "{result:?}");
    assert_eq!(flagged, expected, "{result:?}");
}

// SPEC: R4
#[test]
fn rust_lib_rs_facade_stays_in_production_modules_without_untested_finding() {
    let exempt_facades = ["crates/core/src/lib.rs", "crates/cycle/src/lib.rs"];
    let flagged_targets = [
        "crates/core/src/my_lib.rs",
        "crates/core/src/lib.py",
        "crates/core/src/sub/mod.rs",
        "crates/core/src/logic.rs",
    ];
    let callers = [
        "crates/app/src/c0.rs",
        "crates/app/src/c1.rs",
        "crates/app/src/c2.rs",
        "crates/app/src/c3.rs",
    ];
    let mut files = Vec::new();
    files.extend_from_slice(&exempt_facades);
    files.extend_from_slice(&flagged_targets);
    files.extend_from_slice(&callers);

    let mut edges = vec![("crates/cycle/src/lib.rs", "crates/core/src/logic.rs")];
    for &target in ["crates/core/src/lib.rs"]
        .iter()
        .chain(flagged_targets.iter())
    {
        for &caller in &callers {
            edges.push((caller, target));
        }
    }

    let mut report = empty_report();
    report.findings.push(cycle_finding(
        "scc-lib",
        &["crates/cycle/src/lib.rs", "crates/core/src/logic.rs"],
    ));

    let result = analyze_testability(&build_graph(&files, &edges), &report);
    let flagged: BTreeSet<&str> = result.findings.iter().map(|f| f.node.as_str()).collect();
    let expected: BTreeSet<&str> = flagged_targets.into_iter().collect();

    assert_eq!(result.production_modules, 10, "{result:?}");
    assert_eq!(result.modules_with_tests, 0, "{result:?}");
    assert_eq!(result.untested_high_fan_in, 4, "{result:?}");
    assert_eq!(flagged, expected, "{result:?}");
}

// SPEC: R6
#[test]
fn fan_out_buckets_cover_empty_graph_exact_boundaries_facades_and_invariants() {
    let expected_zero = vec![
        FanOutBucket {
            label: "0-3".into(),
            min: 0,
            max: Some(3),
            count: 0,
            exceeds_threshold: false,
        },
        FanOutBucket {
            label: "4-7".into(),
            min: 4,
            max: Some(7),
            count: 0,
            exceeds_threshold: false,
        },
        FanOutBucket {
            label: "8-11".into(),
            min: 8,
            max: Some(11),
            count: 0,
            exceeds_threshold: false,
        },
        FanOutBucket {
            label: "12-15".into(),
            min: 12,
            max: Some(15),
            count: 0,
            exceeds_threshold: true,
        },
        FanOutBucket {
            label: "16+".into(),
            min: 16,
            max: None,
            count: 0,
            exceeds_threshold: true,
        },
    ];
    let empty = analyze_testability(&build_graph(&[], &[]), &empty_report());
    assert_eq!(empty.production_modules, 0);
    assert_eq!(empty.fan_out_buckets, expected_zero);

    let boundary_fan_outs = [0usize, 3, 4, 7, 8, 11, 12, 15, 16, 40];
    let mut files: Vec<String> = (0..40).map(|i| format!("ext/pkg{i:02}/*")).collect();
    files.extend([
        "src/core/lib.rs".into(),
        "tests/suite.rs".into(),
        "fixtures/mock.rs".into(),
    ]);
    let mut edges: Vec<(String, String)> = Vec::new();
    for fan_out in boundary_fan_outs {
        let name = format!("src/mod/m_{fan_out:02}.rs");
        files.push(name.clone());
        for d in 0..fan_out {
            edges.push((name.clone(), format!("ext/pkg{d:02}/*")));
        }
    }
    // Duplicate edge must not inflate fan-out 3 into bucket 4-7; facade counts as 0.
    edges.push(("src/mod/m_03.rs".into(), "ext/pkg00/*".into()));
    for d in 0..14 {
        edges.push(("src/core/lib.rs".into(), format!("ext/pkg{d:02}/*")));
    }
    for d in 0..20 {
        edges.push(("tests/suite.rs".into(), format!("ext/pkg{d:02}/*")));
        edges.push(("fixtures/mock.rs".into(), format!("ext/pkg{d:02}/*")));
    }
    let fref: Vec<&str> = files.iter().map(String::as_str).collect();
    let eref: Vec<(&str, &str)> = edges
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let graph = build_graph(&fref, &eref);
    let mut reversed = graph.clone();
    reversed.edges.reverse();

    let res = analyze_testability(&graph, &empty_report());
    assert_eq!(
        res.fan_out_buckets,
        analyze_testability(&reversed, &empty_report()).fan_out_buckets
    );
    let counts: Vec<(&str, usize, Option<usize>, usize, bool)> = res
        .fan_out_buckets
        .iter()
        .map(|b| (b.label.as_str(), b.min, b.max, b.count, b.exceeds_threshold))
        .collect();
    assert_eq!(
        counts,
        vec![
            ("0-3", 0, Some(3), 3, false),
            ("4-7", 4, Some(7), 2, false),
            ("8-11", 8, Some(11), 2, false),
            ("12-15", 12, Some(15), 2, true),
            ("16+", 16, None, 2, true),
        ]
    );
    let total: usize = res.fan_out_buckets.iter().map(|b| b.count).sum();
    let above: usize = res
        .fan_out_buckets
        .iter()
        .filter(|b| b.exceeds_threshold)
        .map(|b| b.count)
        .sum();
    assert_eq!(total, res.production_modules);
    assert_eq!(res.production_modules, 11);
    assert_eq!(above, res.high_concrete_fan_out);
    assert_eq!(res.high_concrete_fan_out, 4);
}

// SPEC: R6
#[test]
fn findings_populate_metric_value_and_metric_threshold_for_both_rules() {
    let mut files: Vec<String> = (0..40).map(|i| format!("ext/dep{i:02}/*")).collect();
    let callers: Vec<String> = (0..6).map(|i| format!("src/callers/c{i}.rs")).collect();
    files.extend(callers.iter().cloned());
    files.extend([
        "src/app/coupled_12.rs".into(),
        "src/app/coupled_15.rs".into(),
        "src/app/coupled_40.rs".into(),
        "src/core/hot_4.rs".into(),
        "src/core/hot_6.rs".into(),
        "src/cycle/low_fi.rs".into(),
        "src/cycle/peer.rs".into(),
        "src/cycle/peer_tests.rs".into(),
        "src/both/dual.rs".into(),
    ]);
    let mut edges: Vec<(String, String)> = Vec::new();
    for (node, n) in [
        ("src/app/coupled_12.rs", 12usize),
        ("src/app/coupled_15.rs", 15),
        ("src/app/coupled_40.rs", 40),
        ("src/both/dual.rs", 13),
    ] {
        for d in 0..n {
            edges.push((node.into(), format!("ext/dep{d:02}/*")));
        }
    }
    for (target, n) in [
        ("src/core/hot_4.rs", 4usize),
        ("src/core/hot_6.rs", 6),
        ("src/both/dual.rs", 5),
    ] {
        for caller in callers.iter().take(n) {
            edges.push((caller.clone(), target.into()));
        }
    }
    edges.push(("src/cycle/low_fi.rs".into(), "src/cycle/peer.rs".into()));
    edges.push(("src/cycle/peer.rs".into(), "src/cycle/low_fi.rs".into()));

    let fref: Vec<&str> = files.iter().map(String::as_str).collect();
    let eref: Vec<(&str, &str)> = edges
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let mut report = empty_report();
    report.findings.push(cycle_finding(
        "scc-low",
        &["src/cycle/low_fi.rs", "src/cycle/peer.rs"],
    ));
    let res = analyze_testability(&build_graph(&fref, &eref), &report);

    let find = |rule: &str, node: &str| -> &TestabilityFinding {
        res.findings
            .iter()
            .find(|f| f.rule == rule && f.node == node)
            .unwrap_or_else(|| panic!("missing {rule} for {node}: {:?}", res.findings))
    };
    for (node, expected) in [
        ("src/app/coupled_12.rs", 12usize),
        ("src/app/coupled_15.rs", 15),
        ("src/app/coupled_40.rs", 40),
        ("src/both/dual.rs", 13),
    ] {
        let f = find(RULE_HIGH_CONCRETE_FAN_OUT, node);
        assert_eq!(f.metric_value, Some(expected), "{f:?}");
        assert_eq!(
            f.metric_threshold,
            Some(HIGH_CONCRETE_FAN_OUT_THRESHOLD),
            "{f:?}"
        );
    }
    for (node, expected) in [
        ("src/core/hot_4.rs", 4usize),
        ("src/core/hot_6.rs", 6),
        ("src/cycle/low_fi.rs", 1),
        ("src/both/dual.rs", 5),
    ] {
        let f = find(RULE_UNTESTED_MODULE, node);
        assert_eq!(f.metric_value, Some(expected), "{f:?}");
        assert_eq!(f.metric_threshold, Some(HIGH_FAN_IN_THRESHOLD), "{f:?}");
    }
}

// SPEC: R6
#[test]
fn legacy_testability_json_without_buckets_or_metrics_deserializes_cleanly() {
    let legacy = r#"{
        "production_modules": 10,
        "modules_with_tests": 6,
        "untested_high_fan_in": 1,
        "high_concrete_fan_out": 0,
        "limitation": "Static test-file association heuristics do not replace measured test coverage.",
        "findings": [{
            "id": "testability-untested-module:src/core/hot.rs",
            "rule": "testability-untested-module",
            "node": "src/core/hot.rs",
            "severity": "warning",
            "sub_attribute": "testability",
            "message": "Production module 'src/core/hot.rs' has fan-in 5 (>= 4) with no associated test file.",
            "fingerprint": "0123456789abcdef0123456789abcdef"
        }]
    }"#;
    let decoded: TestabilityReport =
        serde_json::from_str(legacy).expect("legacy TestabilityReport JSON must deserialize");
    assert_eq!(decoded.production_modules, 10);
    assert!(decoded.fan_out_buckets.is_empty());
    assert_eq!(decoded.findings.len(), 1);
    assert_eq!(decoded.findings[0].metric_value, None);
    assert_eq!(decoded.findings[0].metric_threshold, None);

    let graph = build_graph(&["src/a.rs"], &[]);
    let fresh = analyze_testability(&graph, &empty_report());
    let roundtrip: TestabilityReport =
        serde_json::from_str(&serde_json::to_string(&fresh).expect("serialize TestabilityReport"))
            .expect("roundtrip TestabilityReport");
    assert_eq!(roundtrip, fresh);
    assert_eq!(roundtrip.fan_out_buckets.len(), 5);
}

fn build_bucket_scaling_graph(groups: usize, depth: usize) -> (Graph, Report) {
    let mut builder = GraphBuilder::new();
    let mut report = empty_report();
    let mut line = 1u32;
    let prefix = (0..depth)
        .map(|d| match d % 3 {
            0 => format!("ä_seg_{d:02}"),
            1 => format!("€_pkg_{d:02}"),
            _ => format!("🦀_mod_{d:02}"),
        })
        .collect::<Vec<_>>()
        .join("/");
    let ext: Vec<NodeId> = (0..18)
        .map(|i| builder.ensure_pseudo(&format!("ext/d{i:02}")))
        .collect();
    for g in 0..groups {
        let dir = format!("src/{prefix}/g{g:04}");
        let hub = builder.ensure_path(&format!("{dir}/hub.rs"), Some("rust"));
        let counts = [0usize, 5, 9, 13, 18];
        let mods: Vec<NodeId> = counts
            .iter()
            .enumerate()
            .map(|(k, _)| builder.ensure_path(&format!("{dir}/b{k}.rs"), Some("rust")))
            .collect();
        for (k, &fo) in counts.iter().enumerate() {
            for &dep in ext.iter().take(fo) {
                let r = Ref {
                    file: format!("{dir}/b{k}.rs"),
                    line,
                    raw: "use ext;".into(),
                };
                line += 1;
                builder.edge(mods[k], dep, r).expect("fan-out edge");
            }
            if k < 4 {
                let r = Ref {
                    file: format!("{dir}/b{k}.rs"),
                    line,
                    raw: "use hub;".into(),
                };
                line += 1;
                builder.edge(mods[k], hub, r).expect("fan-in edge");
            }
        }
        report.findings.push(cycle_finding(
            &format!("scc-{g:04}"),
            &[&format!("{dir}/hub.rs")],
        ));
    }
    (builder.build("/project".to_string()), report)
}

// SPEC: R6
#[test]
fn fan_out_buckets_and_findings_scale_linearly_on_graph_size_and_path_length() {
    let check_invariants = |r: &TestabilityReport, groups: usize| {
        assert_eq!(r.fan_out_buckets.len(), 5);
        assert_eq!(r.production_modules, groups * 6);
        assert_eq!(r.high_concrete_fan_out, groups * 2);
        assert_eq!(r.untested_high_fan_in, groups);
        let total: usize = r.fan_out_buckets.iter().map(|b| b.count).sum();
        let above: usize = r
            .fan_out_buckets
            .iter()
            .filter(|b| b.exceeds_threshold)
            .map(|b| b.count)
            .sum();
        assert_eq!(total, r.production_modules);
        assert_eq!(above, r.high_concrete_fan_out);
        assert!(
            r.findings
                .iter()
                .all(|f| f.metric_value.is_some() && f.metric_threshold.is_some())
        );
    };

    // Axis 1: graph node/edge count scaling (N vs 2N).
    let (sg, sr) = build_bucket_scaling_graph(40, 2);
    let (lg, lr) = build_bucket_scaling_graph(80, 2);
    let (mut small_res, mut large_res) = (None, None);
    let (t_small, t_large) = fastest_pair(
        5,
        || {
            small_res = Some(std::hint::black_box(analyze_testability(&sg, &sr)));
        },
        || {
            large_res = Some(std::hint::black_box(analyze_testability(&lg, &lr)));
        },
    );
    check_invariants(small_res.as_ref().unwrap(), 40);
    check_invariants(large_res.as_ref().unwrap(), 80);
    assert!(t_small >= MIN_SMALL_SECS, "N small CPU {t_small}s");
    let graph_ratio = t_large / t_small;
    assert!(
        graph_ratio < 3.6,
        "2x graph size (N vs 2N) should scale linearly, got ratio={graph_ratio:.2} ({t_small:.4}s -> {t_large:.4}s)"
    );

    // Axis 2: untrusted UTF-8 path length scaling (L vs 2L).
    let (pg, pr) = build_bucket_scaling_graph(16, 12);
    let (dg, dr) = build_bucket_scaling_graph(16, 24);
    let (mut path_s, mut path_l) = (None, None);
    let (l_small, l_large) = fastest_pair(
        5,
        || {
            path_s = Some(std::hint::black_box(analyze_testability(&pg, &pr)));
        },
        || {
            path_l = Some(std::hint::black_box(analyze_testability(&dg, &dr)));
        },
    );
    let (ps, pl) = (path_s.as_ref().unwrap(), path_l.as_ref().unwrap());
    check_invariants(ps, 16);
    check_invariants(pl, 16);
    assert_eq!(ps.fan_out_buckets, pl.fan_out_buckets);
    assert!(l_small >= MIN_SMALL_SECS, "L small CPU {l_small}s");
    let path_ratio = l_large / l_small;
    assert!(
        path_ratio < 3.6,
        "2x path length (L vs 2L) should scale linearly, got ratio={path_ratio:.2} ({l_small:.4}s -> {l_large:.4}s)"
    );
}
