use crate::config::load_config;
use crate::duplicates::import_duplicates;
use crate::mutation_report::import_mutations;
use crate::pipeline::{Level, build_graph, build_report, walk_files};
use crate::review_register::IMPORT_SCHEMA;
use crate::review_session::{
    ReviewDecisionImport, ReviewReport, apply_review_decisions, generate_review, read_saved_review,
    review_session_fingerprint, save_review,
};
use crate::test_evidence::import_test_evidence;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use svelo_analysis::{
    HIGH_CONCRETE_FAN_OUT_THRESHOLD, RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE,
    analyze_testability_with_inline_tests,
};
use svelo_core::{DecisionKind, FindingKind, Graph, NodeKind, ReviewDecision};

const NOW: u64 = 1_793_232_000;

fn characterization_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("domain")).unwrap();
    fs::create_dir_all(src.join("adapters")).unwrap();
    fs::write(
        src.join("domain/order.ts"),
        "import '../adapters/db';\nexport const order = 1;\n",
    )
    .unwrap();
    fs::write(
        src.join("adapters/db.ts"),
        "import '../domain/order';\nexport const db = 1;\n",
    )
    .unwrap();
    fs::write(dir.path().join("CODEOWNERS"), "* @arch-team\n").unwrap();
    fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\nexclude = []\n[modules]\ndepth = 0\n[rules]\ndeny_cycles = \"file\"\nmax_scc_size = 100\npacks = [\"clean-architecture\"]\n[review]\nadr_required_on_accept_risk = false\n",
    )
    .unwrap();
    dir
}

fn seed_imported_evidence(root: &Path) {
    let (_, run) = generate_review(root, None, None, NOW).unwrap();
    fs::write(
        root.join("junit.xml"),
        "<testsuite name='unit'><testcase name='checks order'><failure message='boom'/></testcase></testsuite>",
    )
    .unwrap();
    fs::write(
        root.join("mapping.json"),
        r#"{"schema_version":1,"tests":[{"suite":"unit","name":"checks order","sources":[{"path":"src/domain/order.ts","lines":[1]}]}]}"#,
    )
    .unwrap();
    import_test_evidence(
        root,
        &run.config,
        &run.graph,
        Path::new("junit.xml"),
        Some(Path::new("mapping.json")),
        None,
    )
    .unwrap();
    let order_src = fs::read_to_string(root.join("src/domain/order.ts")).unwrap();
    let mut_payload = json!({
        "schemaVersion": "2",
        "thresholds": {"high": 80, "low": 60},
        "files": {
            "src/domain/order.ts": {
                "language": "typescript",
                "source": order_src,
                "mutants": [{
                    "id": "m1",
                    "mutatorName": "NumericLiteral",
                    "status": "Survived",
                    "location": {"start": {"line": 2, "column": 1}, "end": {"line": 2, "column": 2}}
                }]
            }
        }
    });
    fs::write(
        root.join("mutations.json"),
        serde_json::to_vec(&mut_payload).unwrap(),
    )
    .unwrap();
    import_mutations(
        root,
        &run.config,
        &run.graph,
        Path::new("mutations.json"),
        None,
    )
    .unwrap();
    fs::write(
        root.join("cpd.xml"),
        "<pmd-cpd><duplication lines='1' tokens='5'><file path='src/domain/order.ts' line='1'/><file path='src/adapters/db.ts' line='1'/></duplication></pmd-cpd>",
    )
    .unwrap();
    import_duplicates(root, &run.config, &run.graph, Path::new("cpd.xml"), None).unwrap();
}

fn assert_report_contract(report: &ReviewReport) {
    assert_eq!(report.schema_version, 2);
    assert_eq!(report.status, "needs_review");
    assert_eq!(report.limitations.len(), 6);
    assert_eq!(report.impact["selection"], "finding_sources");
    assert_eq!(report.impact["safe_to_skip_other_tests"], false);
    assert_eq!(
        report.impact["tests"]["selected"][0]["name"],
        "checks order"
    );
    assert!(report.architecture["observed"].is_object());
    assert!(report.architecture["patterns"].is_object());

    let evidence_sources: Vec<&str> = report
        .evidence
        .iter()
        .filter_map(|e| e["source"].as_str())
        .collect();
    assert_eq!(
        evidence_sources,
        vec![
            "semantic",
            "coverage",
            "quality",
            "tests",
            "security",
            "mutations",
            "contracts",
            "duplicates",
        ],
        "evidence source order is part of the review JSON contract"
    );

    let categories: BTreeSet<&str> = report
        .findings
        .iter()
        .map(|f| f.category.as_str())
        .collect();
    for expected in [
        "architecture",
        "duplication",
        "fitness_rule",
        "mutations",
        "tests",
    ] {
        assert!(
            categories.contains(expected),
            "missing finding category {expected}: {categories:?}"
        );
    }
}

