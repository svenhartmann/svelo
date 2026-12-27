//! Independent red tests for quality-goal CI gate (`goal_gate_findings`,
//! baseline ratchet, ADR-linked accept-risk, adversarial slugs, and linear
//! scaling). Imports sibling modules directly to avoid a `lib.rs` file cycle.

use std::collections::{BTreeMap, BTreeSet};

use svelo_analysis::Baseline;
use svelo_core::{
    ArchitectureGoal, Config, DecisionKind, Finding, FindingKind, GoalThresholds, Graph,
    QualityAttribute, Report, ReviewDecision, Severity, Status, Summary,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::check_gate::{
    ViewNotes, accepted_by_baseline, accepted_by_note, apply_goal_baseline, baseline_goal_ids,
    check_gate_findings_in, gate_fails, goal_gate_findings, view_notes,
};
use crate::quality_goals::quality_goal_assessment;
use crate::review_register::{check_adr_gate, upsert_decision};

fn empty_graph() -> Graph {
    Graph {
        schema_version: 1,
        root: String::new(),
        nodes: vec![],
        edges: vec![],
        semantic: None,
        review_kpis: None,
    }
}

fn cycle_finding(id: &str, nodes: &[&str]) -> Finding {
    Finding {
        kind: FindingKind::Cycle,
        id: id.into(),
        severity: Severity::Error,
        message: Some(format!("cycle {id}")),
        evidence: vec![],
        nodes: nodes.iter().map(|n| (*n).into()).collect(),
        edge_count: 1,
        cycles_sampled: 1,
        sampling: None,
        suggested_cuts: vec![],
    }
}

fn report_with(findings: Vec<Finding>) -> Report {
    Report {
        schema_version: 1,
        summary: Summary {
            nodes: 2,
            edges: 1,
            sccs: 1,
            largest_scc: 2,
            layer_violations: 0,
            status: Status::Fail,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: BTreeMap::new(),
        findings,
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: None,
    }
}

fn goal(name: &str, attr: QualityAttribute, enforce: bool) -> ArchitectureGoal {
    ArchitectureGoal {
        name: name.into(),
        attribute: Some(attr),
        enforce,
        ..Default::default()
    }
}

#[test]
fn unenforced_goals_emit_zero_findings_and_keep_check_gate_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let report = report_with(vec![cycle_finding("scc-1", &["src/a.rs", "src/b.rs"])]);
    let graph = empty_graph();

    let baseline_cfg = Config::default();
    let mut unenforced_cfg = Config::default();
    unenforced_cfg.architecture.goals.push(goal(
        "Core Maintainability",
        QualityAttribute::Maintainability,
        false,
    ));

    let goal_findings = goal_gate_findings(dir.path(), &unenforced_cfg, &graph, &report, false);
    assert!(goal_findings.is_empty(), "{goal_findings:?}");

    let without_goals = check_gate_findings_in(dir.path(), &baseline_cfg, &graph, &report, None);
    let with_unenforced =
        check_gate_findings_in(dir.path(), &unenforced_cfg, &graph, &report, None);
    assert_eq!(with_unenforced, without_goals);
}

#[test]
fn enforced_goal_with_finding_and_breach_emits_deterministic_quality_goal_errors() {
    let dir = tempfile::tempdir().unwrap();
    let report = report_with(vec![cycle_finding("scc-1", &["src/a.rs", "src/b.rs"])]);
    let graph = empty_graph();

    let mut cfg = Config::default();
    let mut enforced = goal("Low Coupling!", QualityAttribute::Maintainability, true);
    enforced.thresholds = GoalThresholds {
        max_findings: Some(0),
        ..Default::default()
    };
    cfg.architecture.goals.push(enforced);
    cfg.architecture.goals.push(goal(
        "Unenforced Maintainability",
        QualityAttribute::Maintainability,
        false,
    ));

    let first = goal_gate_findings(dir.path(), &cfg, &graph, &report, false);
    let second = goal_gate_findings(dir.path(), &cfg, &graph, &report, false);
    assert_eq!(first, second, "deterministic output");
    assert_eq!(first.len(), 2, "1 finding + 1 threshold breach: {first:?}");
    assert!(
        first
            .iter()
            .all(|f| f.kind == FindingKind::QualityGoal && f.severity == Severity::Error)
    );
    assert!(
        first.iter().all(|f| f.id.starts_with("goal:low-coupling:")),
        "{first:?}"
    );
    assert!(
        first.iter().any(|f| f.id == "goal:low-coupling:scc-1"),
        "{first:?}"
    );
    assert!(first.iter().any(|f| f.id.contains("findings")), "{first:?}");
    for finding in &first {
        let msg = finding.message.as_deref().expect("message");
        assert!(msg.contains("Low Coupling!"), "{msg}");
        assert!(msg.contains("maintainability"), "{msg}");
    }
    assert!(
        !first
            .iter()
            .any(|f| f.id.contains("unenforced-maintainability")),
        "unenforced goal must stay silent when fail_all_goals=false"
    );

    let via_check_gate = check_gate_findings_in(dir.path(), &cfg, &graph, &report, None);
    assert_eq!(via_check_gate, first);
    assert!(gate_fails(&via_check_gate, None, &ViewNotes::new()));
}

#[test]
fn fail_all_goals_enforces_goals_even_when_enforce_is_false() {
    let dir = tempfile::tempdir().unwrap();
    let report = report_with(vec![cycle_finding("scc-1", &["src/a.rs"])]);
    let graph = empty_graph();

    let mut cfg = Config::default();
    cfg.architecture.goals.push(goal(
        "Core Maintainability",
        QualityAttribute::Maintainability,
        false,
    ));

    assert!(goal_gate_findings(dir.path(), &cfg, &graph, &report, false).is_empty());
    let enforced = goal_gate_findings(dir.path(), &cfg, &graph, &report, true);
    assert_eq!(enforced.len(), 1, "{enforced:?}");
    assert_eq!(enforced[0].kind, FindingKind::QualityGoal);
    assert_eq!(enforced[0].severity, Severity::Error);
    assert_eq!(enforced[0].id, "goal:core-maintainability:scc-1");
    assert!(gate_fails(&enforced, None, &ViewNotes::new()));
}

fn quality_goal_finding(id: &str) -> Finding {
    Finding {
        kind: FindingKind::QualityGoal,
        id: id.into(),
        severity: Severity::Error,
        message: Some(format!("Goal \"Core\" (maintainability): {id}")),
        evidence: vec![],
        nodes: vec![],
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: vec![],
    }
}

#[test]
fn baseline_ratchet_accepts_recorded_quality_goals_and_notes_fixed_ones() {
    let old = quality_goal_finding("goal:core:scc-1");
    let next = quality_goal_finding("goal:core:scc-2");
    let recorded = baseline_goal_ids(&[old.clone(), next.clone()]);
    assert_eq!(
        recorded,
        BTreeSet::from(["goal:core:scc-1".into(), "goal:core:scc-2".into()])
    );

    let baseline = Baseline {
        schema_version: 1,
        quality_goals: BTreeSet::from(["goal:core:scc-1".into(), "goal:core:gone".into()]),
        ..Baseline::default()
    };
    assert!(accepted_by_baseline(Some(&baseline), &old));
    assert!(!accepted_by_baseline(Some(&baseline), &next));

    let mut findings = vec![old.clone(), next];
    apply_goal_baseline(&mut findings, Some(&baseline));
    assert!(!findings.iter().any(|f| f.id == "goal:core:scc-1"));
    let fixed = findings
        .iter()
        .find(|f| f.id == "goal:core:gone")
        .expect("fixed note");
    assert_eq!(fixed.severity, Severity::Info);
    assert!(
        fixed
            .message
            .as_deref()
            .unwrap()
            .contains("remove it from the baseline")
    );
    assert!(gate_fails(&findings, Some(&baseline), &ViewNotes::new()));

    let mut only_old = vec![old];
    apply_goal_baseline(&mut only_old, Some(&baseline));
    assert!(!gate_fails(&only_old, Some(&baseline), &ViewNotes::new()));
}

#[test]
fn accept_risk_on_quality_goal_requires_adr_link_and_respects_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let toml_cfg = "[review]\nadr_required_on_accept_risk = false\n[[architecture.goals]]\nname = \"Core\"\nattribute = \"maintainability\"\nenforce = true\n";
    std::fs::write(dir.path().join("svelo.toml"), toml_cfg).unwrap();
    let cfg: Config = toml::from_str(toml_cfg).unwrap();

    let finding = quality_goal_finding("goal:core:scc-1");
    let mut decision = ReviewDecision {
        id: "d-goal-1".into(),
        finding_ref: finding.id.clone(),
        decision: DecisionKind::AcceptRisk,
        adr_link: None,
        note: "known legacy debt".into(),
        author: "alice".into(),
        ts: "2026-12-26T12:00:00Z".into(),
        ..Default::default()
    };

    let err = check_adr_gate(dir.path(), std::slice::from_ref(&decision))
        .expect_err("must require adr_link for goal:*");
    assert!(err.to_string().contains("adr_link"), "{err}");

    let without_adr = ViewNotes::from([(finding.id.clone(), decision.clone())]);
    assert!(!accepted_by_note(&without_adr, &finding));
    assert!(gate_fails(
        std::slice::from_ref(&finding),
        None,
        &without_adr
    ));

    decision.adr_link = Some("docs/adr/0003-quality-goal-assessment.md".into());
    check_adr_gate(dir.path(), std::slice::from_ref(&decision)).expect("valid with adr_link");
    upsert_decision(dir.path(), decision.clone()).expect("save register");
    assert!(
        view_notes(dir.path(), &Config::default())
            .unwrap()
            .is_empty()
    );
    let loaded = view_notes(dir.path(), &cfg).expect("load goal notes");
    assert!(accepted_by_note(&loaded, &finding));
    assert!(!gate_fails(std::slice::from_ref(&finding), None, &loaded));

    let mut expired = decision;
    expired.expires_on = Some("2020-01-01".into());
    let expired_notes = ViewNotes::from([(finding.id.clone(), expired)]);
    assert!(!accepted_by_note(&expired_notes, &finding));
    assert!(gate_fails(
        std::slice::from_ref(&finding),
        None,
        &expired_notes
    ));
}

