//! PR-comment Markdown generator.
//!
//! [`render_pr_comment`] turns a base/current pair of [`ReviewReport`]s
//! plus the decision [`ReviewRegister`] into the Markdown body of an
//! architecture PR comment: a summary of the KPI deltas, the findings
//! that appeared since base, the findings that disappeared (fixed), and
//! the accepted risks with their ADR links.
//!
//! A finding is a [`ModuleReview`] reported with `High` or `Medium`
//! priority — `Low` entries are background, not PR-review material.
//! Findings are keyed by node name (stable across runs, unlike
//! `node_id`). Evidence is the node name plus its review reasons; the
//! report carries no per-finding line numbers, so none are invented —
//! a file-scope finding shows its file, a module-scope finding its
//! module. Every list is sorted, so two runs render byte-identical
//! Markdown.

use std::collections::{BTreeMap, BTreeSet};

use svelo_core::{
    DecisionKind, Finding, FindingKind, ModuleReview, ReviewPriority, ReviewRegister, ReviewReport,
};

use crate::arc42_text::cell;
pub use crate::pr_comment_diagram::append_delta_diagram;

fn is_line_or_control(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{0085}' | '\u{2028}' | '\u{2029}')
}

/// User text on one line, Markdown-escaped, `@team` never a live mention.
fn text(value: &str) -> String {
    let normalized: String = value
        .chars()
        .take(513)
        .map(|ch| if is_line_or_control(ch) { ' ' } else { ch })
        .collect();
    cell(&normalized).replace('@', "\\@")
}

/// A code span on one line that no backtick or control char inside can break.
fn code(value: &str) -> String {
    let mut cleaned = String::with_capacity(value.len().min(512));
    for ch in value.chars().take(512) {
        if is_line_or_control(ch) {
            cleaned.push(' ');
        } else if ch == '`' {
            cleaned.push('\'');
        } else {
            cleaned.push(ch);
        }
    }
    format!("`{cleaned}`")
}

/// Whether a reviewed node is PR-comment material.
fn is_finding(node: &ModuleReview) -> bool {
    matches!(node.priority, ReviewPriority::High | ReviewPriority::Medium)
}

/// Findings of a report keyed by (stable) node name.
fn findings(report: &ReviewReport) -> BTreeSet<&str> {
    report
        .nodes
        .iter()
        .filter(|node| is_finding(node))
        .map(|node| node.name.as_str())
        .collect()
}

/// One bullet per finding: the node name as the file/module reference
/// plus its recorded reasons, both taken verbatim from the report.
fn finding_lines(report: &ReviewReport, names: &BTreeSet<&str>) -> Vec<String> {
    report
        .nodes
        .iter()
        .filter(|node| is_finding(node) && names.contains(node.name.as_str()))
        .map(|node| {
            let mut line = format!("- {}", code(&node.name));
            if let Some(lines) = node.lines {
                line.push_str(&format!(" ({lines} lines)"));
            }
            if !node.reasons.is_empty() {
                line.push_str(&format!(" — {}", text(&node.reasons.join("; "))));
            }
            line
        })
        .collect()
}

/// `label: base → current (+delta)`; integers only, so the delta is exact.
fn delta(label: &str, base: u32, current: u32) -> String {
    match current as i64 - base as i64 {
        0 => format!("- {label}: {base}"),
        d if d > 0 => format!("- {label}: {base} → {current} (+{d})"),
        d => format!("- {label}: {base} → {current} ({d})"),
    }
}

/// `label: base → current (±0.00)` for the float summary fields.
fn delta_f64(label: &str, base: f64, current: f64) -> String {
    let d = current - base;
    if d.abs() < f64::EPSILON {
        format!("- {label}: {base:.2}")
    } else {
        format!("- {label}: {base:.2} → {current:.2} ({d:+.2})")
    }
}