#[test]
fn review_session_characterization_preserves_report_shape_order_and_lifecycle() {
    let dir = characterization_project();
    seed_imported_evidence(dir.path());

    let fp_before = review_session_fingerprint(dir.path(), NOW);
    let (mut report, run) = generate_review(dir.path(), None, None, NOW).unwrap();
    let (second, _) = generate_review(dir.path(), None, None, NOW).unwrap();
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        serde_json::to_value(&second).unwrap(),
        "repeated review generation must be byte-deterministic"
    );
    assert_report_contract(&report);

    let cycle = report
        .findings
        .iter()
        .find(|f| f.category == "architecture" && f.evidence["kind"] == "cycle")
        .expect("expected architecture cycle finding");
    assert_eq!(cycle.suggested_owners, vec!["@arch-team"]);
    let target_id = cycle.id.clone();
    let draft = ReviewDecision {
        id: target_id.clone(),
        finding_ref: target_id.clone(),
        finding_fingerprint: Some(cycle.fingerprint.clone()),
        decision: DecisionKind::AcceptRisk,
        author: "@arch-team".into(),
        note: "Staged cycle break".into(),
        expires_on: Some("2099-12-31".into()),
        ..Default::default()
    };
    let doc = ReviewDecisionImport {
        schema_version: IMPORT_SCHEMA,
        review_revision: report.revision.clone(),
        decision_revision: Some(report.decision_fingerprint.clone()),
        decisions: vec![draft],
    };
    apply_review_decisions(
        dir.path(),
        &mut report,
        &serde_json::to_vec(&doc).unwrap(),
        NOW,
    )
    .unwrap();
    save_review(dir.path(), &report).unwrap();

    let saved = read_saved_review(dir.path(), &run.effective_config(), NOW);
    assert_eq!(saved.status, "current");
    let saved_report = saved.report.expect("saved review report");
    let accepted = saved_report
        .findings
        .iter()
        .find(|f| f.id == target_id)
        .unwrap();
    assert_eq!(accepted.disposition, "accepted_risk");
    assert_eq!(saved_report.summary["accepted_risk"], Value::from(1));
    assert_ne!(
        review_session_fingerprint(dir.path(), NOW),
        fp_before,
        "saving and recording decisions must update the session fingerprint"
    );
}

fn review_session_outgoing(graph: &Graph) -> (Vec<&str>, BTreeMap<&str, BTreeSet<&str>>) {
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
        if from == "svelo-engine/src/review_session.rs"
            || from.starts_with("svelo-engine/src/review_session/")
        {
            outgoing.entry(from).or_default().insert(to);
        }
    }
    let submodules = names_by_id
        .values()
        .copied()
        .filter(|n| n.starts_with("svelo-engine/src/review_session/") && n.ends_with(".rs"))
        .collect();
    (submodules, outgoing)
}

fn collect_inline_tested(repo_root: &Path, graph: &Graph) -> HashSet<String> {
    let mut inline_tested = HashSet::new();
    for node in &graph.nodes {
        if node.kind != NodeKind::File {
            continue;
        }
        let name = node.name.as_str();
        if name == "svelo-engine/src/review_session.rs"
            || name.starts_with("svelo-engine/src/review_session/")
        {
            let full = repo_root.join("crates").join(name);
            if fs::read_to_string(&full)
                .map(|s| s.contains("#[cfg(test)]"))
                .unwrap_or(false)
            {
                inline_tested.insert(name.to_owned());
            }
        }
    }
    inline_tested
}

#[test]
fn review_session_and_submodules_keep_concrete_fan_out_below_threshold_without_cycles() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let loaded = load_config(None, &repo_root).unwrap();
    let files = walk_files(&repo_root, &loaded.config).unwrap();
    let (graph, _) = build_graph(&repo_root, &files, &loaded.config).unwrap();
    let report = build_report(&graph, &loaded.config, Level::Module).unwrap();

    let review_cycles: Vec<_> = report
        .findings
        .iter()
        .filter(|f| {
            f.kind == FindingKind::Cycle && f.nodes.iter().any(|n| n.contains("review_session"))
        })
        .collect();
    assert!(
        review_cycles.is_empty(),
        "review_session must have zero file cycles: {review_cycles:?}"
    );

    let (submodules, outgoing) = review_session_outgoing(&graph);
    assert!(
        !submodules.is_empty(),
        "expected cohesive submodules under crates/svelo-engine/src/review_session/"
    );

    for &module in std::iter::once(&"svelo-engine/src/review_session.rs").chain(submodules.iter()) {
        let targets = outgoing.get(module).cloned().unwrap_or_default();
        let non_child_non_test: Vec<&str> = targets
            .iter()
            .copied()
            .filter(|t| {
                !t.ends_with("_tests.rs")
                    && !(module == "svelo-engine/src/review_session.rs"
                        && t.starts_with("svelo-engine/src/review_session/"))
            })
            .collect();
        assert!(
            non_child_non_test.len() < HIGH_CONCRETE_FAN_OUT_THRESHOLD,
            "{module} non-child/non-test concrete fan-out {} >= {}: {non_child_non_test:?}",
            non_child_non_test.len(),
            HIGH_CONCRETE_FAN_OUT_THRESHOLD
        );
        assert!(
            targets.len() < HIGH_CONCRETE_FAN_OUT_THRESHOLD,
            "{module} total concrete fan-out {} >= {}: {targets:?}",
            targets.len(),
            HIGH_CONCRETE_FAN_OUT_THRESHOLD
        );
    }

    let inline_tested = collect_inline_tested(&repo_root, &graph);
    let testability = analyze_testability_with_inline_tests(&graph, &report, &inline_tested);
    let session_findings: Vec<_> = testability
        .findings
        .iter()
        .filter(|f| {
            (f.rule == RULE_HIGH_CONCRETE_FAN_OUT || f.rule == RULE_UNTESTED_MODULE)
                && (f.node == "svelo-engine/src/review_session.rs"
                    || f.node.starts_with("svelo-engine/src/review_session/"))
        })
        .collect();
    assert!(
        session_findings.is_empty(),
        "testability still flags review_session files: {session_findings:?}"
    );
}
