use std::fs;
#[cfg(feature = "db")]
use std::path::PathBuf;

use svelo_analysis::Baseline;
#[cfg(not(feature = "db"))]
use svelo_core::OnUnmeasured;
use svelo_core::{CypherRule, FindingKind, FitnessSeverity, Severity};

use crate::check_gate::{
    ViewNotes, accepted_by_baseline, apply_fitness_baseline, baseline_fitness_ids,
    check_gate_findings, gate_fails,
};
use crate::config::load_config;
use crate::effective::analyze_run_quiet;
use crate::fitness::evaluate_fitness_rules;
use crate::pipeline::Level;

fn make_module_project(with_violation: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("src/domain")).expect("mkdir domain");
    fs::create_dir_all(dir.path().join("src/infra")).expect("mkdir infra");
    let order_src = if with_violation {
        "import { Db } from '../infra/db';\nexport const db = new Db();\n"
    } else {
        "export const clean = 1;\n"
    };
    fs::write(dir.path().join("src/domain/order.ts"), order_src).expect("write order.ts");
    fs::write(dir.path().join("src/infra/db.ts"), "export class Db {}\n").expect("write db.ts");
    fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[modules]\ndepth = 0\n[rules]\ndeny_cycles = \"off\"\n",
    )
    .expect("write config");
    dir
}

fn cypher_rule(id: &str, query: &str) -> CypherRule {
    CypherRule {
        id: id.into(),
        severity: FitnessSeverity::Error,
        message: "Domain must not depend on infra".into(),
        query: query.into(),
        rich_graph: false,
        on_unmeasured: None,
    }
}

#[test]
fn empty_cypher_rules_returns_empty_without_errors() {
    let dir = make_module_project(true);
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze");
    let findings =
        evaluate_fitness_rules(dir.path(), &run.config, &run.graph, &run.report).expect("evaluate");
    assert!(findings.is_empty(), "{findings:?}");
}

#[cfg(not(feature = "db"))]
#[test]
fn slim_build_on_unmeasured_report_emits_non_suppressible_info_and_gate_passes() {
    let dir = make_module_project(true);
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze");

    let mut cfg = run.config.clone();
    cfg.rules.cypher.push(cypher_rule(
        "no-domain-to-infra",
        "MATCH (a:module)-[:depends_on]->(b:module) RETURN a.name, b.name",
    ));
    let mut explicit_report = cypher_rule("explicit-report-rule", "MATCH (m:module) RETURN m.name");
    explicit_report.on_unmeasured = Some(OnUnmeasured::Report);
    cfg.rules.cypher.push(explicit_report);

    let mut findings = check_gate_findings(dir.path(), &cfg, &run.graph, &run.report);
    let cypher_findings: Vec<_> = findings
        .iter()
        .filter(|f| f.kind == FindingKind::FitnessRule)
        .collect();
    assert_eq!(cypher_findings.len(), 2, "{findings:?}");
    for expected_id in [
        "fitness-unmeasured:explicit-report-rule",
        "fitness-unmeasured:no-domain-to-infra",
    ] {
        let found = cypher_findings
            .iter()
            .find(|f| f.id == expected_id)
            .unwrap_or_else(|| panic!("missing {expected_id}: {cypher_findings:?}"));
        assert_eq!(found.severity, Severity::Info);
        let msg = found.message.as_deref().unwrap_or("");
        assert!(
            msg.contains("--features db"),
            "expected db build hint in message: {msg}"
        );
    }
    assert!(!gate_fails(&findings, None, &ViewNotes::new()));
    assert!(
        baseline_fitness_ids(&findings).is_empty(),
        "unmeasured diagnostics must never enter baseline_fitness_ids"
    );

    // Even if manually inserted into a baseline, fitness-unmeasured:* is never suppressed
    // and never triggers a bogus Fixed note.
    let mut rigged = Baseline {
        schema_version: 1,
        ..Baseline::default()
    };
    rigged
        .fitness_rules
        .insert("fitness-unmeasured:no-domain-to-infra".into());
    assert!(!accepted_by_baseline(Some(&rigged), cypher_findings[0]));
    apply_fitness_baseline(&mut findings, Some(&rigged));
    assert!(
        findings
            .iter()
            .any(|f| f.id == "fitness-unmeasured:no-domain-to-infra"
                && !f.message.as_deref().unwrap_or("").starts_with("Fixed:")),
        "non-suppressible diagnostic must remain intact: {findings:?}"
    );
    assert!(
        !findings
            .iter()
            .any(|f| f.message.as_deref().unwrap_or("").starts_with("Fixed:")),
        "must not emit Fixed note for non-suppressible id: {findings:?}"
    );
}

