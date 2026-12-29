use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use svelo_analysis::{
    HIGH_CONCRETE_FAN_OUT_THRESHOLD, RULE_HIGH_CONCRETE_FAN_OUT, TestabilityHints,
    analyze_testability_with_hints,
};
use svelo_core::{FindingKind, Graph, NodeKind};

use crate::config::load_config;
use crate::pipeline::{Level, build_graph, build_report, walk_files};

const ROOT_FILE: &str = "svelo-engine/src/share_report_html.rs";
const CHILD_PREFIX: &str = "svelo-engine/src/share_report_html/";
const MAX_PRODUCTION_FUNCTIONS: usize = 20;

fn is_test_rs(name: &str) -> bool {
    name.ends_with("_tests.rs") || name.ends_with("_test.rs")
}

fn share_report_html_outgoing(graph: &Graph) -> (Vec<&str>, BTreeMap<&str, BTreeSet<&str>>) {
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
        if from == ROOT_FILE || (from.starts_with(CHILD_PREFIX) && !is_test_rs(from)) {
            outgoing.entry(from).or_default().insert(to);
        }
    }
    let mut submodules: Vec<&str> = names_by_id
        .values()
        .copied()
        .filter(|n| n.starts_with(CHILD_PREFIX) && n.ends_with(".rs") && !is_test_rs(n))
        .collect();
    submodules.sort_unstable();
    (submodules, outgoing)
}

fn collect_testability_hints(repo_root: &Path, graph: &Graph) -> TestabilityHints {
    let mut inline_tested = HashSet::new();
    let mut excluded_test_files = HashSet::new();
    for node in &graph.nodes {
        if node.kind != NodeKind::File {
            continue;
        }
        let name = node.name.as_str();
        if name.starts_with(CHILD_PREFIX) && is_test_rs(name) {
            excluded_test_files.insert(name.to_owned());
            continue;
        }
        if name == ROOT_FILE || name.starts_with(CHILD_PREFIX) {
            let full = repo_root.join("crates").join(name);
            if fs::read_to_string(&full).is_ok_and(|s| s.contains("#[cfg(test)]")) {
                inline_tested.insert(name.to_owned());
            }
        }
    }
    TestabilityHints {
        inline_tested,
        excluded_test_files,
        extra_test_files: Vec::new(),
        data_only_files: HashSet::new(),
    }
}

fn count_production_functions(source: &str) -> usize {
    let mut count = 0usize;
    let mut in_cfg_test = false;
    let mut test_brace_depth = 0usize;
    for raw in source.lines() {
        let line = raw.trim();
        if line.starts_with("//") {
            continue;
        }
        if in_cfg_test {
            test_brace_depth = test_brace_depth
                .saturating_add(line.bytes().filter(|&b| b == b'{').count())
                .saturating_sub(line.bytes().filter(|&b| b == b'}').count());
            if test_brace_depth == 0 && (line.contains('}') || line.ends_with(';')) {
                in_cfg_test = false;
            }
            continue;
        }
        if line.starts_with("#[cfg(test)]") {
            in_cfg_test = true;
            test_brace_depth = line
                .bytes()
                .filter(|&b| b == b'{')
                .count()
                .saturating_sub(line.bytes().filter(|&b| b == b'}').count());
            if test_brace_depth == 0 && line.ends_with(';') {
                in_cfg_test = false;
            }
            continue;
        }
        if is_fn_item_line(line) {
            count += 1;
        }
    }
    count
}

fn is_fn_item_line(line: &str) -> bool {
    let mut rest = line;
    for prefix in [
        "pub(super) ",
        "pub(crate) ",
        "pub(in ",
        "pub ",
        "async ",
        "unsafe ",
        "const ",
    ] {
        if let Some(after) = rest.strip_prefix(prefix) {
            rest = if prefix == "pub(in " {
                after.split_once(") ").map_or(after, |(_, tail)| tail)
            } else {
                after
            };
        }
    }
    rest.starts_with("fn ")
}

fn is_concrete_non_child_target(module: &str, target: &str) -> bool {
    !is_test_rs(target)
        && !target.starts_with("svelo-test-support/")
        && !(module == ROOT_FILE && target.starts_with(CHILD_PREFIX))
}

// SPEC: R6
#[test]
fn share_report_html_and_submodules_keep_concrete_fan_out_below_threshold_without_cycles() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let loaded = load_config(None, &repo_root).expect("load workspace config");
    let files = walk_files(&repo_root, &loaded.config).expect("walk workspace files");
    let (graph, _) = build_graph(&repo_root, &files, &loaded.config).expect("build graph");
    let report = build_report(&graph, &loaded.config, Level::Module).expect("build report");

    let cycles: Vec<_> = report
        .findings
        .iter()
        .filter(|f| {
            f.kind == FindingKind::Cycle && f.nodes.iter().any(|n| n.contains("share_report_html"))
        })
        .collect();
    assert!(
        cycles.is_empty(),
        "share_report_html must have zero file cycles: {cycles:?}"
    );
    let layer_violations: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::LayerViolation)
        .collect();
    assert!(
        layer_violations.is_empty(),
        "workspace must have zero layer violations: {layer_violations:?}"
    );
    let sdp = report
        .review_kpis
        .as_ref()
        .map_or(&[][..], |k| k.sdp_violations.as_slice());
    assert!(
        sdp.is_empty(),
        "workspace must have zero SDP violations: {sdp:?}"
    );

    let hints = collect_testability_hints(&repo_root, &graph);
    let testability = analyze_testability_with_hints(&graph, &report, &hints);
    let fan_out_findings: Vec<_> = testability
        .findings
        .iter()
        .filter(|f| {
            f.rule == RULE_HIGH_CONCRETE_FAN_OUT
                && (f.node == ROOT_FILE || f.node.starts_with(CHILD_PREFIX))
        })
        .collect();
    assert!(
        fan_out_findings.is_empty(),
        "testability still flags share_report_html for high concrete fan-out: {fan_out_findings:?}"
    );

    let (submodules, outgoing) = share_report_html_outgoing(&graph);
    assert!(
        !submodules.is_empty(),
        "expected cohesive production submodules under crates/{CHILD_PREFIX}"
    );

    for &module in std::iter::once(&ROOT_FILE).chain(submodules.iter()) {
        let targets = outgoing.get(module).cloned().unwrap_or_default();
        let non_child: Vec<&str> = targets
            .iter()
            .copied()
            .filter(|t| is_concrete_non_child_target(module, t))
            .collect();
        assert!(
            non_child.len() < HIGH_CONCRETE_FAN_OUT_THRESHOLD,
            "{module} concrete non-child fan-out {} >= {}: {non_child:?}",
            non_child.len(),
            HIGH_CONCRETE_FAN_OUT_THRESHOLD
        );
        let source =
            fs::read_to_string(repo_root.join("crates").join(module)).expect("read module source");
        let fn_count = count_production_functions(&source);
        assert!(
            fn_count <= MAX_PRODUCTION_FUNCTIONS,
            "{module} has {fn_count} production functions (> {MAX_PRODUCTION_FUNCTIONS})"
        );
    }
}
