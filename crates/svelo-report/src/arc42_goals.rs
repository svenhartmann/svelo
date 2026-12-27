//! arc42 chapters 1 and 10: declared quality goals and their assessment
//! (docs/adr/0003-quality-goal-assessment.md). The escape function comes
//! from `arc42.rs`, which calls this module; importing it back would close
//! a file cycle.

use std::collections::HashMap;
use std::fmt::Write;
use svelo_core::{ArchitectureGoal, Config, DocLang, GoalAssessment, GoalStatus};

use crate::arc42_text::fill;

type Cell = fn(&str) -> String;

const FINDING_IDS: usize = 30;
const BREACH_LIMIT: usize = 30;
const MAX_BREACH_CHARS: usize = 512;

fn status(l: DocLang, status: GoalStatus) -> &'static str {
    match status {
        GoalStatus::Unclassified => l.pick("No characteristic given", "Kein Merkmal angegeben"),
        GoalStatus::NotAssessable => l.pick("Not assessable", "Nicht bewertbar"),
        GoalStatus::NoEvidence => l.pick("No evidence", "Keine Belege"),
        GoalStatus::Findings => l.pick("Findings", "Befunde"),
        GoalStatus::NoFindings => l.pick(
            "No findings from the available sources",
            "Keine Befunde aus den verfügbaren Quellen",
        ),
    }
}

fn not_given(l: DocLang) -> &'static str {
    l.pick("not given", "nicht angegeben")
}

fn attribute(l: DocLang, goal: &ArchitectureGoal) -> String {
    let effective = goal
        .attribute
        .or_else(|| goal.sub_attribute.map(|s| s.parent()));
    match (effective, goal.sub_attribute) {
        (Some(attr), Some(sub)) => format!("{} / {}", attr.as_str(), sub.as_str()),
        (Some(attr), None) => attr.as_str().into(),
        (None, _) => not_given(l).into(),
    }
}

fn is_line_sep(ch: char) -> bool {
    matches!(
        ch,
        '\r' | '\n' | '\t' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

fn clean_cell(cell: Cell, text: &str) -> String {
    if !text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return cell(text);
    }
    let cleaned: String = text
        .chars()
        .take(MAX_BREACH_CHARS + 1)
        .filter_map(|c| {
            if is_line_sep(c) {
                Some(' ')
            } else if c.is_control() {
                None
            } else {
                Some(c)
            }
        })
        .collect();
    cell(&cleaned)
}

fn sanitize_text(text: &str, in_code: bool) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_BREACH_CHARS));
    let mut chars = text.chars();
    for ch in chars.by_ref().take(MAX_BREACH_CHARS) {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '`' if in_code => out.push('\''),
            c if is_line_sep(c) => out.push(' '),
            c if c.is_control() => {}
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '|' | '~' | '!' | '#' if !in_code => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    if chars.next().is_some() {
        out.push_str(" […]");
    }
    out
}

fn scope(l: DocLang, goal: &ArchitectureGoal, cell: Cell) -> String {
    if goal.scope.is_empty() {
        l.pick("Whole system", "Gesamtsystem").into()
    } else {
        clean_cell(cell, &goal.scope.join(", "))
    }
}

fn assessment_index(goals: &[GoalAssessment]) -> HashMap<&str, &GoalAssessment> {
    let mut map = HashMap::with_capacity(goals.len());
    for a in goals {
        map.entry(a.goal.as_str()).or_insert(a);
    }
    map
}

/// Chapter 1 rows: goal, priority, rationale, characteristic, scope, status.
pub(crate) fn goal_rows(
    l: DocLang,
    config: &Config,
    goals: &[GoalAssessment],
    limit: usize,
    cell: Cell,
) -> Vec<String> {
    let by_name = assessment_index(goals);
    config
        .architecture
        .goals
        .iter()
        .take(limit)
        .map(|g| {
            format!(
                "| {} | {} | {} | {} | {} | {} |",
                clean_cell(cell, &g.name),
                clean_cell(cell, &g.priority),
                clean_cell(cell, &g.rationale),
                attribute(l, g),
                scope(l, g, cell),
                by_name
                    .get(g.name.as_str())
                    .map_or(l.pick("unknown", "unbekannt"), |a| status(l, a.status))
            )
        })
        .collect()
}