#[test]
fn adversarial_goal_names_produce_safe_ids_and_do_not_recurse() {
    let dir = tempfile::tempdir().unwrap();
    let report = report_with(vec![cycle_finding("scc-1", &["src/a.rs"])]);
    let graph = empty_graph();

    let mut cfg = Config::default();
    for name in [
        "../evil\n### header",
        "A/B:C\t\x1b[31m",
        "!!!",
        "Ärger & Spaß",
    ] {
        cfg.architecture
            .goals
            .push(goal(name, QualityAttribute::Maintainability, true));
    }
    let emitted = goal_gate_findings(dir.path(), &cfg, &graph, &report, false);
    assert_eq!(emitted.len(), 4, "{emitted:?}");
    for finding in &emitted {
        assert!(finding.id.starts_with("goal:"), "{}", finding.id);
        assert!(
            !finding.id.contains(['\n', '\r', '\t', '\x1b']),
            "{}",
            finding.id
        );
        assert!(!finding.id.contains(".."), "{}", finding.id);
        assert!(finding.id.len() <= 512, "bounded id: {}", finding.id.len());
    }

    // Feeding emitted QualityGoal findings back into quality_goal_assessment must not recurse.
    let reassessed = quality_goal_assessment(dir.path(), &cfg, &graph, &emitted, None);
    for out in &reassessed {
        assert!(
            out.findings.is_empty(),
            "self-recursion: {:?}",
            out.findings
        );
    }
}

