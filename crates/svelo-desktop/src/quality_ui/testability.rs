//! Static testability section (`Section::Testability`, R5) for the Quality tab.

use std::collections::BTreeSet;

use svelo_engine::analysis::{TestabilityFinding, TestabilityReport};
use svelo_engine::core::Severity;
use svelo_engine::core::display::one_line;

use super::card::{Builder, Card, Kind, MetricItem};
use super::rows::{Scope, matches};
use crate::tab_support::Texts;

/// Status code of the static testability section.
pub fn status(report: &TestabilityReport) -> &'static str {
    if report.production_modules == 0 {
        "unavailable"
    } else {
        "ready"
    }
}

/// Findings filtered by the active scope and case-insensitive search query.
pub fn rows<'a>(
    report: &'a TestabilityReport,
    scope: &Scope,
    query: &str,
) -> Vec<&'a TestabilityFinding> {
    report
        .findings
        .iter()
        .filter(|f| scope.all() || scope.names.contains(&f.node) || scope.paths.contains(&f.node))
        .filter(|f| matches(query, &format!("{} {} {}", f.rule, f.node, f.message)))
        .collect()
}

/// KPI summary card with the real counts from [`TestabilityReport`], its
/// clamped static test-association bar, and its epistemic limitation note
/// (never a synthetic score).
pub fn summary_card(lang: &Texts, nodes: &BTreeSet<String>, report: &TestabilityReport) -> Card {
    let mut b = Builder::new(lang, nodes, lang.t("Static testability summary"));
    b.card.key = "testability-summary".into();
    b.card.metric_items = vec![
        MetricItem {
            label: lang.t("Production modules").into(),
            value: report.production_modules.to_string(),
        },
        MetricItem {
            label: lang.t("Modules with tests").into(),
            value: report.modules_with_tests.to_string(),
        },
        MetricItem {
            label: lang.t("Untested high fan-in").into(),
            value: report.untested_high_fan_in.to_string(),
        },
        MetricItem {
            label: lang.t("High concrete fan-out").into(),
            value: report.high_concrete_fan_out.to_string(),
        },
    ];
    let share = if report.production_modules == 0 {
        0.0
    } else {
        (report.modules_with_tests as f64 / report.production_modules.max(1) as f64).clamp(0.0, 1.0)
    };
    b.push(Kind::Metrics, "")
        .push(
            Kind::Muted,
            lang.f(
                "Static test association ({tested} / {total})",
                &[
                    ("tested", report.modules_with_tests.to_string()),
                    ("total", report.production_modules.to_string()),
                ],
            ),
        )
        .bar(share)
        .push(Kind::Small, one_line(lang.t(&report.limitation)));
    b.done()
}

fn severity_label(lang: &Texts, severity: Severity) -> &str {
    match severity {
        Severity::Error => lang.t("error"),
        Severity::Warning => lang.t("warning"),
        Severity::Info => lang.t("note"),
    }
}

fn severity_variant(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "danger",
        Severity::Warning => "warning",
        Severity::Info => "accent",
    }
}

/// One static testability finding card with clean rule title, severity badge,
/// message, path and optional graph-locate action.
pub fn finding_card(lang: &Texts, nodes: &BTreeSet<String>, finding: &TestabilityFinding) -> Card {
    let mut b = Builder::new(lang, nodes, one_line(&finding.rule));
    b.card.key = finding.id.clone();
    b.card.badge = severity_label(lang, finding.severity).into();
    b.card.badge_variant = severity_variant(finding.severity).into();
    b.push(Kind::Text, one_line(&finding.message))
        .push(Kind::Path, one_line(&finding.node))
        .locate(Some(&finding.node));
    b.done()
}

