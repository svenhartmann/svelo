//! Decoupling and architecture guard for `matrix_ui` (SPEC: R6).
//!
//! Intentionally imports zero items from `crate::*` or `super::*` so this
//! Rust-2018 child test module introduces zero file cycles and zero fan-out
//! edges on `matrix_ui.rs`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use svelo_engine::analysis::{
    HIGH_CONCRETE_FAN_OUT_THRESHOLD, RULE_HIGH_CONCRETE_FAN_OUT,
    analyze_testability_with_inline_tests,
};
use svelo_engine::core::{Config, FindingKind, Graph, NodeId, NodeKind, Report};
use svelo_engine::{Level, analyze_effective, load_config, quality_goal_assessment};

const MATRIX_ROOT: &str = "svelo-desktop/src/matrix_ui.rs";
const MATRIX_PREFIX: &str = "svelo-desktop/src/matrix_ui/";
const MATRIX_STATE: &str = "svelo-desktop/src/matrix_ui/state.rs";
const MATRIX_VIEW: &str = "svelo-desktop/src/matrix_ui/view.rs";
const DESKTOP_MAIN: &str = "svelo-desktop/src/main.rs";

struct WorkspaceSnapshot {
    root: PathBuf,
    config: Config,
    graph: Graph,
    report: Report,
}

fn workspace_snapshot() -> &'static WorkspaceSnapshot {
    static SNAPSHOT: OnceLock<WorkspaceSnapshot> = OnceLock::new();
    SNAPSHOT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let loaded = load_config(None, &root).expect("load workspace svelo.toml");
        let (graph, report) =
            analyze_effective(&root, &loaded, Level::Module).expect("analyze workspace");
        WorkspaceSnapshot {
            root,
            config: loaded.config,
            graph,
            report,
        }
    })
}

fn matrix_outgoing(graph: &Graph) -> (BTreeSet<&str>, BTreeMap<&str, BTreeSet<&str>>) {
    let names: BTreeMap<NodeId, &str> = graph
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
        let (Some(&from), Some(&to)) = (names.get(&edge.from), names.get(&edge.to)) else {
            continue;
        };
        if from == MATRIX_ROOT || from.starts_with(MATRIX_PREFIX) || from == DESKTOP_MAIN {
            outgoing.entry(from).or_default().insert(to);
        }
    }
    let prod_children = names
        .values()
        .copied()
        .filter(|n| n.starts_with(MATRIX_PREFIX) && n.ends_with(".rs") && !n.ends_with("_tests.rs"))
        .collect();
    (prod_children, outgoing)
}

fn is_matrix_file(name: &str) -> bool {
    name == MATRIX_ROOT || name.starts_with(MATRIX_PREFIX)
}

fn assert_no_arch_violations(report: &Report) {
    let violations: Vec<_> = report
        .findings
        .iter()
        .filter(|f| {
            matches!(
                f.kind,
                FindingKind::LayerViolation | FindingKind::DependencyRule
            ) || (f.kind == FindingKind::Cycle && f.nodes.iter().any(|n| n.contains("matrix_ui")))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "matrix_ui architecture/cycle violations: {violations:?}"
    );
}

fn assert_no_high_fan_out_findings(snap: &WorkspaceSnapshot) {
    let testability =
        analyze_testability_with_inline_tests(&snap.graph, &snap.report, &HashSet::new());
    let fan_out_findings: Vec<_> = testability
        .findings
        .iter()
        .filter(|f| f.rule == RULE_HIGH_CONCRETE_FAN_OUT && is_matrix_file(&f.node))
        .collect();
    assert!(
        fan_out_findings.is_empty(),
        "testability still flags matrix_ui for {RULE_HIGH_CONCRETE_FAN_OUT}: {fan_out_findings:?}"
    );

    let goals = quality_goal_assessment(
        &snap.root,
        &snap.config,
        &snap.graph,
        &snap.report.findings,
        snap.graph.review_kpis.as_ref(),
    );
    let prefix = format!("{RULE_HIGH_CONCRETE_FAN_OUT}:");
    let goal_fan_out: Vec<&str> = goals
        .iter()
        .flat_map(|g| g.findings.iter().map(String::as_str))
        .filter(|id| id.starts_with(&prefix) && id.contains("svelo-desktop/src/matrix_ui"))
        .collect();
    assert!(
        goal_fan_out.is_empty(),
        "quality_goal_assessment still flags matrix_ui: {goal_fan_out:?}"
    );
}

// SPEC: R6
#[test]
fn matrix_ui_and_children_stay_below_concrete_fan_out_threshold() {
    let snap = workspace_snapshot();
    assert_no_arch_violations(&snap.report);

    let (prod_children, outgoing) = matrix_outgoing(&snap.graph);
    for &module in std::iter::once(&MATRIX_ROOT).chain(prod_children.iter()) {
        let targets = outgoing.get(module).cloned().unwrap_or_default();
        let non_child: Vec<&str> = targets
            .into_iter()
            .filter(|t| {
                !t.ends_with("_tests.rs")
                    && !(module == MATRIX_ROOT && t.starts_with(MATRIX_PREFIX))
            })
            .collect();
        assert!(
            non_child.len() < HIGH_CONCRETE_FAN_OUT_THRESHOLD,
            "{module} non-child concrete fan-out {} >= {}: {non_child:?}",
            non_child.len(),
            HIGH_CONCRETE_FAN_OUT_THRESHOLD
        );
    }

    assert_no_high_fan_out_findings(snap);
}

// SPEC: R6
#[test]
fn matrix_ui_delegates_to_state_and_view_submodules() {
    let snap = workspace_snapshot();
    let (prod_children, outgoing) = matrix_outgoing(&snap.graph);

    assert!(
        prod_children.contains(MATRIX_STATE) && prod_children.contains(MATRIX_VIEW),
        "expected Rust-2018 child modules {MATRIX_STATE} and {MATRIX_VIEW}, found: {prod_children:?}"
    );
    let root_targets = outgoing.get(MATRIX_ROOT).cloned().unwrap_or_default();
    assert!(
        root_targets.contains(MATRIX_STATE) && root_targets.contains(MATRIX_VIEW),
        "{MATRIX_ROOT} must delegate to {MATRIX_STATE} and {MATRIX_VIEW}, edges: {root_targets:?}"
    );
    let main_targets = outgoing.get(DESKTOP_MAIN).cloned().unwrap_or_default();
    assert!(
        !main_targets.contains(MATRIX_STATE) && !main_targets.contains(MATRIX_VIEW),
        "{DESKTOP_MAIN} must not import matrix_ui child modules directly: {main_targets:?}"
    );
}
