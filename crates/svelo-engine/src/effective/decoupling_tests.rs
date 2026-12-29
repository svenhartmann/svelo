use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use svelo_analysis::{
    HIGH_CONCRETE_FAN_OUT_THRESHOLD, RULE_HIGH_CONCRETE_FAN_OUT, TestabilityHints,
    analyze_testability_with_hints,
};
use svelo_core::{FindingKind, Graph, NodeKind, Report};

use crate::config::load_config;
use crate::pipeline::{Level, build_graph, build_report, walk_files};

const EFFECTIVE_ROOT: &str = "svelo-engine/src/effective.rs";
const EFFECTIVE_PREFIX: &str = "svelo-engine/src/effective/";

fn is_effective_prod_child(name: &str) -> bool {
    name.starts_with(EFFECTIVE_PREFIX) && name.ends_with(".rs") && !name.ends_with("_tests.rs")
}

fn effective_outgoing(graph: &Graph) -> (Vec<&str>, BTreeMap<&str, BTreeSet<&str>>) {
    let names_by_id: BTreeMap<_, _> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::File)
        .map(|n| (n.id, n.name.as_str()))
        .collect();
    let mut outgoing: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for edge in &graph.edges {
        if edge.from == edge.to {
            continue;
        }
        let (Some(&from), Some(&to)) = (names_by_id.get(&edge.from), names_by_id.get(&edge.to))
        else {
            continue;
        };
        if from == EFFECTIVE_ROOT || is_effective_prod_child(from) {
            outgoing.entry(from).or_default().insert(to);
        }
    }
    let submodules = names_by_id
        .values()
        .copied()
        .filter(|n| is_effective_prod_child(n))
        .collect();
    (submodules, outgoing)
}

fn collect_effective_hints(repo_root: &Path, graph: &Graph) -> TestabilityHints {
    let mut inline_tested = HashSet::new();
    let mut excluded_test_files = HashSet::new();
    for node in &graph.nodes {
        if node.kind != NodeKind::File {
            continue;
        }
        let name = node.name.as_str();
        if name.starts_with(EFFECTIVE_PREFIX) && name.ends_with("_tests.rs") {
            excluded_test_files.insert(name.to_owned());
            continue;
        }
        if name == EFFECTIVE_ROOT || is_effective_prod_child(name) {
            let full = repo_root.join("crates").join(name);
            if fs::read_to_string(&full)
                .map(|s| s.contains("#[cfg(test)]"))
                .unwrap_or(false)
            {
                inline_tested.insert(name.to_owned());
            }
        }
    }
    TestabilityHints {
        inline_tested,
        excluded_test_files,
        ..TestabilityHints::default()
    }
}

fn assert_no_cycles_or_fan_out_findings(repo_root: &Path, graph: &Graph, report: &Report) {
    let effective_cycles: Vec<_> = report
        .findings
        .iter()
        .filter(|f| {
            f.kind == FindingKind::Cycle
                && f.nodes
                    .iter()
                    .any(|n| n == EFFECTIVE_ROOT || n.starts_with(EFFECTIVE_PREFIX))
        })
        .collect();
    assert!(
        effective_cycles.is_empty(),
        "effective modules must have zero file cycles: {effective_cycles:?}"
    );
    assert_eq!(
        report.summary.layer_violations, 0,
        "effective refactoring must introduce zero layer violations"
    );

    let hints = collect_effective_hints(repo_root, graph);
    let testability = analyze_testability_with_hints(graph, report, &hints);
    let fan_out_findings: Vec<_> = testability
        .findings
        .iter()
        .filter(|f| {
            f.rule == RULE_HIGH_CONCRETE_FAN_OUT
                && (f.node == EFFECTIVE_ROOT || f.node.starts_with(EFFECTIVE_PREFIX))
        })
        .collect();
    assert!(
        fan_out_findings.is_empty(),
        "testability still flags effective modules for high concrete fan-out: {fan_out_findings:?}"
    );
}

fn assert_submodules_and_fan_out_bounds(graph: &Graph) {
    let (submodules, outgoing) = effective_outgoing(graph);
    let root_edges = outgoing.get(EFFECTIVE_ROOT).cloned().unwrap_or_default();
    for expected in [
        "svelo-engine/src/effective/derive.rs",
        "svelo-engine/src/effective/enrich.rs",
    ] {
        assert!(
            submodules.contains(&expected),
            "expected cohesive submodule {expected} under {EFFECTIVE_PREFIX}, got: {submodules:?}"
        );
        assert!(
            root_edges.contains(expected),
            "{EFFECTIVE_ROOT} must delegate to child submodule {expected}: {root_edges:?}"
        );
    }

    for &module in std::iter::once(&EFFECTIVE_ROOT).chain(submodules.iter()) {
        let targets = outgoing.get(module).cloned().unwrap_or_default();
        let non_child_non_test: Vec<&str> = targets
            .iter()
            .copied()
            .filter(|t| {
                !t.ends_with("_tests.rs")
                    && !(module == EFFECTIVE_ROOT && t.starts_with(EFFECTIVE_PREFIX))
            })
            .collect();
        assert!(
            non_child_non_test.len() < HIGH_CONCRETE_FAN_OUT_THRESHOLD,
            "{module} non-child/non-test concrete fan-out {} >= {}: {non_child_non_test:?}",
            non_child_non_test.len(),
            HIGH_CONCRETE_FAN_OUT_THRESHOLD
        );
    }
}

// SPEC: R6
#[test]
fn effective_and_submodules_keep_concrete_fan_out_below_threshold_without_cycles() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let loaded = load_config(None, &repo_root).unwrap();
    let files = walk_files(&repo_root, &loaded.config).unwrap();
    let (graph, _) = build_graph(&repo_root, &files, &loaded.config).unwrap();
    let report = build_report(&graph, &loaded.config, Level::Module).unwrap();

    assert_no_cycles_or_fan_out_findings(&repo_root, &graph, &report);
    assert_submodules_and_fan_out_bounds(&graph);
}