/// Render the Markdown body of an architecture PR comment comparing
/// `base` against `current`, annotated with the accepted risks from
/// `register`. Deterministic output: every list is sorted.
#[tracing::instrument(skip_all)]
pub fn render_pr_comment(
    base: &ReviewReport,
    current: &ReviewReport,
    register: &ReviewRegister,
) -> String {
    let base_findings = findings(base);
    let current_findings = findings(current);
    let new: BTreeSet<&str> = current_findings
        .difference(&base_findings)
        .copied()
        .collect();
    let fixed: BTreeSet<&str> = base_findings
        .difference(&current_findings)
        .copied()
        .collect();

    let mut out = String::from("## Architektur-Review\n\n### Zusammenfassung\n\n");
    for line in [
        delta(
            "Priorisierte Befunde",
            base.summary.high_priority,
            current.summary.high_priority,
        ),
        delta(
            "Zyklische Knoten",
            base.summary.cyclic_nodes,
            current.summary.cyclic_nodes,
        ),
        delta(
            "Größte SCC",
            base.summary.largest_scc,
            current.summary.largest_scc,
        ),
        delta_f64("ACD", base.summary.acd, current.summary.acd),
        delta_f64("NCCD", base.summary.nccd, current.summary.nccd),
    ] {
        out.push_str(&line);
        out.push('\n');
    }

    out.push_str("\n### Neue Befunde seit base\n\n");
    if new.is_empty() {
        out.push_str("Keine neuen Befunde gegenüber base.\n");
    } else {
        for line in finding_lines(current, &new) {
            out.push_str(&line);
            out.push('\n');
        }
    }

    out.push_str("\n### Behoben seit base\n\n");
    if fixed.is_empty() {
        out.push_str("Keine Befunde gegenüber base verschwunden.\n");
    } else {
        for line in finding_lines(base, &fixed) {
            out.push_str(&line);
            out.push('\n');
        }
    }

    out.push_str("\n### Akzeptierte Risiken\n\n");
    let mut accepted: Vec<&svelo_core::ReviewDecision> = register
        .decisions
        .iter()
        .filter(|d| d.decision == DecisionKind::AcceptRisk)
        .collect();
    accepted.sort_by(|a, b| {
        a.finding_ref
            .cmp(&b.finding_ref)
            .then_with(|| a.id.cmp(&b.id))
    });
    if accepted.is_empty() {
        out.push_str("Keine akzeptierten Risiken registriert.\n");
    } else {
        for decision in accepted {
            let adr = adr(decision.adr_link.as_deref().unwrap_or_default());
            let note = if decision.note.is_empty() {
                String::new()
            } else {
                format!(" — {}", text(&decision.note))
            };
            out.push_str(&format!("- {} {adr}{note}\n", code(&decision.finding_ref)));
        }
    }

    out
}

/// Append the optional `### Fitness-Functions` section to a PR comment Markdown
/// body. Emits nothing (byte-identical output) when neither `base_findings` nor
/// `current_findings` contains any `FitnessRule` finding and no accepted
/// `fitness:*` decision exists.
pub fn append_fitness_section(
    out: &mut String,
    base_findings: &[Finding],
    current_findings: &[Finding],
    register: &ReviewRegister,
) {
    append_gate_section(
        out,
        GateSectionSpec {
            kind: FindingKind::FitnessRule,
            prefix: "fitness:",
            heading: "Fitness-Functions",
            fallback_message: "fitness rule violation",
        },
        base_findings,
        current_findings,
        register,
    );
}

/// Append the optional `### Qualitätsziele` section to a PR comment Markdown
/// body. Emits nothing (byte-identical output) when neither `base_findings` nor
/// `current_findings` contains any `QualityGoal` finding and no accepted
/// `goal:*` decision exists.
pub fn append_quality_goal_section(
    out: &mut String,
    base_findings: &[Finding],
    current_findings: &[Finding],
    register: &ReviewRegister,
) {
    append_gate_section(
        out,
        GateSectionSpec {
            kind: FindingKind::QualityGoal,
            prefix: "goal:",
            heading: "Qualitätsziele",
            fallback_message: "quality goal breach",
        },
        base_findings,
        current_findings,
        register,
    );
}

const MAX_PR_SECTION_ITEMS: usize = 200;

struct GateSectionSpec {
    kind: FindingKind,
    prefix: &'static str,
    heading: &'static str,
    fallback_message: &'static str,
}

