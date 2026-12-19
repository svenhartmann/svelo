use std::collections::BTreeSet;
use std::path::PathBuf;

use svelo_analysis::Baseline;
use svelo_core::{Config, DecisionKind, Finding, FindingKind, ReviewDecision, Severity};

use crate::check_gate::{
    ViewNotes, accepted_by_baseline, accepted_by_note, apply_fitness_baseline,
    baseline_fitness_ids, check_gate_findings, gate_fails, view_notes,
};
use crate::config::load_config;
use crate::effective::analyze_run_quiet;
use crate::fitness::evaluate_fitness_rules;
use crate::pipeline::Level;
use crate::review_register::{check_adr_gate, upsert_decision};

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fitness-functions/05")
}

#[test]
fn orchestrator_returns_empty_immediately_without_packs_or_custom_rules() {
    let root = fixture_root();
    let loaded = load_config(None, &root).expect("load default config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analyze fixture");
    let findings = evaluate_fitness_rules(&root, &loaded.config, &run.graph, &run.report).unwrap();
    assert!(findings.is_empty());
    // Default baseline serialization omits `fitness_rules` completely (byte-identical).
    let baseline = Baseline {
        schema_version: 1,
        hashes: BTreeSet::new(),
        ..Baseline::default()
    };
    let json = serde_json::to_string(&baseline).unwrap();
    assert!(!json.contains("fitness_rules"), "{json}");
}

#[test]
fn clean_architecture_pack_runs_through_check_gate_and_baseline_ratchet() {
    let root = fixture_root();
    let loaded = load_config(None, &root).expect("load default config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analyze fixture");
    let cfg: Config = toml::from_str(
        r#"
[rules]
packs = ["clean-architecture@1"]
[rules.pack_overrides]
disabled = ["clean-architecture/domain-cohesion", "clean-architecture/ui-no-direct-sql"]
"#,
    )
    .expect("parse config");

    let mut findings = check_gate_findings(&root, &cfg, &run.graph, &run.report);
    let violation = findings
        .iter()
        .find(|f| {
            f.kind == FindingKind::FitnessRule
                && f.id
                    .starts_with("fitness:clean-architecture/domain-isolation:")
        })
        .expect("domain-isolation violation")
        .clone();
    assert_eq!(violation.severity, Severity::Error);
    assert!(gate_fails(&findings, None, &ViewNotes::new()));

    // Non-suppressible diagnostics (e.g. empty scope for application/ui) are excluded from baseline_fitness_ids.
    let recorded = baseline_fitness_ids(&findings);
    assert!(recorded.contains(&violation.id));
    assert!(
        recorded
            .iter()
            .all(|id| !id.starts_with("fitness-empty-scope:"))
    );
    assert!(
        recorded
            .iter()
            .all(|id| !id.starts_with("fitness-unmeasured:"))
    );

    // Baseline suppresses recorded `fitness:*` violations and reports fixed entries as Severity::Info.
    let mut baseline = Baseline {
        schema_version: 1,
        fitness_rules: recorded,
        ..Baseline::default()
    };
    baseline
        .fitness_rules
        .insert("fitness:old-rule:deadbeef".into());
    assert!(accepted_by_baseline(Some(&baseline), &violation));

    apply_fitness_baseline(&mut findings, Some(&baseline));
    assert!(!findings.iter().any(|f| f.id == violation.id));
    let fixed_note = findings
        .iter()
        .find(|f| f.id == "fitness:old-rule:deadbeef")
        .expect("fixed baseline note");
    assert_eq!(fixed_note.severity, Severity::Info);
    assert!(!gate_fails(&findings, Some(&baseline), &ViewNotes::new()));

    // Unmeasured findings are NEVER accepted by baseline, even if manually inserted.
    let unmeasured = Finding {
        kind: FindingKind::FitnessRule,
        id: "fitness-unmeasured:domain-cohesion:typescript".into(),
        severity: Severity::Error,
        message: Some("unmeasured".into()),
        evidence: vec![],
        nodes: vec![],
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: vec![],
    };
    let mut rigged = Baseline {
        schema_version: 1,
        ..Baseline::default()
    };
    rigged.fitness_rules.insert(unmeasured.id.clone());
    assert!(!accepted_by_baseline(Some(&rigged), &unmeasured));
    assert!(gate_fails(&[unmeasured], Some(&rigged), &ViewNotes::new()));
}

#[test]
fn accept_risk_on_fitness_finding_always_requires_adr_link_and_respects_expiry() {
    let dir = tempfile::tempdir().unwrap();
    // Explicitly false `adr_required_on_accept_risk` must NOT waive ADR requirement for `fitness:*`!
    std::fs::write(
        dir.path().join("svelo.toml"),
        "[review]\nadr_required_on_accept_risk = false\n[rules]\npacks = [\"clean-architecture\"]\n",
    )
    .unwrap();

    let finding = Finding {
        kind: FindingKind::FitnessRule,
        id: "fitness:domain-no-infra:abcdef".into(),
        severity: Severity::Error,
        message: Some("violation".into()),
        evidence: vec![],
        nodes: vec!["domain/a.ts".into(), "infra/b.ts".into()],
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: vec![],
    };
    let mut decision = ReviewDecision {
        id: "d1".into(),
        finding_ref: finding.id.clone(),
        decision: DecisionKind::AcceptRisk,
        adr_link: None,
        note: "legacy bridge".into(),
        author: "alice".into(),
        ts: "2026-12-08T12:00:00Z".into(),
        finding_fingerprint: None,
        expires_on: None,
        links: vec![],
    };

    // 1. Register gate rejects AcceptRisk on fitness:* without adr_link even when review flag is false.
    let err = check_adr_gate(dir.path(), std::slice::from_ref(&decision))
        .expect_err("must reject missing adr_link");
    assert!(err.to_string().contains("adr_link"), "{err}");

    // 2. Hand-edited note without adr_link cannot silence `accepted_by_note`.
    let mut notes = ViewNotes::new();
    notes.insert(finding.id.clone(), decision.clone());
    assert!(!accepted_by_note(&notes, &finding));
    assert!(gate_fails(std::slice::from_ref(&finding), None, &notes));

    // 3. Adding non-empty adr_link passes `check_adr_gate` and silences gate via `view_notes`.
    decision.adr_link = Some("docs/adr/0099-legacy-bridge.md".into());
    check_adr_gate(dir.path(), std::slice::from_ref(&decision)).expect("valid with adr_link");
    upsert_decision(dir.path(), decision.clone()).expect("save register");
    let cfg: Config = toml::from_str("[rules]\npacks = [\"clean-architecture\"]\n").unwrap();
    let loaded_notes = view_notes(dir.path(), &cfg).expect("load notes");
    assert!(accepted_by_note(&loaded_notes, &finding));
    assert!(!gate_fails(
        std::slice::from_ref(&finding),
        None,
        &loaded_notes
    ));

    // 4. Expired note re-arms the gate.
    let mut expired = decision;
    expired.expires_on = Some("2020-01-01".into());
    let mut expired_notes = ViewNotes::new();
    expired_notes.insert(finding.id.clone(), expired);
    assert!(!accepted_by_note(&expired_notes, &finding));
    assert!(gate_fails(
        std::slice::from_ref(&finding),
        None,
        &expired_notes
    ));
}