/// Chapter 10: one block per goal with scenario, linked findings and evidence.
pub(crate) fn assessment_section(
    l: DocLang,
    config: &Config,
    goals: &[GoalAssessment],
    limit: usize,
    cell: Cell,
) -> String {
    let mut out = String::from(l.pick(
        "### Assessment of the quality goals\n\nSource: `architecture.goals` with a characteristic after ISO/IEC 25010 and a fixed mapping of findings and evidence sources (ADR 0003). The status describes the available evidence, not whether a goal is met. Reasons and gaps per goal: MCP `architecture_context` (`goal_assessment`).\n\n",
        "### Bewertung der Qualitätsziele\n\nQuelle: `architecture.goals` mit Merkmal nach ISO/IEC 25010 und feste Zuordnung von Befunden und Belegquellen (ADR 0003). Der Status beschreibt die verfügbaren Belege, nicht die Erfüllung eines Ziels. Gründe und Lücken je Ziel: MCP `architecture_context` (`goal_assessment`).\n\n",
    ));
    if config.architecture.goals.is_empty() {
        out.push_str(l.pick(
            "No quality goals declared.\n\n",
            "Keine Qualitätsziele deklariert.\n\n",
        ));
    }
    let head = l.pick(
        "#### {}\n\n- Characteristic: {} · scope: {} · priority: {}",
        "#### {}\n\n- Merkmal: {} · Umfang: {} · Priorität: {}",
    );
    let given = |text: &str| {
        if text.trim().is_empty() {
            not_given(l).into()
        } else {
            clean_cell(cell, text)
        }
    };
    let by_name = assessment_index(goals);
    for goal in config.architecture.goals.iter().take(limit) {
        let _ = writeln!(
            out,
            "{}",
            fill(
                head,
                &[
                    &clean_cell(cell, &goal.name),
                    &attribute(l, goal),
                    &scope(l, goal, cell),
                    &given(&goal.priority),
                ]
            )
        );
        let _ = writeln!(
            out,
            "- {}: {}",
            l.pick("Scenario", "Szenario"),
            given(&goal.scenario)
        );
        if let Some(a) = by_name.get(goal.name.as_str()) {
            evidence_lines(l, &mut out, a);
        }
        out.push('\n');
    }
    out
}

/// Chapter 1 questions for goals without a characteristic.
pub(crate) fn goal_questions(l: DocLang, config: &Config, cell: Cell) -> Vec<String> {
    let text = l.pick(
        "Give the ISO/IEC 25010 characteristic of the quality goal “{}” (`attribute`).",
        "Merkmal nach ISO/IEC 25010 für das Qualitätsziel „{}“ angeben (`attribute`).",
    );
    config
        .architecture
        .goals
        .iter()
        .filter(|g| g.attribute.is_none() && g.sub_attribute.is_none())
        .map(|g| fill(text, &[&clean_cell(cell, &g.name)]))
        .collect()
}

fn finding_lines(l: DocLang, out: &mut String, a: &GoalAssessment) {
    if a.findings.is_empty() {
        return;
    }
    let ids: Vec<_> = a
        .findings
        .iter()
        .take(FINDING_IDS)
        .map(|id| format!("`{}`", sanitize_text(id, true)))
        .collect();
    let more = a.findings.len().saturating_sub(FINDING_IDS);
    let rest = if more > 0 {
        fill(l.pick(" and {} more", " und {} weitere"), &[&more])
    } else {
        String::new()
    };
    let by_severity: Vec<_> = a
        .finding_count_by_severity
        .iter()
        .map(|(severity, n)| format!("{} {n}", sanitize_text(severity, false)))
        .collect();
    let _ = writeln!(
        out,
        "- {} ({}; {}): {}{rest}",
        l.pick("Findings", "Befunde"),
        a.findings.len(),
        by_severity.join(", "),
        ids.join(", ")
    );
}

fn breach_lines(l: DocLang, out: &mut String, a: &GoalAssessment) {
    if a.threshold_breaches.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "- {} ({}):",
        l.pick("Threshold breaches", "Schwellenwert-Verstöße"),
        a.threshold_breaches.len()
    );
    let limit_word = l.pick("limit", "Grenzwert");
    for b in a.threshold_breaches.iter().take(BREACH_LIMIT) {
        let _ = writeln!(
            out,
            "  - {} ({} vs. {limit_word} {}): {}",
            sanitize_text(&b.metric, false),
            b.actual,
            b.limit,
            sanitize_text(&b.message, false)
        );
    }
    let more = a.threshold_breaches.len().saturating_sub(BREACH_LIMIT);
    if more > 0 {
        let rest = fill(l.pick("… and {} more", "… und {} weitere"), &[&more]);
        let _ = writeln!(out, "  - {rest}");
    }
}