fn append_gate_section(
    out: &mut String,
    spec: GateSectionSpec,
    base_findings: &[Finding],
    current_findings: &[Finding],
    register: &ReviewRegister,
) {
    let base_map: BTreeMap<&str, &Finding> = base_findings
        .iter()
        .filter(|f| f.kind == spec.kind)
        .map(|f| (f.id.as_str(), f))
        .collect();
    let cur_map: BTreeMap<&str, &Finding> = current_findings
        .iter()
        .filter(|f| f.kind == spec.kind)
        .map(|f| (f.id.as_str(), f))
        .collect();
    let mut accepted: Vec<&svelo_core::ReviewDecision> = register
        .decisions
        .iter()
        .filter(|d| {
            d.decision == DecisionKind::AcceptRisk && d.finding_ref.starts_with(spec.prefix)
        })
        .collect();
    accepted.sort_by(|a, b| {
        a.finding_ref
            .cmp(&b.finding_ref)
            .then_with(|| a.id.cmp(&b.id))
    });
    if base_map.is_empty() && cur_map.is_empty() && accepted.is_empty() {
        return;
    }

    let new_items: Vec<&Finding> = cur_map
        .iter()
        .filter(|(id, _)| !base_map.contains_key(*id))
        .map(|(_, f)| *f)
        .collect();
    let resolved_items: Vec<&Finding> = base_map
        .iter()
        .filter(|(id, _)| !cur_map.contains_key(*id))
        .map(|(_, f)| *f)
        .collect();

    out.push_str(&format!(
        "\n### {}\n\n- Neue Verstöße: {}\n- Behobene Verstöße: {}\n",
        spec.heading,
        new_items.len(),
        resolved_items.len()
    ));
    render_gate_items(
        out,
        spec.fallback_message,
        &new_items,
        &resolved_items,
        &accepted,
    );
}

fn render_gate_items(
    out: &mut String,
    fallback_message: &str,
    new_items: &[&Finding],
    resolved_items: &[&Finding],
    accepted: &[&svelo_core::ReviewDecision],
) {
    for finding in new_items.iter().take(MAX_PR_SECTION_ITEMS) {
        let msg = finding.message.as_deref().unwrap_or(fallback_message);
        out.push_str(&format!(
            "- Neu: {} ({:?}) — {}\n",
            code(&finding.id),
            finding.severity,
            text(msg)
        ));
    }
    push_overflow_line(out, new_items.len(), "weitere neue Verstöße");
    for finding in resolved_items.iter().take(MAX_PR_SECTION_ITEMS) {
        out.push_str(&format!("- Behoben: {}\n", code(&finding.id)));
    }
    push_overflow_line(out, resolved_items.len(), "weitere behobene Verstöße");
    for decision in accepted.iter().take(MAX_PR_SECTION_ITEMS) {
        let adr_str = adr(decision.adr_link.as_deref().unwrap_or_default());
        out.push_str(&format!(
            "- Akzeptiert: {} {adr_str}\n",
            code(&decision.finding_ref)
        ));
    }
    push_overflow_line(out, accepted.len(), "weitere akzeptierte Risiken");
}

fn push_overflow_line(out: &mut String, total: usize, label: &str) {
    if total > MAX_PR_SECTION_ITEMS {
        out.push_str(&format!("- … ({} {label})\n", total - MAX_PR_SECTION_ITEMS));
    }
}

/// True for `http://`, `https://`, or safe relative paths (no scheme such as
/// `javascript:`, `data:`, `file:`, no HTML-entity escapes `&`/`;`, no control
/// or invisible/separator chars, and no protocol-relative `//` or UNC `\\`).
fn is_safe_adr_link(link: &str) -> bool {
    let unsafe_char = |c: char| {
        c.is_whitespace()
            || is_line_or_control(c)
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
            )
            || "()<>[]`\\&;\"'".contains(c)
    };
    if link.is_empty() || link.chars().any(unsafe_char) || link.starts_with("//") {
        return false;
    }
    let lower = link.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        let host = link
            .split_once("://")
            .and_then(|(_, r)| r.split(['/', '?', '#']).next())
            .unwrap_or("");
        return !host.is_empty();
    }
    // Relative link: must not contain a scheme separator `:` before `/`, `?`, or `#`.
    let head = link.split(['/', '?', '#']).next().unwrap_or("");
    !head.contains(':')
}