/// Total matching records and one page of cards (summary card first, followed
/// by filtered finding cards).
pub fn records(
    lang: &Texts,
    nodes: &BTreeSet<String>,
    report: &TestabilityReport,
    scope: &Scope,
    query: &str,
    limit: usize,
) -> (usize, Vec<Card>) {
    if report.production_modules == 0 {
        return (0, Vec::new());
    }
    let matched = rows(report, scope, query);
    if matched.is_empty() && (!query.is_empty() || !scope.all()) {
        return (0, Vec::new());
    }
    let total = 1 + matched.len();
    if limit == 0 {
        return (total, Vec::new());
    }
    let mut cards = Vec::with_capacity(total.min(limit));
    cards.push(summary_card(lang, nodes, report));
    cards.extend(
        matched
            .into_iter()
            .take(limit - 1)
            .map(|f| finding_card(lang, nodes, f)),
    );
    (total, cards)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use serde_json::Value;
    use svelo_engine::analysis::{
        RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE, TESTABILITY_LIMITATION,
        TestabilityFinding, TestabilityReport,
    };
    use svelo_engine::core::{QualitySubAttribute, Severity};

    use super::{finding_card, records, rows as testability_rows, status, summary_card};
    use crate::export::{QualityFilters, QualityInput, quality_snapshot};
    use crate::quality_ui::card::{Card, Kind};
    use crate::quality_ui::empty;
    use crate::quality_ui::inputs::{Inputs, source as graph_source};
    use crate::quality_ui::notes::Section;
    use crate::quality_ui::rows::{self, NodeInfo, Scope, Source};
    use crate::tab_support::{Texts, texts_check};

    fn sample_finding(rule: &str, node: &str, message: &str) -> TestabilityFinding {
        TestabilityFinding {
            id: format!("{rule}:{node}"),
            rule: rule.into(),
            node: node.into(),
            severity: Severity::Warning,
            sub_attribute: QualitySubAttribute::Testability,
            message: message.into(),
            fingerprint: format!("fp-{node}"),
            metric_value: None,
            metric_threshold: None,
        }
    }

    fn sample_source() -> Source {
        let node = |name: &str, parent: Option<usize>, module: bool| NodeInfo {
            name: name.into(),
            parent,
            module,
        };
        Source {
            nodes: vec![
                node("a/", None, true),
                node("a/untested.rs", Some(0), false),
                node("b/", None, true),
                node("b/coupled.rs", Some(2), false),
            ],
            edges: Vec::new(),
            files: vec![
                (1, "crates/demo/src/a/untested.rs".into()),
                (3, "crates/demo/src/b/coupled.rs".into()),
            ],
        }
    }

    fn card_text(card: &Card) -> String {
        let mut parts = vec![card.title.clone()];
        if !card.badge.is_empty() {
            parts.push(card.badge.clone());
        }
        parts.extend(card.metrics.iter().cloned());
        parts.extend(
            card.metric_items
                .iter()
                .map(|m| format!("{}: {}", m.label, m.value)),
        );
        let plain = card.plain_text();
        if !plain.is_empty() {
            parts.push(plain);
        }
        parts.join("\n")
    }

    fn test_inputs(testability: TestabilityReport) -> Inputs {
        let root = Path::new("/nonexistent-svelo-root");
        let graph = svelo_engine::core::GraphBuilder::new().build(root.display().to_string());
        let config = svelo_engine::core::Config::default();
        let sources = svelo_engine::core::ReviewSources::default();
        let calls = svelo_engine::analyze_calls(root, &config);
        Inputs {
            source: graph_source(&graph, &sources),
            code: svelo_engine::code_metrics(&calls),
            knowledge: None,
            measurements: svelo_engine::read_measurement_runs(root),
            cohesion: svelo_engine::analyze_cohesion(&graph, None),
            history: svelo_engine::read_quality_history(root),
            tests: svelo_engine::read_test_evidence(root, &config, &graph),
            mutations: svelo_engine::read_mutations(root, &config, &graph),
            duplicates: svelo_engine::read_duplicates(root, &config, &graph),
            findings: svelo_engine::read_quality_findings(root, &config, &graph),
            testability,
        }
    }

    fn extract_view_combobox_labels(slint: &str) -> Vec<String> {
        let start = slint
            .find("@tr(\"Class heatmap\")")
            .expect("View ComboBox model start");
        let tail = &slint[start..];
        let end = tail.find("];").expect("View ComboBox model end");
        let block = &tail[..end];
        let mut labels = Vec::new();
        let mut rest = block;
        while let Some(pos) = rest.find("@tr(\"") {
            let after = &rest[pos + 5..];
            let close = after.find('"').expect("closing quote in @tr");
            labels.push(after[..close].to_string());
            rest = &after[close + 1..];
        }
        labels
    }

    // SPEC: R5
    #[test]
    fn section_testability_is_twelfth_without_shifting_findings() {
        assert_eq!(Section::ALL.len(), 12);
        assert_eq!(Section::ALL[10], Section::Findings);
        assert_eq!(Section::Findings.index(), 10);
        assert_eq!(Section::ALL[11], Section::Testability);
        assert_eq!(Section::Testability.index(), 11);
        assert_eq!(Section::Testability.key(), "testability");
        assert!(Section::Testability.command().is_none());

        // Snapshot route parsing for SVELO_DESKTOP_QUALITY=testability[&query=...]
        let route = "testability&query=coupled";
        let key = route.split('&').next().unwrap_or("");
        assert_eq!(
            Section::ALL.iter().find(|s| s.key() == key).copied(),
            Some(Section::Testability)
        );

        let en = Section::Testability.description(&Texts::default());
        let de = Section::Testability.description(&Texts::german());
        assert!(!en.is_empty());
        assert_ne!(
            de, en,
            "Section::Testability description must be translated"
        );
    }

    // SPEC: R5
    #[test]
    fn zero_production_modules_shows_empty_state_without_cli_command() {
        let report = TestabilityReport {
            production_modules: 0,
            modules_with_tests: 0,
            untested_high_fan_in: 0,
            high_concrete_fan_out: 0,
            fan_out_buckets: Vec::new(),
            limitation: TESTABILITY_LIMITATION.into(),
            findings: Vec::new(),
        };
        assert_eq!(status(&report), "unavailable");
        assert_eq!(
            records(
                &Texts::default(),
                &BTreeSet::new(),
                &report,
                &Scope::default(),
                "",
                20,
            ),
            (0, Vec::new())
        );

        let inputs = test_inputs(report);
        let en = empty::of(&Texts::default(), &inputs, Section::Testability);
        let de = empty::of(&Texts::german(), &inputs, Section::Testability);
        assert!(!en.title.is_empty() && !en.reason.is_empty());
        assert!(en.command.is_empty(), "built-in section has no CLI command");
        assert_ne!(de.title, en.title, "German empty title");
        assert_ne!(de.reason, en.reason, "German empty reason");
        assert!(de.command.is_empty());
    }

    // SPEC: R5
    #[test]
    fn zero_findings_with_production_modules_renders_kpis_and_limitation_without_score() {
        let make = |untested, high_fo| TestabilityReport {
            production_modules: 17,
            modules_with_tests: 11,
            untested_high_fan_in: untested,
            high_concrete_fan_out: high_fo,
            fan_out_buckets: Vec::new(),
            limitation: TESTABILITY_LIMITATION.into(),
            findings: Vec::new(),
        };
        let (clean, nodes) = (make(0, 0), BTreeSet::new());
        assert_eq!(status(&clean), "ready");
        let (total, cards) = records(&Texts::default(), &nodes, &clean, &Scope::default(), "", 20);
        assert!(
            total >= 1 && !cards.is_empty(),
            "must not show empty error page"
        );
        let en_card = summary_card(&Texts::default(), &nodes, &clean);
        assert_eq!(cards[0], en_card);
        let text = card_text(&en_card);
        for expected in ["17", "11", "0", TESTABILITY_LIMITATION] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        assert!(
            !text.contains('%') && !text.to_lowercase().contains("score"),
            "no score:\n{text}"
        );

        let distinct_text = card_text(&summary_card(&Texts::default(), &nodes, &make(3, 2)));
        for expected in ["17", "11", "3", "2", TESTABILITY_LIMITATION] {
            assert!(
                distinct_text.contains(expected),
                "missing {expected:?} in:\n{distinct_text}"
            );
        }
        let de_card = summary_card(&Texts::german(), &nodes, &clean);
        assert_ne!(
            card_text(&de_card),
            text,
            "summary card must translate labels"
        );

        let empty_on_data = empty::of(&Texts::default(), &test_inputs(clean), Section::Testability);
        assert_eq!(
            empty_on_data.title,
            "No matching measurements. Missing data is not evidence of good quality."
        );
        assert!(empty_on_data.command.is_empty());
    }

    // SPEC: R5
    #[test]
    fn both_rules_render_finding_cards_with_severity_and_locate() {
        let f1 = sample_finding(
            RULE_UNTESTED_MODULE,
            "a/untested.rs",
            "Production module 'a/untested.rs' has fan-in 4 (>= 4) with no associated test file.",
        );
        let f2 = sample_finding(
            RULE_HIGH_CONCRETE_FAN_OUT,
            "b/coupled.rs",
            "Production module 'b/coupled.rs' has 12 concrete outgoing dependencies (>= 12), making isolated testing harder.",
        );
        let nodes = BTreeSet::from(["a/untested.rs".to_string(), "b/coupled.rs".to_string()]);
        for f in [&f1, &f2] {
            let c_en = finding_card(&Texts::default(), &nodes, f);
            let txt = card_text(&c_en);
            assert!(txt.contains(&f.rule), "missing rule in:\n{txt}");
            assert!(txt.contains(&f.node), "missing node in:\n{txt}");
            assert!(txt.contains(&f.message), "missing message in:\n{txt}");
            assert!(
                txt.to_lowercase().contains("warning"),
                "missing severity in:\n{txt}"
            );
            assert!(
                c_en.items
                    .iter()
                    .any(|i| i.kind == Kind::Path && i.text.contains(&f.node))
            );
            assert!(
                c_en.items
                    .iter()
                    .any(|i| i.kind == Kind::Locate && i.node == f.node)
            );
            let c_de = finding_card(&Texts::german(), &BTreeSet::new(), f);
            assert!(card_text(&c_de).contains("Warnung"), "German severity");
            assert!(c_de.items.iter().all(|i| i.kind != Kind::Locate));
        }
    }

    // SPEC: R5
    #[test]
    fn findings_filter_by_scope_and_search_query() {
        let f1 = sample_finding(RULE_UNTESTED_MODULE, "a/untested.rs", "fan-in 4 untested");
        let f2 = sample_finding(
            RULE_HIGH_CONCRETE_FAN_OUT,
            "b/coupled.rs",
            "12 concrete deps",
        );
        let report = TestabilityReport {
            production_modules: 6,
            modules_with_tests: 4,
            untested_high_fan_in: 1,
            high_concrete_fan_out: 1,
            fan_out_buckets: Vec::new(),
            limitation: TESTABILITY_LIMITATION.into(),
            findings: vec![f1.clone(), f2.clone()],
        };
        let nodes = BTreeSet::from(["a/untested.rs".to_string(), "b/coupled.rs".to_string()]);
        let all = Scope::default();
        assert_eq!(testability_rows(&report, &all, "").len(), 2);
        let (total, cards) = records(&Texts::default(), &nodes, &report, &all, "", 20);
        assert_eq!((total, cards.len()), (3, 3));

        let scope_a = rows::scope(&sample_source(), "a/");
        assert_eq!(testability_rows(&report, &scope_a, ""), vec![&f1]);
        let (_, scoped) = records(&Texts::default(), &nodes, &report, &scope_a, "", 20);
        let scoped_txt: String = scoped.iter().map(card_text).collect::<Vec<_>>().join("\n");
        assert!(scoped_txt.contains("a/untested.rs") && !scoped_txt.contains("b/coupled.rs"));

        assert_eq!(testability_rows(&report, &all, "CONCRETE"), vec![&f2]);
        assert!(testability_rows(&report, &all, "no-such-finding").is_empty());
        let (_, queried) = records(&Texts::default(), &nodes, &report, &all, "CONCRETE", 20);
        let query_txt: String = queried.iter().map(card_text).collect::<Vec<_>>().join("\n");
        assert!(query_txt.contains("b/coupled.rs") && !query_txt.contains("a/untested.rs"));
    }

    // SPEC: R5
    #[test]
    fn quality_export_includes_testability_in_json_and_markdown() {
        let report = TestabilityReport {
            production_modules: 9,
            modules_with_tests: 6,
            untested_high_fan_in: 1,
            high_concrete_fan_out: 1,
            fan_out_buckets: Vec::new(),
            limitation: TESTABILITY_LIMITATION.into(),
            findings: vec![
                sample_finding(RULE_UNTESTED_MODULE, "a/untested.rs", "untested msg"),
                sample_finding(RULE_HIGH_CONCRETE_FAN_OUT, "b/coupled.rs", "coupled msg"),
            ],
        };
        let inputs = test_inputs(report);
        let input = QualityInput {
            code: &inputs.code,
            knowledge: None,
            measurements: &inputs.measurements,
            cohesion: &inputs.cohesion,
            history: &inputs.history,
            tests: &inputs.tests,
            mutations: &inputs.mutations,
            duplicates: &inputs.duplicates,
            testability: &inputs.testability,
        };
        let filters = QualityFilters {
            section: Section::Testability.key().into(),
            target: None,
            query: String::new(),
        };
        let snap = quality_snapshot("demo", &input, &filters);
        let v: Value = serde_json::from_str(&snap.json()).expect("valid JSON");
        assert_eq!(v["filters"]["section"], "testability");
        assert_eq!(v["testability"]["production_modules"], 9);
        assert_eq!(v["testability"]["modules_with_tests"], 6);
        assert_eq!(v["testability"]["untested_high_fan_in"], 1);
        assert_eq!(v["testability"]["high_concrete_fan_out"], 1);
        assert_eq!(v["testability"]["limitation"], TESTABILITY_LIMITATION);
        assert_eq!(v["testability"]["findings"].as_array().unwrap().len(), 2);

        let md = snap.markdown();
        for expected in [
            "## Testability",
            TESTABILITY_LIMITATION,
            RULE_UNTESTED_MODULE,
            "a/untested.rs",
            RULE_HIGH_CONCRETE_FAN_OUT,
            "b/coupled.rs",
        ] {
            assert!(
                md.contains(expected),
                "missing {expected:?} in markdown:\n{md}"
            );
        }
    }

    // SPEC: R5
    #[test]
    fn quality_view_lists_testability_twelfth_with_german_translation() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"));
        let slint = std::fs::read_to_string(base.join("../svelo-desktop-ui/ui/quality_view.slint"))
            .expect("quality_view.slint");
        let labels = extract_view_combobox_labels(&slint);
        assert_eq!(labels.len(), 12, "View ComboBox entries: {labels:?}");
        assert_eq!(labels[10], "Imported quality findings");
        assert_eq!(labels[11], "Testability");
        assert!(
            slint.contains("root.m.section == 10"),
            "section == 10 must stay intact"
        );
        assert!(
            slint.contains("root.m.section == 5"),
            "section == 5 must stay intact"
        );

        let po = texts_check::po_de();
        let de = po
            .get("Testability")
            .expect("Testability missing in lang/de/*.po");
        assert!(
            !de.is_empty() && de != "Testability",
            "unexpected DE translation: {de:?}"
        );
        let quality_po =
            std::fs::read_to_string(base.join("../svelo-desktop-ui/lang/de/quality.po"))
                .expect("quality.po");
        assert!(quality_po.contains("msgid \"Testability\""));
    }

    // SPEC: R5
    #[test]
    fn finding_card_sanitizes_display_strings_while_keeping_raw_locate_node() {
        let raw_node = "a/bad\nline\r\u{0085}\u{2028}\u{2029}\u{202e}rs.exe";
        let finding = sample_finding(
            "testability-rule\n\r\u{202e}spoof",
            raw_node,
            "forged\nline\r\x1b[31m\u{0085}\u{2028}\u{2029}\u{202e}msg",
        );
        let nodes = BTreeSet::from([raw_node.to_string()]);
        let card = finding_card(&Texts::default(), &nodes, &finding);

        let forbidden = [
            '\n', '\r', '\x1b', '\u{0085}', '\u{2028}', '\u{2029}', '\u{202e}',
        ];
        for (label, text) in [("title", &card.title), ("full", &card.full)] {
            for ch in forbidden {
                assert!(
                    !text.contains(ch),
                    "raw U+{:04X} leaked into card.{label}: {text:?}",
                    ch as u32
                );
            }
        }
        let text_item = card
            .items
            .iter()
            .find(|i| i.kind == Kind::Text)
            .expect("message item");
        let path_item = card
            .items
            .iter()
            .find(|i| i.kind == Kind::Path)
            .expect("path item");
        for (label, text) in [("message", &text_item.text), ("path", &path_item.text)] {
            for ch in forbidden {
                assert!(
                    !text.contains(ch),
                    "raw U+{:04X} leaked into {label}: {text:?}",
                    ch as u32
                );
            }
        }
        assert!(text_item.text.contains("\\u{202e}") && text_item.text.contains("\\u{a}"));
        assert!(path_item.text.contains("\\u{202e}") && path_item.text.contains("\\u{d}"));
        let locate = card
            .items
            .iter()
            .find(|i| i.kind == Kind::Locate)
            .expect("locate button must match raw graph node");
        assert_eq!(locate.node, raw_node);
    }

    // SPEC: R4
    #[test]
    fn summary_card_builds_four_metric_items_clamped_bar_and_german_labels() {
        use crate::quality_ui::card::MetricItem;

        let report = |prod, tested, untested, coupled| TestabilityReport {
            production_modules: prod,
            modules_with_tests: tested,
            untested_high_fan_in: untested,
            high_concrete_fan_out: coupled,
            fan_out_buckets: Vec::new(),
            limitation: TESTABILITY_LIMITATION.into(),
            findings: Vec::new(),
        };
        let nodes = BTreeSet::new();
        let normal = report(8, 4, 2, 1);
        let en = summary_card(&Texts::default(), &nodes, &normal);

        assert_eq!(
            en.metric_items,
            vec![
                MetricItem {
                    label: "Production modules".into(),
                    value: "8".into(),
                },
                MetricItem {
                    label: "Modules with tests".into(),
                    value: "4".into(),
                },
                MetricItem {
                    label: "Untested high fan-in".into(),
                    value: "2".into(),
                },
                MetricItem {
                    label: "High concrete fan-out".into(),
                    value: "1".into(),
                },
            ]
        );
        assert!(
            en.items.iter().any(|i| i.kind == Kind::Metrics),
            "summary_card must emit Kind::Metrics"
        );
        let bar = en
            .items
            .iter()
            .find(|i| i.kind == Kind::Bar)
            .expect("summary_card must emit Kind::Bar");
        assert!(
            (bar.value - 0.5).abs() < 1e-6,
            "expected 4/8 = 0.5, got {}",
            bar.value
        );
        assert!(
            en.items
                .iter()
                .any(|i| i.kind == Kind::Small && i.text == TESTABILITY_LIMITATION),
            "summary_card must preserve Kind::Small limitation note"
        );
        let plain = en.plain_text();
        assert!(
            !plain.contains('%') && !plain.to_lowercase().contains("score"),
            "summary_card must not invent a percentage or score:\n{plain}"
        );

        let over = summary_card(&Texts::default(), &nodes, &report(4, 10, 0, 0));
        let over_bar = over
            .items
            .iter()
            .find(|i| i.kind == Kind::Bar)
            .expect("over-counted Kind::Bar");
        assert!(
            (over_bar.value - 1.0).abs() < 1e-6,
            "expected 10/4 clamped to 1.0, got {}",
            over_bar.value
        );

        let zero = summary_card(&Texts::default(), &nodes, &report(0, 0, 0, 0));
        let zero_bar = zero
            .items
            .iter()
            .find(|i| i.kind == Kind::Bar)
            .expect("zero/zero Kind::Bar");
        assert!(
            zero_bar.value.is_finite() && zero_bar.value.abs() < 1e-6,
            "expected 0/0 clamped to 0.0, got {}",
            zero_bar.value
        );

        let de = summary_card(&Texts::german(), &nodes, &normal);
        let po = texts_check::po_de();
        let quality_po = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui/lang/de/quality.po"),
        )
        .expect("quality.po");
        let expected_keys = [
            "Production modules",
            "Modules with tests",
            "Untested high fan-in",
            "High concrete fan-out",
        ];
        assert_eq!(de.metric_items.len(), 4);
        for (i, key) in expected_keys.iter().enumerate() {
            let translated = po
                .get(*key)
                .unwrap_or_else(|| panic!("missing German translation for {key:?}"));
            assert!(
                !translated.is_empty() && translated != *key,
                "untranslated German msgstr for {key:?}: {translated:?}"
            );
            assert!(
                quality_po.contains(&format!("msgid \"{key}\"")),
                "lang/de/quality.po must contain msgid \"{key}\""
            );
            assert_eq!(de.metric_items[i].label, *translated);
            assert_eq!(de.metric_items[i].value, en.metric_items[i].value);
        }
        assert!(de.items.iter().any(|i| i.kind == Kind::Metrics));
        assert!(
            de.items
                .iter()
                .any(|i| i.kind == Kind::Bar && (i.value - 0.5).abs() < 1e-6)
        );
        let de_lim = de
            .items
            .iter()
            .find(|i| i.kind == Kind::Small)
            .expect("German limitation note");
        assert!(!de_lim.text.is_empty() && de_lim.text != TESTABILITY_LIMITATION);
    }

    // SPEC: R4
    #[test]
    fn finding_card_uses_clean_rule_title_and_localized_severity_badge() {
        let nodes = BTreeSet::from(["a/untested.rs".to_string()]);
        let cases = [
            (Severity::Error, "error", "Fehler", "danger"),
            (Severity::Warning, "warning", "Warnung", "warning"),
            (Severity::Info, "note", "Hinweis", "accent"),
        ];
        for (severity, en_badge, de_badge, expected_variant) in cases {
            let mut finding = sample_finding(
                RULE_UNTESTED_MODULE,
                "a/untested.rs",
                "Production module 'a/untested.rs' has fan-in 4 with no associated test file.",
            );
            finding.severity = severity;

            let en = finding_card(&Texts::default(), &nodes, &finding);
            assert_eq!(en.title, RULE_UNTESTED_MODULE);
            assert!(
                !en.title.contains(" · "),
                "severity must not be duplicated in EN title: {:?}",
                en.title
            );
            assert_eq!(en.badge, en_badge);
            assert_eq!(en.badge_variant, expected_variant);
            assert!(
                en.items
                    .iter()
                    .any(|i| i.kind == Kind::Locate && i.node == "a/untested.rs")
            );

            let de = finding_card(&Texts::german(), &nodes, &finding);
            assert_eq!(de.title, RULE_UNTESTED_MODULE);
            assert!(
                !de.title.contains(" · "),
                "severity must not be duplicated in DE title: {:?}",
                de.title
            );
            assert_eq!(de.badge, de_badge);
            assert_eq!(de.badge_variant, expected_variant);
        }
    }
}