fn evidence_lines(l: DocLang, out: &mut String, a: &GoalAssessment) {
    let _ = writeln!(out, "- Status: **{}**", status(l, a.status));
    finding_lines(l, out, a);
    breach_lines(l, out, a);
    if !a.kpis.is_empty() {
        let kpis: Vec<_> = a
            .kpis
            .iter()
            .map(|k| format!("{} {}", k.name, k.value))
            .collect();
        let _ = writeln!(
            out,
            "- {}: {}",
            l.pick("Metrics (project-wide)", "Kennzahlen (projektweit)"),
            kpis.join(", ")
        );
    }
    if !a.evidence_sources.is_empty() {
        let sources: Vec<_> = a
            .evidence_sources
            .iter()
            .map(|s| {
                let state = match s.present {
                    true => l.pick("present", "vorhanden"),
                    false => l.pick("missing", "fehlt"),
                };
                format!("`{}` {state}", s.source.as_str())
            })
            .collect();
        let _ = writeln!(
            out,
            "- {}: {}",
            l.pick("Evidence sources", "Belegquellen"),
            sources.join(", ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc42_text::cell as prod_cell;
    use svelo_core::{
        EvidenceSource, GoalEvidenceSource, GoalThresholdBreach, QualityAttribute,
        QualitySubAttribute,
    };
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    fn cell(text: &str) -> String {
        text.replace('*', "\\*")
    }

    fn has_metric(out: &str, metric: &str) -> bool {
        out.contains(metric) || out.contains(&metric.replace('_', "\\_"))
    }

    fn has_unescaped(text: &str, needle: char) -> bool {
        let mut escaped = false;
        for ch in text.chars() {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == needle {
                return true;
            }
        }
        false
    }

    fn sample_assessment(
        goal: &ArchitectureGoal,
        status: GoalStatus,
        sources: Vec<GoalEvidenceSource>,
        threshold_breaches: Vec<GoalThresholdBreach>,
    ) -> GoalAssessment {
        GoalAssessment {
            goal: goal.name.clone(),
            priority: goal.priority.clone(),
            attribute: goal.attribute,
            sub_attribute: goal.sub_attribute,
            scope: goal.scope.clone(),
            status,
            findings: vec![],
            finding_count_by_severity: Default::default(),
            kpis: vec![],
            evidence_sources: sources,
            threshold_breaches,
            gaps: vec![],
        }
    }

    #[test]
    fn chapter_ten_links_findings_and_names_missing_scenarios_and_sources() {
        let mut config = Config::default();
        config.architecture.goals = vec![
            ArchitectureGoal {
                name: "Changeable".into(),
                attribute: Some(QualityAttribute::Maintainability),
                scope: vec!["app/**".into()],
                scenario: "A price rule ships in one day".into(),
                ..Default::default()
            },
            ArchitectureGoal {
                name: "Fast delivery".into(),
                ..Default::default()
            },
        ];
        let assessment = GoalAssessment {
            goal: "Changeable".into(),
            priority: String::new(),
            attribute: Some(QualityAttribute::Maintainability),
            sub_attribute: None,
            scope: vec!["app/**".into()],
            status: GoalStatus::Findings,
            findings: (0..35).map(|i| format!("scc-{i}")).collect(),
            finding_count_by_severity: [("error".to_string(), 35)].into(),
            kpis: vec![],
            evidence_sources: vec![GoalEvidenceSource {
                source: EvidenceSource::ReviewKpis,
                present: false,
            }],
            threshold_breaches: vec![],
            gaps: vec![],
        };
        let section = assessment_section(DocLang::De, &config, &[assessment], 30, cell);
        assert!(section.contains("- Szenario: A price rule ships in one day"));
        assert!(section.contains("- Befunde (35; error 35): `scc-0`"));
        assert!(section.contains("`scc-29` und 5 weitere"));
        assert!(!section.contains("`scc-30`"));
        assert!(section.contains("`review_kpis` fehlt"));
        assert!(section.contains("Umfang: app/\\*\\*"));
        assert!(section.contains("#### Fast delivery\n\n- Merkmal: nicht angegeben · Umfang: Gesamtsystem · Priorität: nicht angegeben\n- Szenario: nicht angegeben\n"));
        assert_eq!(
            goal_questions(DocLang::De, &config, cell),
            vec![
                "Merkmal nach ISO/IEC 25010 für das Qualitätsziel „Fast delivery“ angeben (`attribute`)."
            ]
        );
        let rows = goal_rows(DocLang::De, &config, &[], 30, cell);
        assert!(rows[1].ends_with("| nicht angegeben | Gesamtsystem | unbekannt |"));
    }

    fn goal(
        name: &str,
        attribute: Option<QualityAttribute>,
        sub_attribute: Option<QualitySubAttribute>,
    ) -> ArchitectureGoal {
        ArchitectureGoal {
            name: name.into(),
            attribute,
            sub_attribute,
            ..Default::default()
        }
    }

    fn breach(metric: &str, actual: f64, limit: f64, message: &str) -> GoalThresholdBreach {
        GoalThresholdBreach {
            metric: metric.into(),
            actual,
            limit,
            message: message.into(),
        }
    }

    fn scaling_case(
        goals_n: usize,
        breaches_m: usize,
        msg_len: usize,
    ) -> (Config, Vec<GoalAssessment>) {
        let mut cfg = Config::default();
        let msg: String = "a|b`c\u{2028}".chars().cycle().take(msg_len).collect();
        let mut assessments = Vec::with_capacity(goals_n);
        for g in 0..goals_n {
            let item = goal(
                &format!("goal{g}"),
                Some(QualityAttribute::Reliability),
                Some(QualitySubAttribute::Availability),
            );
            let breaches = (0..breaches_m)
                .map(|b| breach(&format!("bm{b:03}"), 3.5, 1.5, &msg))
                .collect();
            assessments.push(sample_assessment(
                &item,
                GoalStatus::Findings,
                vec![],
                breaches,
            ));
            cfg.architecture.goals.push(item);
        }
        (cfg, assessments)
    }

    fn assert_safe_breach_output(out: &str, more_word: &str) {
        let forbidden = [
            '\r', '\0', '\u{0007}', '\u{001b}', '\u{007f}', '\u{0085}', '\u{2028}', '\u{2029}',
        ];
        for bad in forbidden {
            assert!(!out.contains(bad), "unstripped {bad:?} in:\n{out}");
        }
        assert!(
            !out.contains("<script>") && !out.contains("[a](b)"),
            "{out}"
        );
        assert!(!out.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("## Forged") || t.starts_with("- evil") || t.starts_with("#h")
        }));
        let lines: Vec<_> = out.lines().filter(|l| l.contains("Forged")).collect();
        assert_eq!(
            lines.len(),
            1,
            "hostile breach must stay on one line:\n{out}"
        );
        assert!(
            !has_unescaped(lines[0], '|'),
            "unescaped pipe: {}",
            lines[0]
        );
        assert!(!lines[0].contains("`code`") && !lines[0].contains("bad`tick"));
        let shown = (0..100)
            .filter(|i| out.contains(&format!("bm{i:03}")))
            .count();
        assert!(
            (1..=50).contains(&shown),
            "expected bounded breaches, got {shown}"
        );
        let hidden = 100 - shown;
        assert!(out.contains(&format!("{hidden} {more_word}")), "{out}");
    }

    const NEW_SOURCES: [(EvidenceSource, bool); 11] = [
        (EvidenceSource::TrustBoundaries, true),
        (EvidenceSource::RuntimeProfile, false),
        (EvidenceSource::StaticPerformance, true),
        (EvidenceSource::ApiContracts, false),
        (EvidenceSource::DataContracts, true),
        (EvidenceSource::ResilienceSignals, false),
        (EvidenceSource::ObservabilitySignals, true),
        (EvidenceSource::PortabilitySignals, false),
        (EvidenceSource::TestabilitySignals, true),
        (EvidenceSource::QualitySarif, false),
        (EvidenceSource::HotspotProfiles, true),
    ];

    #[test]
    fn chapter_one_and_ten_render_sub_attribute_and_new_evidence_sources_en_and_de() {
        let mut config = Config::default();
        config.architecture.goals = vec![
            goal(
                "Testable",
                Some(QualityAttribute::Maintainability),
                Some(QualitySubAttribute::Testability),
            ),
            goal("FailSafeOnly", None, Some(QualitySubAttribute::FailSafe)),
            goal("LegacyPlain", Some(QualityAttribute::Reliability), None),
            goal("UnclassifiedGoal", None, None),
        ];
        let sources = NEW_SOURCES
            .iter()
            .map(|&(source, present)| GoalEvidenceSource { source, present })
            .collect();
        let assessments = vec![sample_assessment(
            &config.architecture.goals[0],
            GoalStatus::NoFindings,
            sources,
            vec![],
        )];
        for (lang, label, present_w, missing_w) in [
            (DocLang::En, "Characteristic", "present", "missing"),
            (DocLang::De, "Merkmal", "vorhanden", "fehlt"),
        ] {
            let rows = goal_rows(lang, &config, &assessments, 30, prod_cell);
            assert!(rows[0].contains("| maintainability / testability |"));
            assert!(rows[1].contains("| safety / fail_safe |"));
            assert!(rows[2].contains("| reliability |"));
            let sec = assessment_section(lang, &config, &assessments, 30, prod_cell);
            assert!(sec.contains(&format!("- {label}: maintainability / testability ·")));
            assert!(sec.contains(&format!("- {label}: safety / fail_safe ·")));
            assert!(sec.contains(&format!("- {label}: reliability ·")));
            for (src, present) in NEW_SOURCES {
                let state = if present { present_w } else { missing_w };
                assert!(sec.contains(&format!("`{}` {state}", src.as_str())));
            }
            let qs = goal_questions(lang, &config, prod_cell);
            assert_eq!(qs.len(), 1, "sub_attribute-only goal needs no question");
            assert!(qs[0].contains("UnclassifiedGoal"));
        }
    }

    #[test]
    fn chapter_ten_renders_threshold_breaches_en_and_de_and_omits_when_empty() {
        let mut config = Config::default();
        config.architecture.goals = vec![
            goal(
                "Latency",
                Some(QualityAttribute::PerformanceEfficiency),
                Some(QualitySubAttribute::TimeBehaviour),
            ),
            goal("Quiet", Some(QualityAttribute::Reliability), None),
        ];
        let breaches = vec![
            breach("max_p95_latency_ms", 420.5, 250.5, "p95 latency exceeded"),
            breach("max_flaky_test_percent", 4.5, 1.5, "flaky ratio exceeded"),
        ];
        let assessments = vec![
            sample_assessment(
                &config.architecture.goals[0],
                GoalStatus::Findings,
                vec![],
                breaches,
            ),
            sample_assessment(
                &config.architecture.goals[1],
                GoalStatus::NoFindings,
                vec![],
                vec![],
            ),
        ];
        let en = assessment_section(DocLang::En, &config, &assessments, 30, prod_cell);
        assert!(en.to_lowercase().contains("threshold breach"), "{en}");
        assert!(has_metric(&en, "max_p95_latency_ms") && has_metric(&en, "max_flaky_test_percent"));
        assert!(en.contains("420.5") && en.contains("250.5"), "{en}");
        assert!(en.find("p95 latency exceeded") < en.find("flaky ratio exceeded"));
        let quiet_en = en.split("#### Quiet").nth(1).unwrap();
        assert!(!quiet_en.to_lowercase().contains("threshold"), "{quiet_en}");

        let de = assessment_section(DocLang::De, &config, &assessments, 30, prod_cell);
        assert!(de.to_lowercase().contains("schwellenwert"), "{de}");
        assert!(!de.to_lowercase().contains("threshold breach"), "{de}");
        assert!(
            de.contains("420.5") && de.contains("p95 latency exceeded"),
            "{de}"
        );
        let quiet_de = de.split("#### Quiet").nth(1).unwrap();
        assert!(
            !quiet_de.to_lowercase().contains("schwellenwert"),
            "{quiet_de}"
        );
    }

    #[test]
    fn chapter_ten_escapes_untrusted_breaches_and_bounds_oversized_list() {
        let mut config = Config::default();
        config.architecture.goals = vec![
            goal("Adversarial", Some(QualityAttribute::Security), None),
            goal("Flood", Some(QualityAttribute::Reliability), None),
        ];
        let hostile = breach(
            "m|bad`tick\n#h\u{2028}x\u{2029}y\u{0085}z\u{001b}w\0",
            4.5,
            1.5,
            "msg|pipe `code` <script>x</script> [a](b)\n## Forged\r\n- evil\u{2028}L\u{2029}P\u{0085}N\u{0007}\u{007f}",
        );
        let flood: Vec<_> = (0..100)
            .map(|i| breach(&format!("bm{i:03}"), 2.5, 1.5, &format!("exceeded {i}")))
            .collect();
        let assessments = vec![
            sample_assessment(
                &config.architecture.goals[0],
                GoalStatus::Findings,
                vec![],
                vec![hostile],
            ),
            sample_assessment(
                &config.architecture.goals[1],
                GoalStatus::Findings,
                vec![],
                flood,
            ),
        ];
        for (lang, more_word) in [(DocLang::En, "more"), (DocLang::De, "weitere")] {
            let out = assessment_section(lang, &config, &assessments, 30, prod_cell);
            assert_safe_breach_output(&out, more_word);
        }
    }

    #[test]
    fn chapter_ten_breach_rendering_scales_linearly_in_count_and_length() {
        let (cfg_s, as_s) = scaling_case(8, 8, 32);
        let (cfg_l, as_l) = scaling_case(16, 16, 32);
        assert!(assessment_section(DocLang::En, &cfg_s, &as_s, 30, prod_cell).contains("bm000"));
        let run = |c: &Config, a: &[GoalAssessment]| {
            drop(std::hint::black_box(assessment_section(
                DocLang::En,
                c,
                a,
                30,
                prod_cell,
            )))
        };
        let (small, large) = fastest_pair(3, || run(&cfg_s, &as_s), || run(&cfg_l, &as_l));
        assert!(small >= MIN_SMALL_SECS, "small {small}s");
        assert!(large / small < 8.0, "G*B ratio {:.2}x", large / small);

        let (cfg_ls, as_ls) = scaling_case(4, 4, 1_500);
        let (cfg_ll, as_ll) = scaling_case(4, 4, 3_000);
        let (s_len, l_len) = fastest_pair(3, || run(&cfg_ls, &as_ls), || run(&cfg_ll, &as_ll));
        assert!(s_len >= MIN_SMALL_SECS, "s_len {s_len}s");
        assert!(l_len / s_len < 3.5, "length ratio {:.2}x", l_len / s_len);
    }

    #[test]
    fn chapter_ten_escapes_untrusted_finding_ids_and_severities_while_preserving_clean_output() {
        let g_adv = goal("AdvFind", Some(QualityAttribute::Security), None);
        let g_ok = goal("CleanFind", Some(QualityAttribute::Maintainability), None);
        let mut config = Config::default();
        config.architecture.goals = vec![g_adv.clone(), g_ok.clone()];
        let mut adv = sample_assessment(&g_adv, GoalStatus::Findings, vec![], vec![]);
        adv.findings = vec![
            "\n\n<!-- svelo:arc42:10:end -->\n<script>alert(1)</script>\u{2028}\x1b[31m".into(),
            "tick`break\r\n\u{0085}\u{0007}\u{007f}\u{009b}end".into(),
            "x".repeat(2_500),
        ];
        adv.finding_count_by_severity = [
            (
                "HIGH <script>x</script>\n<!-- svelo:arc42:10:end -->\u{2029}".into(),
                1,
            ),
            ("S".repeat(2_500), 2),
            ("bad\r\x1b\u{0085}\u{007f}`[a](b)".into(), 3),
        ]
        .into();
        let mut clean = sample_assessment(&g_ok, GoalStatus::Findings, vec![], vec![]);
        clean.findings = vec!["scc-1".into(), "fitness:rule:abc".into()];
        clean.finding_count_by_severity = [("error".into(), 1), ("warning".into(), 1)].into();
        let assessments = vec![adv, clean];
        let bads = "\r\0\u{0007}\u{001b}\u{007f}\u{0085}\u{009b}\u{2028}\u{2029}";
        for (lang, pfx) in [(DocLang::En, "- Findings"), (DocLang::De, "- Befunde")] {
            let out = assessment_section(lang, &config, &assessments, 30, prod_cell);
            assert!(!out.chars().any(|c| bads.contains(c)), "ctrl in:\n{out}");
            assert!(!out.contains("<script>"), "raw script:\n{out}");
            assert!(
                !out.contains("<!-- svelo:arc42:10:end -->"),
                "marker:\n{out}"
            );
            assert!(!out.contains("[a](b)"), "link:\n{out}");
            let blk = out.split("#### AdvFind\n").nth(1).unwrap();
            let blk = blk.split("#### CleanFind").next().unwrap();
            assert_eq!(blk.lines().count(), 6, "multiline:\n{blk}");
            let line = blk.lines().find(|l| l.starts_with(pfx)).unwrap();
            assert!(!line.contains("tick`break"), "backtick:\n{line}");
            assert!(line.len() < 1_800, "unbounded ({}):\n{line}", line.len());
            let want = format!("{pfx} (2; error 1, warning 1): `scc-1`, `fitness:rule:abc`\n");
            assert!(out.contains(&want), "clean drifted:\n{out}");
        }
    }
}
