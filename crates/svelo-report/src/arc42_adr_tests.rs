//! Fail-first unit tests for arc42 Chapter 9 ADR enforcement/drift table
//! rendering (`arc42_adr.rs` + `arc42_chapters.rs`, Ticket 07).

use std::collections::BTreeMap;

use serde_json::{Value, json};
use svelo_core::{
    ADR_DRIFT_SCHEMA_VERSION, AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrDriftSummary,
    AdrGuardAssessment, AdrGuardKind, AdrGuardStatus, CallAnalysis, Config, DocLang, Report,
    ServiceTopology, Status, Summary,
};

use crate::arc42::render_arc42;
use crate::arc42_blocks::{Arc42Blocks, Arc42Inputs};
use crate::test_graphs::sample_graph;

fn render_ch9(config: &Config, insights: &Value, lang: DocLang) -> String {
    let graph = sample_graph();
    let report = Report {
        schema_version: 1,
        semantic: None,
        review_kpis: None,
        summary: Summary {
            nodes: 5,
            edges: 6,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: Default::default(),
        findings: Vec::new(),
        metrics: Default::default(),
    };
    let doc = render_arc42(Arc42Inputs {
        source_graph: &graph,
        view: &graph,
        report: &report,
        config,
        calls: &CallAnalysis::default(),
        services: &ServiceTopology::default(),
        insights,
        source_paths: &BTreeMap::new(),
        blocks: &Arc42Blocks::default(),
        goals: &[],
        lang,
    });
    doc.chapters
        .into_iter()
        .find(|c| c.number == 9)
        .expect("chapter 9 must exist")
        .markdown
}

fn adr_item(
    id: &str,
    title: &str,
    decision_status: &str,
    status: AdrDriftStatus,
    guard: Option<(&str, AdrGuardKind, &str, AdrGuardStatus)>,
) -> AdrAssessment {
    let guards = guard
        .map(|(g, kind, target, g_status)| {
            vec![AdrGuardAssessment {
                guard: g.into(),
                kind,
                target: target.into(),
                status: g_status,
                finding_ids: vec![],
                reason: None,
            }]
        })
        .unwrap_or_default();
    AdrAssessment {
        id: id.into(),
        title: title.into(),
        decision_status: decision_status.into(),
        status,
        guards,
    }
}

fn sample_adr_drift_report() -> AdrDriftReport {
    use AdrDriftStatus as D;
    use AdrGuardKind as K;
    use AdrGuardStatus as G;
    AdrDriftReport {
        schema_version: ADR_DRIFT_SCHEMA_VERSION,
        summary: AdrDriftSummary {
            total: 5,
            enforced: 1,
            drifted: 1,
            paper_adr: 1,
            unmeasured: 1,
            superseded: 1,
        },
        decisions: vec![
            adr_item(
                "ADR-0001",
                "Domain isolation",
                "accepted",
                D::Enforced,
                Some(("layer:domain", K::Layer, "domain", G::Enforced)),
            ),
            adr_item(
                "ADR-0002",
                "No UI|DB <script>\nforged",
                "accepted",
                D::Drifted,
                Some((
                    "dep:no-ui-to-db",
                    K::DependencyRule,
                    "no-ui-to-db",
                    G::Violated,
                )),
            ),
            adr_item(
                "ADR-0003",
                "Cypher constraint",
                "accepted",
                D::Unmeasured,
                Some((
                    "cypher:no-god-module",
                    K::CypherRule,
                    "no-god-module",
                    G::Unmeasured,
                )),
            ),
            adr_item("ADR-0004", "Manual naming", "accepted", D::PaperAdr, None),
            adr_item(
                "ADR-0005",
                "Legacy persistence",
                "superseded",
                D::Superseded,
                None,
            ),
        ],
    }
}

#[test]
fn empty_or_absent_adr_drift_leaves_chapter_9_byte_identical() {
    let empty_drift = AdrDriftReport {
        schema_version: ADR_DRIFT_SCHEMA_VERSION,
        summary: AdrDriftSummary::default(),
        decisions: vec![],
    };
    let with_empty = json!({ "adr_drift": empty_drift });
    let absent = json!({});
    let cfg = Config::default();

    for lang in [DocLang::En, DocLang::De] {
        let base = render_ch9(&cfg, &absent, lang);
        let empty = render_ch9(&cfg, &with_empty, lang);
        assert_eq!(
            base, empty,
            "empty adr_drift must leave chapter 9 byte-identical ({lang:?})"
        );
        assert!(
            !base.contains("| ---"),
            "no ADR table when decisions are empty ({lang:?}): {base}"
        );
    }
}

#[test]
fn chapter_9_renders_adr_enforcement_table_bilingually_with_escaping() {
    let insights = json!({ "adr_drift": sample_adr_drift_report() });
    let cfg = Config::default();
    let en = render_ch9(&cfg, &insights, DocLang::En);
    let de = render_ch9(&cfg, &insights, DocLang::De);

    assert_ne!(en, de, "chapter 9 ADR section must be localized");

    for (label, md) in [("en", &en), ("de", &de)] {
        let lines: Vec<&str> = md.lines().collect();
        let sep_idx = lines
            .iter()
            .position(|line| line.starts_with("| ---"))
            .unwrap_or_else(|| panic!("missing Markdown table in {label} ch9:\n{md}"));
        assert!(
            lines.get(sep_idx + 1).is_some_and(|l| l.starts_with('|')),
            "table separator must be followed by data rows in {label} ch9:\n{md}"
        );
        for needle in [
            "ADR-0001",
            "ADR-0002",
            "ADR-0003",
            "ADR-0004",
            "ADR-0005",
            "layer:domain",
            "dep:no-ui-to-db",
            "cypher:no-god-module",
            "UI\\|DB",
            "&lt;script&gt;",
        ] {
            assert!(
                md.contains(needle),
                "missing {needle:?} in {label} ch9:\n{md}"
            );
        }
        assert!(
            !md.contains("<script>"),
            "unescaped HTML tag in {label} ch9:\n{md}"
        );
        let adr2_row = lines
            .iter()
            .find(|l| l.starts_with('|') && l.contains("ADR-0002"))
            .expect("ADR-0002 must stay on a single table row");
        assert!(
            adr2_row.contains("forged"),
            "newline inside title must collapse onto the same row: {adr2_row}"
        );
    }

    for german in ["ä", "ö", "ü", "ß", "Quelle", "Kapitel", "Keine "] {
        assert!(
            !en.contains(german),
            "German text {german:?} leaked into English ch9:\n{en}"
        );
    }
}

#[test]
fn chapter_9_adr_table_respects_excerpt_limit_when_over_30_decisions() {
    let decisions: Vec<AdrAssessment> = (1..=35)
        .map(|i| AdrAssessment {
            id: format!("ADR-{i:04}"),
            title: format!("Decision {i}"),
            decision_status: "accepted".into(),
            status: AdrDriftStatus::PaperAdr,
            guards: vec![],
        })
        .collect();
    let drift = AdrDriftReport {
        schema_version: ADR_DRIFT_SCHEMA_VERSION,
        summary: AdrDriftSummary {
            total: 35,
            paper_adr: 35,
            ..Default::default()
        },
        decisions,
    };
    let insights = json!({ "adr_drift": drift });
    let cfg = Config::default();

    let en = render_ch9(&cfg, &insights, DocLang::En);
    assert!(en.contains("ADR-0001") && en.contains("ADR-0030"), "{en}");
    assert!(!en.contains("ADR-0031"), "must cap table at 30 rows:\n{en}");
    assert!(
        en.contains("30 of 35"),
        "missing English excerpt note:\n{en}"
    );

    let de = render_ch9(&cfg, &insights, DocLang::De);
    assert!(de.contains("ADR-0001") && de.contains("ADR-0030"), "{de}");
    assert!(!de.contains("ADR-0031"), "must cap table at 30 rows:\n{de}");
    assert!(
        de.contains("30 von 35"),
        "missing German excerpt note:\n{de}"
    );
}

#[test]
fn malformed_adr_drift_insight_fails_closed_without_panicking() {
    let cfg = Config::default();
    let base = render_ch9(&cfg, &json!({}), DocLang::En);
    let malformed = render_ch9(&cfg, &json!({ "adr_drift": "invalid" }), DocLang::En);
    assert_eq!(base, malformed);
}

#[test]
fn chapter_9_caps_rendered_guards_per_row_with_overflow_count() {
    let make_guards = |count: usize| -> Vec<AdrGuardAssessment> {
        (1..=count)
            .map(|i| AdrGuardAssessment {
                guard: format!("layer:g{i:02}"),
                kind: AdrGuardKind::Layer,
                target: format!("g{i:02}"),
                status: AdrGuardStatus::Enforced,
                finding_ids: vec![],
                reason: None,
            })
            .collect()
    };
    let drift = AdrDriftReport {
        schema_version: ADR_DRIFT_SCHEMA_VERSION,
        summary: AdrDriftSummary {
            total: 2,
            enforced: 2,
            ..Default::default()
        },
        decisions: vec![
            AdrAssessment {
                id: "ADR-0001".into(),
                title: "Over guard cap".into(),
                decision_status: "accepted".into(),
                status: AdrDriftStatus::Enforced,
                guards: make_guards(20),
            },
            AdrAssessment {
                id: "ADR-0002".into(),
                title: "Exact guard cap".into(),
                decision_status: "accepted".into(),
                status: AdrDriftStatus::Enforced,
                guards: make_guards(12),
            },
        ],
    };
    let insights = json!({ "adr_drift": drift });
    let cfg = Config::default();
    for lang in [DocLang::En, DocLang::De] {
        let md = render_ch9(&cfg, &insights, lang);
        let row1 = md
            .lines()
            .find(|l| l.starts_with('|') && l.contains("ADR-0001"))
            .expect("missing ADR-0001 row");
        assert!(row1.contains("`layer:g01`"), "{row1}");
        assert!(row1.contains("`layer:g12`"), "{row1}");
        assert!(!row1.contains("layer:g13"), "must cap at 12 guards: {row1}");
        assert!(!row1.contains("layer:g20"), "must cap at 12 guards: {row1}");
        assert!(row1.contains("(+8)"), "missing (+8) overflow note: {row1}");
        let row2 = md
            .lines()
            .find(|l| l.starts_with('|') && l.contains("ADR-0002"))
            .expect("missing ADR-0002 row");
        assert!(row2.contains("`layer:g12`"), "{row2}");
        assert!(!row2.contains("(+"), "12 guards must not overflow: {row2}");
    }
}