#[cfg(not(feature = "db"))]
#[test]
fn slim_build_on_unmeasured_fail_emits_non_suppressible_error_and_gate_fails() {
    let dir = make_module_project(false);
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze");

    let mut cfg = run.config.clone();
    let mut rule = cypher_rule("strict-cypher", "MATCH (m:module) RETURN m.name");
    rule.on_unmeasured = Some(OnUnmeasured::Fail);
    cfg.rules.cypher.push(rule);

    let findings = check_gate_findings(dir.path(), &cfg, &run.graph, &run.report);
    let found = findings
        .iter()
        .find(|f| f.id == "fitness-unmeasured:strict-cypher")
        .unwrap_or_else(|| panic!("expected unmeasured error finding: {findings:?}"));
    assert_eq!(found.kind, FindingKind::FitnessRule);
    assert_eq!(found.severity, Severity::Error);
    assert!(
        found
            .message
            .as_deref()
            .unwrap_or("")
            .contains("--features db")
    );
    assert!(gate_fails(&findings, None, &ViewNotes::new()));

    let mut rigged = Baseline {
        schema_version: 1,
        ..Baseline::default()
    };
    rigged
        .fitness_rules
        .insert("fitness-unmeasured:strict-cypher".into());
    assert!(!accepted_by_baseline(Some(&rigged), found));
    assert!(gate_fails(&findings, Some(&rigged), &ViewNotes::new()));
}

#[cfg(feature = "db")]
#[test]
fn db_build_module_cypher_rule_violation_baseline_and_fixed_note() {
    let dir = make_module_project(true);
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze");

    let mut cfg = run.config.clone();
    cfg.rules.cypher.push(cypher_rule(
        "no-domain-to-infra",
        "MATCH (a:module {name: 'domain'})-[:depends_on]->(b:module {name: 'infra'}) RETURN a.name, b.name",
    ));

    let mut findings = check_gate_findings(dir.path(), &cfg, &run.graph, &run.report);
    assert!(
        !dir.path().join(".svelo/graph.db").exists(),
        "check must use ephemeral store and never create .svelo/graph.db"
    );

    let violation = findings
        .iter()
        .find(|f| {
            f.kind == FindingKind::FitnessRule && f.id.starts_with("fitness:no-domain-to-infra:")
        })
        .unwrap_or_else(|| panic!("expected cypher violation: {findings:?}"))
        .clone();
    assert_eq!(violation.severity, Severity::Error);
    let hash_hex = violation
        .id
        .strip_prefix("fitness:no-domain-to-infra:")
        .expect("prefix");
    assert_eq!(hash_hex.len(), 64, "expected sha256 hex: {}", violation.id);
    assert!(
        hash_hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected hex digest: {}",
        violation.id
    );
    assert_eq!(violation.nodes, vec!["domain", "infra"]);
    let msg = violation.message.as_deref().unwrap_or("");
    assert!(msg.contains("Domain must not depend on infra"), "{msg}");
    assert!(msg.contains("domain") && msg.contains("infra"), "{msg}");
    assert!(gate_fails(&findings, None, &ViewNotes::new()));

    // Deterministic across repeated runs.
    let repeat =
        evaluate_fitness_rules(dir.path(), &cfg, &run.graph, &run.report).expect("repeat evaluate");
    assert_eq!(repeat.len(), 1);
    assert_eq!(repeat[0].id, violation.id);

    // Baseline suppresses the violation.
    let recorded = baseline_fitness_ids(&findings);
    assert!(recorded.contains(&violation.id));
    let baseline = Baseline {
        schema_version: 1,
        fitness_rules: recorded,
        ..Baseline::default()
    };
    assert!(accepted_by_baseline(Some(&baseline), &violation));
    apply_fitness_baseline(&mut findings, Some(&baseline));
    assert!(!findings.iter().any(|f| f.id == violation.id));
    assert!(!gate_fails(&findings, Some(&baseline), &ViewNotes::new()));

    // Removing the violation produces a Fixed Info note when applying the baseline.
    fs::write(
        dir.path().join("src/domain/order.ts"),
        "export const clean = 1;\n",
    )
    .expect("remove violation");
    let clean_run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("re-analyze");
    let mut after = check_gate_findings(dir.path(), &cfg, &clean_run.graph, &clean_run.report);
    assert!(
        after.iter().all(|f| f.kind != FindingKind::FitnessRule),
        "expected zero violations after fix: {after:?}"
    );
    apply_fitness_baseline(&mut after, Some(&baseline));
    let fixed = after
        .iter()
        .find(|f| f.id == violation.id)
        .unwrap_or_else(|| panic!("expected Fixed note for {}: {after:?}", violation.id));
    assert_eq!(fixed.severity, Severity::Info);
    assert!(
        fixed.message.as_deref().unwrap_or("").contains("Fixed:"),
        "{fixed:?}"
    );
    assert!(!gate_fails(&after, Some(&baseline), &ViewNotes::new()));
}