#[test]
fn goal_gate_findings_scales_linearly_on_count_and_length_axes() {
    let dir = tempfile::tempdir().unwrap();
    let graph = empty_graph();

    let build_case = |goals_n: usize, findings_m: usize, name_len: usize| {
        let mut cfg = Config::default();
        let pad = "a".repeat(name_len);
        for i in 0..goals_n {
            cfg.architecture.goals.push(goal(
                &format!("g{i}-{pad}"),
                QualityAttribute::Maintainability,
                true,
            ));
        }
        let findings: Vec<Finding> = (0..findings_m)
            .map(|j| cycle_finding(&format!("scc-{j}"), &["src/a.rs"]))
            .collect();
        (cfg, report_with(findings))
    };

    // Axis 1: 2x goals x 2x findings (4x product) stays linear in G*F.
    let (cfg_s, rep_s) = build_case(10, 15, 8);
    let (cfg_l, rep_l) = build_case(20, 30, 8);
    let (small, large) = fastest_pair(
        3,
        || {
            let out = goal_gate_findings(dir.path(), &cfg_s, &graph, &rep_s, false);
            assert_eq!(out.len(), 150);
        },
        || {
            let out = goal_gate_findings(dir.path(), &cfg_l, &graph, &rep_l, false);
            assert_eq!(out.len(), 600);
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small {small}s");
    let product_ratio = large / small;
    assert!(
        product_ratio < 8.0,
        "G*F scaling should stay linear (expected ~4x, got {product_ratio:.2}x)"
    );

    // Axis 2: single goal name length L vs 2L stays linear.
    let (cfg_ls, rep_ls) = build_case(4, 10, 1_500);
    let (cfg_ll, rep_ll) = build_case(4, 10, 3_000);
    let (s_len, l_len) = fastest_pair(
        3,
        || {
            let out = goal_gate_findings(dir.path(), &cfg_ls, &graph, &rep_ls, false);
            assert_eq!(out.len(), 40);
        },
        || {
            let out = goal_gate_findings(dir.path(), &cfg_ll, &graph, &rep_ll, false);
            assert_eq!(out.len(), 40);
        },
    );
    assert!(s_len >= MIN_SMALL_SECS, "s_len {s_len}s");
    let len_ratio = l_len / s_len;
    assert!(
        len_ratio < 3.5,
        "name-length scaling should stay linear (expected ~2x, got {len_ratio:.2}x)"
    );
}

#[test]
fn goal_gate_cap_stops_early_without_cloning_excess_findings() {
    let dir = tempfile::tempdir().unwrap();
    let graph = empty_graph();
    let heavy_nodes: Vec<String> = (0..64)
        .map(|i| format!("src/mod_{i:02}/{}", "x".repeat(240)))
        .collect();
    let findings: Vec<Finding> = (0..400)
        .map(|j| {
            let mut f = cycle_finding(&format!("scc-{j}"), &[]);
            f.nodes = heavy_nodes.clone();
            f
        })
        .collect();
    let report = report_with(findings);

    let make_cfg = |goals_n: usize| {
        let mut cfg = Config::default();
        for i in 0..goals_n {
            cfg.architecture.goals.push(goal(
                &format!("cap-goal-{i}"),
                QualityAttribute::Maintainability,
                true,
            ));
        }
        cfg
    };

    // 5 goals * 400 findings = 2,000 (exact cap); 40 goals * 400 = 16,000 (8x over cap).
    let cfg_cap = make_cfg(5);
    let cfg_over = make_cfg(40);
    let (small, large) = fastest_pair(
        3,
        || {
            let out = goal_gate_findings(dir.path(), &cfg_cap, &graph, &report, false);
            assert_eq!(out.len(), crate::check_gate_goals::MAX_GOAL_GATE_FINDINGS);
        },
        || {
            let out = goal_gate_findings(dir.path(), &cfg_over, &graph, &report, false);
            assert_eq!(
                out.len(),
                crate::check_gate_goals::MAX_GOAL_GATE_FINDINGS + 1
            );
            assert!(out.iter().any(|f| f.id == "goal:overflow:truncated"));
        },
    );
    assert!(small >= MIN_SMALL_SECS, "small {small}s");
    let ratio = large / small;
    assert!(
        ratio < 2.5,
        "capped emission must stop early instead of cloning excess findings (got {ratio:.2}x)"
    );
}

#[test]
fn unicode_line_separators_and_baseline_ids_are_sanitized() {
    let dir = tempfile::tempdir().unwrap();
    let graph = empty_graph();
    let mut bad_finding = cycle_finding("scc-1", &["src/a.rs"]);
    bad_finding.message = Some("bad\u{2028}### Fake\u{2029}line\u{0085}\x1b[31m".into());
    let report = report_with(vec![bad_finding]);

    let mut cfg = Config::default();
    cfg.architecture.goals.push(goal(
        "Goal\u{2028}Break\u{2029}Nel\u{0085}\x07",
        QualityAttribute::Maintainability,
        true,
    ));

    let emitted = goal_gate_findings(dir.path(), &cfg, &graph, &report, false);
    assert_eq!(emitted.len(), 1, "{emitted:?}");
    let msg = emitted[0].message.as_deref().expect("message");
    for forbidden in [
        '\n', '\r', '\x07', '\x1b', '\u{0085}', '\u{2028}', '\u{2029}',
    ] {
        assert!(
            !emitted[0].id.contains(forbidden),
            "id leaked {forbidden:?}: {}",
            emitted[0].id
        );
        assert!(
            !msg.contains(forbidden),
            "message leaked {forbidden:?}: {msg}"
        );
    }

    let baseline = Baseline {
        schema_version: 1,
        quality_goals: BTreeSet::from([
            "goal:evil\n### Forged\u{2028}\u{2029}\u{0085}\x1b[31m:id".into()
        ]),
        ..Baseline::default()
    };
    let mut findings = Vec::new();
    apply_goal_baseline(&mut findings, Some(&baseline));
    assert_eq!(findings.len(), 1, "{findings:?}");
    let fixed_msg = findings[0].message.as_deref().expect("fixed message");
    for forbidden in ['\n', '\r', '\x1b', '\u{0085}', '\u{2028}', '\u{2029}'] {
        assert!(
            !findings[0].id.contains(forbidden),
            "baseline id leaked {forbidden:?}: {:?}",
            findings[0].id
        );
        assert!(
            !fixed_msg.contains(forbidden),
            "baseline message leaked {forbidden:?}: {fixed_msg:?}"
        );
    }
}

#[test]
fn accept_risk_rejects_malformed_expiry_and_invisible_adr_links() {
    let dir = tempfile::tempdir().unwrap();
    let finding = quality_goal_finding("goal:core:scc-1");
    let base_decision = ReviewDecision {
        id: "d-sec-1".into(),
        finding_ref: finding.id.clone(),
        decision: DecisionKind::AcceptRisk,
        adr_link: Some("docs/adr/0003-quality-goal-assessment.md".into()),
        note: "waiver".into(),
        author: "alice".into(),
        ts: "2026-12-26T12:00:00Z".into(),
        ..Default::default()
    };

    for bad_date in [
        "31-12-2020",
        "TBD",
        "never",
        "2026-02-29",
        "2026-99-99",
        "+026-01-01",
    ] {
        let mut d = base_decision.clone();
        d.expires_on = Some(bad_date.into());
        let notes = ViewNotes::from([(finding.id.clone(), d.clone())]);
        assert!(
            !accepted_by_note(&notes, &finding),
            "non-ISO expires_on {bad_date:?} must fail closed"
        );
        assert!(gate_fails(std::slice::from_ref(&finding), None, &notes));
        assert!(
            check_adr_gate(dir.path(), std::slice::from_ref(&d)).is_err(),
            "check_adr_gate must reject malformed expires_on {bad_date:?}"
        );
    }

    for bad_adr in [
        "\x07",
        "\x00",
        "\x1b",
        "\u{200B}",
        "\u{FEFF}",
        "\u{2028}",
        "docs/adr/0003.md\n### Forged",
        "docs/adr/0003.md\u{200B}",
    ] {
        let mut d = base_decision.clone();
        d.adr_link = Some(bad_adr.into());
        let notes = ViewNotes::from([(finding.id.clone(), d.clone())]);
        assert!(
            !accepted_by_note(&notes, &finding),
            "control/zero-width adr_link {bad_adr:?} must fail closed"
        );
        assert!(gate_fails(std::slice::from_ref(&finding), None, &notes));
        assert!(
            check_adr_gate(dir.path(), std::slice::from_ref(&d)).is_err(),
            "check_adr_gate must reject invalid adr_link {bad_adr:?}"
        );
    }

    let mut valid_future = base_decision;
    valid_future.expires_on = Some("2099-12-31".into());
    check_adr_gate(dir.path(), std::slice::from_ref(&valid_future)).expect("valid future ISO date");
    let valid_notes = ViewNotes::from([(finding.id.clone(), valid_future)]);
    assert!(accepted_by_note(&valid_notes, &finding));
}

#[test]
fn per_goal_cap_overflow_notice_names_per_goal_limit_not_total_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = Config::default();
    cfg.architecture.goals.push(ArchitectureGoal {
        name: "Maintainability".into(),
        attribute: Some(QualityAttribute::Maintainability),
        enforce: true,
        ..Default::default()
    });
    let findings: Vec<Finding> = (0..550)
        .map(|i| cycle_finding(&format!("scc-{i:04}"), &["src/a.rs", "src/b.rs"]))
        .collect();
    let report = report_with(findings);
    let out = goal_gate_findings(dir.path(), &cfg, &empty_graph(), &report, false);
    let overflow = out
        .iter()
        .find(|f| f.id == "goal:overflow:truncated")
        .expect("overflow notice");
    let msg = overflow.message.as_deref().unwrap_or("");
    assert!(
        msg.contains("500 per goal") && msg.contains("50 additional findings omitted"),
        "expected per-goal cap notice, got: {msg}"
    );
    assert!(
        !msg.contains("2000"),
        "total cap 2000 was not reached and must not be claimed: {msg}"
    );
}