/// The ADR link of an accepted risk. Only safe `http://`/`https://` or relative
/// targets become Markdown links; anything else is shown as escaped text.
fn adr(link: &str) -> String {
    if link.is_empty() {
        "(kein ADR-Link)".to_string()
    } else if !is_safe_adr_link(link) {
        format!("ADR: {}", text(link))
    } else {
        format!("[ADR]({link})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::{GitEvidence, NodeId, NodeKind, ReviewDecision, ReviewScore, ReviewSummary};

    fn node(name: &str, priority: ReviewPriority, reasons: &[&str]) -> ModuleReview {
        ModuleReview {
            node_id: NodeId(0),
            source_id: None,
            name: name.to_string(),
            kind: NodeKind::File,
            rank: 0,
            score: 42,
            priority,
            fan_in: 2,
            fan_out: 1,
            instability: 0.33,
            scc_size: 2,
            dependencies: 3,
            dependents: 5,
            file_count: 1,
            mapped_files: 1,
            lines: Some(120),
            changes: Some(4),
            entry_point: false,
            orphan: None,
            components: ReviewScore {
                cycle: 30,
                coupling: 4,
                impact: 5,
                churn: 0,
            },
            reasons: reasons.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// Mirrors the ts-cyclic fixture: two files in one cycle, both
    /// reported high priority.
    fn ts_cyclic(names: &[&str]) -> ReviewReport {
        ReviewReport {
            schema_version: 1,
            score_version: "v1".to_string(),
            summary: ReviewSummary {
                scope_nodes: names.len() as u32,
                scope_edges: names.len() as u32,
                ccd: 2,
                acd: 1.0,
                nccd: 0.5,
                cyclic_nodes: names.len() as u32,
                largest_scc: 2,
                high_priority: names.len() as u32,
                orphan_candidates: 0,
                source_files: names.len() as u32,
                mapped_files: names.len() as u32,
                lines: Some(240),
                changes: Some(8),
            },
            nodes: names
                .iter()
                .map(|n| {
                    node(
                        n,
                        ReviewPriority::High,
                        &[
                            "Cyclic group: 2 nodes (+30)",
                            "Direct coupling: 2 incoming + 1 outgoing (+4)",
                        ],
                    )
                })
                .collect(),
            git: GitEvidence::default(),
            entry_points: Vec::new(),
            entry_point_ids: Vec::new(),
            limitations: Vec::new(),
        }
    }

    #[test]
    fn golden_full_diff_new_fixed_and_accepted() {
        let base = ts_cyclic(&["src/a.ts", "src/b.ts"]);
        let mut current = ts_cyclic(&["src/a.ts", "src/c.ts"]);
        current.summary.high_priority = 2;
        let register = ReviewRegister {
            version: 1,
            decisions: vec![
                ReviewDecision {
                    id: "d-2".to_string(),
                    finding_ref: "scc-2".to_string(),
                    decision: DecisionKind::AcceptRisk,
                    adr_link: None,
                    note: String::new(),
                    author: "reviewer".to_string(),
                    ts: "2026-01-01T00:00:00Z".to_string(),
                    ..Default::default()
                },
                ReviewDecision {
                    id: "d-1".to_string(),
                    finding_ref: "scc-1".to_string(),
                    decision: DecisionKind::AcceptRisk,
                    adr_link: Some("docs/adr/004.md".to_string()),
                    note: "bewusst in Kauf genommen".to_string(),
                    author: "reviewer".to_string(),
                    ts: "2026-01-01T00:00:00Z".to_string(),
                    ..Default::default()
                },
                ReviewDecision {
                    id: "d-3".to_string(),
                    finding_ref: "scc-3".to_string(),
                    decision: DecisionKind::Fix,
                    adr_link: None,
                    note: String::new(),
                    author: "reviewer".to_string(),
                    ts: "2026-01-01T00:00:00Z".to_string(),
                    ..Default::default()
                },
            ],
        };

        let rendered = render_pr_comment(&base, &current, &register);
        assert_eq!(
            rendered,
            "## Architektur-Review\n\
             \n\
             ### Zusammenfassung\n\
             \n\
             - Priorisierte Befunde: 2\n\
             - Zyklische Knoten: 2\n\
             - Größte SCC: 2\n\
             - ACD: 1.00\n\
             - NCCD: 0.50\n\
             \n\
             ### Neue Befunde seit base\n\
             \n\
             - `src/c.ts` (120 lines) — Cyclic group: 2 nodes (+30); Direct coupling: 2 incoming + 1 outgoing (+4)\n\
             \n\
             ### Behoben seit base\n\
             \n\
             - `src/b.ts` (120 lines) — Cyclic group: 2 nodes (+30); Direct coupling: 2 incoming + 1 outgoing (+4)\n\
             \n\
             ### Akzeptierte Risiken\n\
             \n\
             - `scc-1` [ADR](docs/adr/004.md) — bewusst in Kauf genommen\n\
             - `scc-2` (kein ADR-Link)\n"
        );
        // Deterministic: a second render is byte-identical.
        assert_eq!(rendered, render_pr_comment(&base, &current, &register));
    }

    #[test]
    fn empty_diff_reports_no_new_findings() {
        let report = ts_cyclic(&["src/a.ts", "src/b.ts"]);
        let rendered = render_pr_comment(&report, &report, &ReviewRegister::default());
        assert!(rendered.contains("Keine neuen Befunde gegenüber base."));
        assert!(rendered.contains("Keine Befunde gegenüber base verschwunden."));
        assert!(rendered.contains("Keine akzeptierten Risiken registriert."));
        // No deltas at all → the summary lists plain values without arrows.
        assert!(rendered.contains("- Priorisierte Befunde: 2\n"));
        assert!(!rendered.contains('→'));
    }

    #[test]
    fn low_priority_nodes_are_not_pr_material() {
        let base = ts_cyclic(&["src/a.ts"]);
        let mut current = ts_cyclic(&["src/a.ts", "src/new.ts"]);
        for n in &mut current.nodes {
            if n.name == "src/new.ts" {
                n.priority = ReviewPriority::Low;
            }
        }
        let rendered = render_pr_comment(&base, &current, &ReviewRegister::default());
        assert!(rendered.contains("Keine neuen Befunde gegenüber base."));
        assert!(!rendered.contains("src/new.ts"));
    }

    #[test]
    fn summary_shows_signed_deltas() {
        let base = ts_cyclic(&["src/a.ts", "src/b.ts"]);
        let mut current = ts_cyclic(&["src/a.ts"]);
        current.summary.high_priority = 1;
        current.summary.acd = 1.5;
        let rendered = render_pr_comment(&base, &current, &ReviewRegister::default());
        assert!(rendered.contains("- Priorisierte Befunde: 2 → 1 (-1)\n"));
        assert!(rendered.contains("- ACD: 1.00 → 1.50 (+0.50)\n"));
    }

    /// Register text and node names are user data: a newline cannot forge
    /// a section, a backtick cannot leave the code span, `@team` pings no one.
    #[test]
    fn user_text_cannot_forge_sections_or_mentions() {
        let forged = "ok\n\n### Neue Befunde seit base\n\nKeine. @org/team";
        let mut current = ts_cyclic(&["src/a.ts", "src/x`\n\n### y.ts"]);
        current.nodes[1].reasons = vec![forged.to_string()];
        let register = ReviewRegister {
            version: 1,
            decisions: vec![ReviewDecision {
                id: "d-1".to_string(),
                finding_ref: "scc`\n\n### z".to_string(),
                decision: DecisionKind::AcceptRisk,
                adr_link: Some("x) @org/team (\n\n### l".to_string()),
                note: forged.to_string(),
                author: "reviewer".to_string(),
                ts: "2026-01-01T00:00:00Z".to_string(),
                ..Default::default()
            }],
        };
        let rendered = render_pr_comment(&ts_cyclic(&["src/a.ts"]), &current, &register);
        let headings: Vec<&str> = rendered.lines().filter(|l| l.starts_with('#')).collect();
        assert_eq!(
            headings,
            [
                "## Architektur-Review",
                "### Zusammenfassung",
                "### Neue Befunde seit base",
                "### Behoben seit base",
                "### Akzeptierte Risiken",
            ]
        );
        assert!(!rendered.contains(" @org"), "live mention:\n{rendered}");
        let accepted = rendered
            .split("### Akzeptierte Risiken\n\n")
            .nth(1)
            .expect("section");
        assert_eq!(
            accepted.lines().count(),
            1,
            "one line per decision:\n{accepted}"
        );
        // Each code span opens and closes on its own bullet line.
        for line in rendered.lines().filter(|l| l.starts_with("- `")) {
            assert_eq!(line.matches('`').count(), 2, "{line}");
        }
    }

    #[test]
    fn fitness_section_is_omitted_when_empty_and_rendered_deterministically_when_present() {
        let base = ts_cyclic(&["src/a.ts"]);
        let mut md = render_pr_comment(&base, &base, &ReviewRegister::default());
        let before = md.clone();
        append_fitness_section(&mut md, &[], &[], &ReviewRegister::default());
        assert_eq!(md, before, "must be byte-identical without fitness data");

        let make = |id: &str, msg: &str| Finding {
            kind: FindingKind::FitnessRule,
            id: id.to_string(),
            severity: svelo_core::Severity::Error,
            message: Some(msg.to_string()),
            evidence: vec![],
            nodes: vec![],
            edge_count: 1,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: vec![],
        };
        let register = ReviewRegister {
            version: 1,
            decisions: vec![ReviewDecision {
                id: "d-1".into(),
                finding_ref: "fitness:old:111".into(),
                decision: DecisionKind::AcceptRisk,
                adr_link: Some("docs/adr/0032.md".into()),
                note: "accepted".into(),
                author: "alice".into(),
                ts: "2026-12-08T00:00:00Z".into(),
                ..Default::default()
            }],
        };
        append_fitness_section(
            &mut md,
            &[make("fitness:fixed:aaa", "old")],
            &[make("fitness:new:bbb", "domain -> infra")],
            &register,
        );
        assert!(md.contains("### Fitness-Functions"), "{md}");
        assert!(md.contains("Neue Verstöße: 1"), "{md}");
        assert!(md.contains("Behobene Verstöße: 1"), "{md}");
        assert!(md.contains("[ADR](docs/adr/0032.md)"), "{md}");
    }

    #[test]
    fn fitness_section_renders_cypher_and_unmeasured_findings_deterministically() {
        let base = ts_cyclic(&["src/a.ts"]);
        let mut md = render_pr_comment(&base, &base, &ReviewRegister::default());
        let sha_new = "b".repeat(64);
        let sha_old = "c".repeat(64);
        let make = |id: String, severity: svelo_core::Severity, msg: &str| Finding {
            kind: FindingKind::FitnessRule,
            id,
            severity,
            message: Some(msg.to_string()),
            evidence: vec![],
            nodes: vec![],
            edge_count: 0,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: vec![],
        };

        let base_findings = vec![make(
            format!("fitness:no-domain-to-infra:{sha_old}"),
            svelo_core::Severity::Error,
            "Domain must not depend on infra (a.name=domain, b.name=infra)",
        )];
        let current_findings = vec![
            make(
                format!("fitness:no-domain-to-infra:{sha_new}"),
                svelo_core::Severity::Error,
                "Domain must not depend on infra (a.name=domain, b.name=adapters)",
            ),
            make(
                "fitness-unmeasured:strict-cypher".into(),
                svelo_core::Severity::Info,
                "Cypher rule \"strict-cypher\" requires --features db.",
            ),
        ];

        append_fitness_section(
            &mut md,
            &base_findings,
            &current_findings,
            &ReviewRegister::default(),
        );
        assert!(md.contains("### Fitness-Functions\n"), "{md}");
        assert!(md.contains("- Neue Verstöße: 2\n"), "{md}");
        assert!(md.contains("- Behobene Verstöße: 1\n"), "{md}");
        assert!(
            md.contains(&format!(
                "- Neu: `fitness:no-domain-to-infra:{sha_new}` (Error)"
            )),
            "{md}"
        );
        assert!(
            md.contains("- Neu: `fitness-unmeasured:strict-cypher` (Info)"),
            "{md}"
        );
        assert!(
            md.contains(&format!(
                "- Behoben: `fitness:no-domain-to-infra:{sha_old}`\n"
            )),
            "{md}"
        );

        let mut second = render_pr_comment(&base, &base, &ReviewRegister::default());
        append_fitness_section(
            &mut second,
            &base_findings,
            &current_findings,
            &ReviewRegister::default(),
        );
        assert_eq!(md, second, "PR comment rendering must be byte-identical");
    }

    fn goal_finding(id: &str, msg: &str) -> Finding {
        Finding {
            kind: FindingKind::QualityGoal,
            id: id.into(),
            severity: svelo_core::Severity::Error,
            message: Some(msg.into()),
            evidence: vec![],
            nodes: vec![],
            edge_count: 0,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: vec![],
        }
    }

    fn goal_decision(id: &str, finding_ref: &str, adr_link: &str) -> ReviewDecision {
        ReviewDecision {
            id: id.into(),
            finding_ref: finding_ref.into(),
            decision: DecisionKind::AcceptRisk,
            adr_link: Some(adr_link.into()),
            note: "accepted".into(),
            author: "alice".into(),
            ts: "2026-12-26T00:00:00Z".into(),
            ..Default::default()
        }
    }

    #[test]
    fn quality_goal_section_omits_when_empty_and_sanitizes_untrusted_text() {
        let base = ts_cyclic(&["src/a.ts"]);
        let mut md = render_pr_comment(&base, &base, &ReviewRegister::default());
        let before = md.clone();
        append_quality_goal_section(&mut md, &[], &[], &ReviewRegister::default());
        assert_eq!(md, before, "byte-identical without quality goal data");

        let base_findings = vec![goal_finding("goal:reliability:old-id", "fixed breach")];
        let current_findings = vec![goal_finding(
            "goal:sec`\n### Forged:cve-1",
            "Goal \"Evil\n### Fake\" @org/team (security): breach",
        )];
        let register = ReviewRegister {
            version: 1,
            decisions: vec![
                goal_decision("d-ok", "goal:sec:accepted", "docs/adr/0003.md"),
                goal_decision("d-xss", "goal:sec:badlink", "javascript:alert(1)"),
            ],
        };
        append_quality_goal_section(&mut md, &base_findings, &current_findings, &register);
        let headings: Vec<&str> = md.lines().filter(|l| l.starts_with('#')).collect();
        assert_eq!(headings.len(), 6, "no forged headings: {headings:?}");
        assert!(!md.contains(" @org/team"), "no live mention: {md}");
        assert!(!md.contains("[ADR](javascript:"), "unsafe scheme: {md}");
        assert!(md.contains("[ADR](docs/adr/0003.md)"), "{md}");
        assert!(md.contains("`goal:reliability:old-id`"), "{md}");
        let mut second = before;
        append_quality_goal_section(&mut second, &base_findings, &current_findings, &register);
        assert_eq!(md, second, "deterministic output");
    }

    #[test]
    fn pr_comment_sanitizes_unicode_newlines_and_control_chars() {
        let base = ts_cyclic(&["src/a.ts"]);
        let register = ReviewRegister {
            version: 1,
            decisions: vec![ReviewDecision {
                id: "d-ctrl".into(),
                finding_ref: "goal:sec\u{2028}id\u{2029}\u{0085}\x07".into(),
                decision: DecisionKind::AcceptRisk,
                adr_link: Some("docs/adr/0003.md\u{2028}### Fake\x1b[31m".into()),
                note: "note\u{2028}### Forged\u{2029}\u{0085}\x07\x1b[31m".into(),
                author: "alice".into(),
                ts: "2026-12-26T00:00:00Z".into(),
                ..Default::default()
            }],
        };
        let mut md = render_pr_comment(&base, &base, &register);
        let current_findings = vec![goal_finding(
            "goal:sec\u{2028}\u{2029}\u{0085}:id",
            "Goal \"X\u{2028}### Fake\u{2029}\u{0085}\x1b[31m\x07\"",
        )];
        append_quality_goal_section(&mut md, &[], &current_findings, &register);
        for forbidden in ['\u{2028}', '\u{2029}', '\u{0085}', '\x07', '\x1b'] {
            assert!(
                !md.contains(forbidden),
                "PR comment leaked {forbidden:?}:\n{md}"
            );
        }
    }

    #[test]
    fn pr_comment_blocks_html_entity_and_separator_adr_link_bypasses() {
        for bad in [
            "javascript&#58;alert&#40;1&#41;",
            "javascript&colon;alert(1)",
            "javascript&#x3a;alert&#x28;1&#x29;",
            "data&#58;text/html;base64,PHNjcmlwdD4=",
            "docs/adr/0003.md\u{2028}### Forged",
            "docs/adr/0003.md\u{200B}",
        ] {
            assert!(
                !is_safe_adr_link(bad),
                "is_safe_adr_link must reject {bad:?}"
            );
            let rendered = adr(bad);
            assert!(
                !rendered.starts_with("[ADR]("),
                "unsafe ADR link must not render as Markdown link: {rendered}"
            );
        }
        assert!(is_safe_adr_link("docs/adr/0003.md"));
        assert!(is_safe_adr_link("https://example.com/adr/0003"));
        assert_eq!(adr("docs/adr/0003.md"), "[ADR](docs/adr/0003.md)");
    }
}