#[cfg(feature = "db")]
#[test]
fn db_build_rich_graph_cypher_rule_matches_type_inheritance_and_service_self_calls() {
    // 1. Type inheritance chain via `rich_graph = true` on Python sources.
    let py_dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(py_dir.path().join("src")).expect("mkdir src");
    fs::write(
        py_dir.path().join("src/orders.py"),
        r#"class BaseOrder:
    def base_op(self):
        return 1

class StandardOrder(BaseOrder):
    def std_op(self):
        return self.base_op()

class VipOrder(StandardOrder):
    def vip_op(self):
        return self.std_op()
"#,
    )
    .expect("write orders.py");
    fs::write(
        py_dir.path().join("svelo.toml"),
        "derive_layers = false\n[rules]\ndeny_cycles = \"off\"\n",
    )
    .expect("write config");

    let loaded = load_config(None, py_dir.path()).expect("load config");
    let run = analyze_run_quiet(py_dir.path(), &loaded, Level::Module).expect("analyze py");
    let mut cfg = run.config.clone();
    cfg.rules.cypher.push(CypherRule {
        id: "deep-inheritance".into(),
        severity: FitnessSeverity::Error,
        message: "Inheritance depth exceeds 1".into(),
        query: "MATCH (sub:type)-[:extends*2..4]->(base:type) RETURN sub.name, base.name, sub.file"
            .into(),
        rich_graph: true,
        on_unmeasured: None,
    });

    let py_findings = evaluate_fitness_rules(py_dir.path(), &cfg, &run.graph, &run.report)
        .expect("evaluate rich type rule");
    assert_eq!(py_findings.len(), 1, "{py_findings:?}");
    let py_finding = &py_findings[0];
    assert_eq!(py_finding.kind, FindingKind::FitnessRule);
    assert_eq!(py_finding.severity, Severity::Error);
    assert!(py_finding.id.starts_with("fitness:deep-inheritance:"));
    assert!(
        py_finding.nodes.iter().any(|n| n == "VipOrder")
            && py_finding.nodes.iter().any(|n| n == "BaseOrder"),
        "{:?}",
        py_finding.nodes
    );
    assert!(
        py_finding
            .evidence
            .iter()
            .any(|e| e.file.ends_with("orders.py")),
        "expected file evidence from sub.file: {:?}",
        py_finding.evidence
    );

    // 2. Service self-call via `rich_graph = true` on service-coupling fixture.
    let svc_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/deep-analysis/service-coupling/direct-self-call");
    let svc_loaded = load_config(None, &svc_root).expect("load svc config");
    let svc_run = analyze_run_quiet(&svc_root, &svc_loaded, Level::Module).expect("analyze svc");
    let mut svc_cfg = svc_run.config.clone();
    svc_cfg.rules.cypher.push(CypherRule {
        id: "cypher-no-self-call".into(),
        severity: FitnessSeverity::Warn,
        message: "Service must not call itself".into(),
        query: "MATCH (a:service)-[r:calls_service]->(b:service) WHERE r.self_call = true RETURN a.name, b.name, r.kind"
            .into(),
        rich_graph: true,
        on_unmeasured: None,
    });

    let svc_findings = evaluate_fitness_rules(&svc_root, &svc_cfg, &svc_run.graph, &svc_run.report)
        .expect("evaluate rich service rule");
    assert!(
        !svc_findings.is_empty(),
        "expected self-call findings from rich graph"
    );
    assert!(
        svc_findings
            .iter()
            .all(|f| f.kind == FindingKind::FitnessRule
                && f.severity == Severity::Warning
                && f.id.starts_with("fitness:cypher-no-self-call:")),
        "{svc_findings:?}"
    );
}

#[cfg(feature = "db")]
#[test]
fn db_build_zero_rows_passes_gate() {
    let dir = make_module_project(false);
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze");

    let mut cfg = run.config.clone();
    cfg.rules.cypher.push(cypher_rule(
        "no-forbidden-dep",
        "MATCH (a:module {name: 'domain'})-[:depends_on]->(b:module {name: 'infra'}) RETURN a.name, b.name",
    ));

    let findings = check_gate_findings(dir.path(), &cfg, &run.graph, &run.report);
    assert!(
        findings.iter().all(|f| f.kind != FindingKind::FitnessRule),
        "{findings:?}"
    );
    assert!(!gate_fails(&findings, None, &ViewNotes::new()));
}

#[cfg(feature = "db")]
#[test]
fn db_build_invalid_runtime_cypher_query_returns_err_and_fails_gate() {
    let dir = make_module_project(false);
    let loaded = load_config(None, dir.path()).expect("load config");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("analyze");

    let mut cfg = run.config.clone();
    cfg.rules.cypher.push(cypher_rule(
        "broken-table-rule",
        "MATCH (x:nonexistent_table_xyz) RETURN x.name",
    ));

    let err = evaluate_fitness_rules(dir.path(), &cfg, &run.graph, &run.report)
        .expect_err("invalid runtime query must return Err");
    let err_msg = err.to_string();
    assert!(
        err_msg.contains("broken-table-rule"),
        "error should name the failing rule: {err_msg}"
    );

    // Through check_gate_findings, an evaluation error must fail the gate loudly (never pass silently).
    let gate_findings = check_gate_findings(dir.path(), &cfg, &run.graph, &run.report);
    assert!(
        gate_findings
            .iter()
            .any(|f| f.id == "fitness-unmeasured:engine:evaluation-error"
                && f.severity == Severity::Error),
        "{gate_findings:?}"
    );
    assert!(gate_fails(&gate_findings, None, &ViewNotes::new()));
}
