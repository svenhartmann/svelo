//! Compact human/agent-readable text rendering of [`Report`] (Kap. 5, T19).
//!
//! The output is deliberately plain: no colors, no ANSI escapes, one line
//! per piece of information, so it can be piped through `grep` or read by
//! an agent unchanged. It starts with a summary line of the form
//! `FAIL: 2 cycles, 3 layer violations (142 modules, 519 edges)` — the
//! per-kind counts are counted over [`Report::findings`] in
//! [`FindingKind`] declaration order (zero-count kinds are omitted; a
//! report without findings reads `no findings`) — followed by one block
//! per finding: id, severity, kind, member list (wrapped at
//! [`MAX_MEMBERS`] names with a trailing `…`) and the top suggested cut.
//!
//! Findings are rendered in the order the [`Report`] carries them (Kap. 5
//! already fixes that as severity, then id); the text layer never re-sorts.
//! The verdict token is `FAIL`/`PASS` from [`Status`] — core defines no
//! other verdict. The string ends with a trailing newline. Control
//! characters from the repository other than `\n` and `\t` are written
//! as `\u{..}`.

use svelo_core::{Finding, FindingKind, HealthLevel, Report, ReviewKpis, Severity, Status};

/// Member names shown per finding before the list is wrapped with `…`.
const MAX_MEMBERS: usize = 5;

/// Render `r` as compact plain text. See the module docs for the format.
#[tracing::instrument(skip_all)]
pub fn to_text(r: &Report) -> String {
    let mut out = summary_line(r);
    out.push('\n');
    if let Some(semantic) = &r.semantic {
        out.push_str(&format!(
            "Semantic dependencies: {}; {} resolved call sites, {} inheritance references, {} unmapped project calls.\n",
            semantic.status, semantic.projected_calls, semantic.projected_supertypes,
            semantic.skipped_project_calls,
        ));
        out.push_str("Scope: imports, compiler-resolved calls, inheritance and available declaration types; runtime wiring is not covered. No detected cycles is not proof of an acyclic codebase.\n");
    }
    if let Some(kpis) = &r.review_kpis {
        out.push('\n');
        out.push_str(&kpi_table(kpis));
    }
    for finding in &r.findings {
        out.push('\n');
        out.push_str(&finding_block(finding));
    }
    terminal_safe(&out)
}

/// `text` with every control character but `\n` and `\t` written as
/// `\u{..}`: names and messages come from the repository and must not
/// drive the reader's terminal (titles, screen clears, colours).
fn terminal_safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() && c != '\n' && c != '\t' {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// Shown whenever a KPI has no value — absence is "not measured", never 0.
const NOT_MEASURED: &str = "not measured";

fn count_or_not_measured(count: Option<usize>) -> String {
    count.map_or_else(|| NOT_MEASURED.to_string(), |n| n.to_string())
}

/// One `KPI | Wert | Delta | Ampel` table row, plain text, fixed columns.
/// `delta` is only available where the payload carries a baseline (the
/// health trend); `ampel` only where a level is derived (health). Both
/// stay `-` otherwise — a delta needs a previous snapshot (the CLI adds
/// those) and an ampel needs configured gates; the report invents neither.
fn kpi_row(name: &str, value: &str, delta: &str, ampel: &str) -> String {
    format!("  {name:<22} {value:>24}  delta {delta:>6}  ampel {ampel}\n")
}

/// The review-KPI table (R26), one line per KPI in [`ReviewKpis`]
/// declaration order. Deterministic: no clocks, no locale numbers.
fn kpi_table(kpis: &ReviewKpis) -> String {
    let mut out = String::from("Review KPIs:\n");
    let pct = |v: f64| format!("{v:.2}");
    let nm = || NOT_MEASURED.to_string();
    let propagation = if kpis.propagation_cost.is_empty() {
        "0 cycles".to_string()
    } else {
        let max = kpis
            .propagation_cost
            .iter()
            .map(|p| p.pc)
            .fold(0.0_f64, f64::max);
        format!("{} cycles, max {max:.2}", kpis.propagation_cost.len())
    };
    let exported: usize = kpis.api_surface.iter().map(|a| a.exported_symbols).sum();
    let api_files: usize = kpis.api_surface.iter().map(|a| a.files).sum();
    let zones = kpis.zones.as_ref().map_or_else(nm, |z| {
        format!(
            "pain {}, useless {}, main {}, unmeasured {}",
            z.zone_of_pain, z.zone_of_uselessness, z.main_sequence, z.unmeasured
        )
    });
    let debt = kpis.debt.as_ref().map_or_else(nm, |d| {
        d.per_kloc.map_or_else(
            || format!("{} markers, {} loc", d.markers, d.loc),
            |per_kloc| format!("{} markers, {per_kloc:.2}/kloc", d.markers),
        )
    });
    let dependencies = kpis.dependencies.as_ref().map_or_else(nm, |inv| {
        inv.stale_count.map_or_else(
            || format!("{} deps, stale {NOT_MEASURED}", inv.total),
            |stale| format!("{} deps, {stale} stale", inv.total),
        )
    });
    let rows = [
        ("propagation_cost", propagation),
        ("sdp_violations", kpis.sdp_violations.len().to_string()),
        ("zones", zones),
        (
            "tangledness",
            kpis.tangledness.as_ref().map_or_else(nm, |t| pct(t.quote)),
        ),
        (
            "hub_gini",
            kpis.hub_gini.as_ref().map_or_else(nm, |h| pct(h.gini)),
        ),
        (
            "layer_drift_agreement",
            kpis.layer_drift
                .as_ref()
                .and_then(|d| d.agreement)
                .map_or_else(nm, pct),
        ),
        ("debt_density", debt),
        (
            "api_surface",
            format!("{exported} symbols in {api_files} files"),
        ),
        ("leaks", kpis.leaks.len().to_string()),
        (
            "risk_coverage_gaps",
            count_or_not_measured(kpis.risk_gap_count()),
        ),
        ("dependencies", dependencies),
    ];
    for (name, value) in rows {
        out.push_str(&kpi_row(name, &value, "-", "-"));
    }
    let (score, delta, ampel) = kpis.health.as_ref().map_or_else(
        || (nm(), "-".to_string(), "-".to_string()),
        |h| {
            let level = match h.level {
                Some(HealthLevel::Green) => "green",
                Some(HealthLevel::Yellow) => "yellow",
                Some(HealthLevel::Red) => "red",
                None => "-",
            };
            (
                h.score.map_or_else(nm, |s| format!("{s:.1}")),
                h.trend
                    .map_or_else(|| "-".to_string(), |t| format!("{t:+.1}")),
                level.to_string(),
            )
        },
    );
    out.push_str(&kpi_row("health", &score, &delta, &ampel));
    let system_pc = kpis.system_propagation_cost.as_ref().map_or_else(nm, |s| {
        format!("{:.1}% (ccd {}/{})", s.pc * 100.0, s.ccd, s.nodes)
    });
    let decoupling = kpis.decoupling_level.as_ref().map_or_else(nm, |d| {
        format!("{:.2} ({} ind, {}L)", d.dl, d.independent_modules, d.layers)
    });
    let core_periphery = kpis.core_periphery.as_ref().map_or_else(nm, |c| {
        let rest = c.periphery_share + c.control_share + c.isolated_share;
        format!(
            "c{:.0}% s{:.0}% p{:.0}%",
            c.core_share * 100.0,
            c.shared_share * 100.0,
            rest * 100.0
        )
    });
    for (name, value) in [
        ("system_pc", system_pc),
        ("decoupling_level", decoupling),
        ("core_periphery", core_periphery),
        (
            "hub_like_deps",
            kpis.hub_like_dependencies.len().to_string(),
        ),
    ] {
        out.push_str(&kpi_row(name, &value, "-", "-"));
    }
    out
}

/// `FAIL: 2 cycles, 3 layer violations (142 modules, 519 edges)` —
/// without trailing newline.
fn summary_line(r: &Report) -> String {
    let verdict = match r.summary.status {
        Status::Pass => "PASS",
        Status::Fail => "FAIL",
    };
    let counts: Vec<String> = [
        FindingKind::Cycle,
        FindingKind::LayerViolation,
        FindingKind::MetricThreshold,
        FindingKind::LayerUnranked,
        FindingKind::DependencyRule,
        FindingKind::OwnershipRule,
        FindingKind::Orphan,
        FindingKind::TargetArchitecture,
        FindingKind::License,
        FindingKind::Convention,
        FindingKind::SearchQuality,
        FindingKind::FitnessRule,
        FindingKind::QualityGoal,
    ]
    .into_iter()
    .filter_map(|kind| {
        // An info convention/search/fitness/quality-goal finding is a diagnostic or baseline-fixed note.
        let n = r
            .findings
            .iter()
            .filter(|f| {
                f.kind == kind
                    && !(matches!(
                        kind,
                        FindingKind::Convention
                            | FindingKind::SearchQuality
                            | FindingKind::FitnessRule
                            | FindingKind::QualityGoal
                    ) && f.severity == Severity::Info)
            })
            .count();
        (n > 0).then(|| format!("{n} {}", pluralize(kind_label(kind), n)))
    })
    .collect();
    let body = if counts.is_empty() {
        "no findings".to_string()
    } else {
        counts.join(", ")
    };
    format!(
        "{verdict}: {body} ({} modules, {} edges)",
        r.summary.nodes, r.summary.edges
    )
}

/// One finding block, terminated by a newline:
///
/// ```text
/// [scc-3] error cycle
///   members: app/billing, app/tax, domain/money
///   cut: domain/money -> app/tax (score 0.91): Nur 1 Import-Stelle; …
/// ```
fn finding_block(finding: &Finding) -> String {
    let severity = match finding.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    };
    let mut block = format!(
        "[{}] {} {}\n  members: {}\n",
        finding.id,
        severity,
        svelo_core::finding_kind_name(finding.kind),
        member_list(&finding.nodes),
    );
    if let Some(message) = &finding.message {
        block.push_str(&format!("  message: {message}\n"));
    }
    for evidence in &finding.evidence {
        block.push_str(&format!(
            "  evidence: {}:{} {}\n",
            evidence.file, evidence.line, evidence.raw
        ));
    }
    // The top cut is the highest-scoring candidate; on a score tie the
    // first emitted one wins (`.rev().max_by` keeps it — `max_by` alone
    // would return the last).
    match finding
        .suggested_cuts
        .iter()
        .rev()
        .max_by(|a, b| a.score.total_cmp(&b.score))
    {
        Some(cut) => block.push_str(&format!(
            "  cut: {} -> {} (score {}): {}\n",
            cut.from, cut.to, cut.score, cut.reason
        )),
        None => block.push_str("  cut: none\n"),
    }
    block
}

/// Member names joined by `, `, truncated to [`MAX_MEMBERS`] with a
/// trailing `…`; `(none)` for the (degenerate) empty list.
fn member_list(nodes: &[String]) -> String {
    if nodes.is_empty() {
        return "(none)".to_string();
    }
    let mut shown: Vec<&str> = nodes.iter().take(MAX_MEMBERS).map(String::as_str).collect();
    if nodes.len() > MAX_MEMBERS {
        shown.push("…");
    }
    shown.join(", ")
}

/// English summary wording for `kind`, singular, pluralized by `n`.
fn kind_label(kind: FindingKind) -> &'static str {
    match kind {
        FindingKind::Cycle => "cycle",
        FindingKind::LayerViolation => "layer violation",
        FindingKind::MetricThreshold => "metric threshold",
        FindingKind::LayerUnranked => "unranked module",
        FindingKind::DependencyRule => "dependency rule violation",
        FindingKind::OwnershipRule => "ownership rule violation",
        FindingKind::Orphan => "orphan candidate",
        FindingKind::TargetArchitecture => "target architecture violation",
        FindingKind::License => "licence finding",
        FindingKind::Convention => "convention violation",
        FindingKind::SearchQuality => "search quality finding",
        FindingKind::FitnessRule => "fitness rule violation",
        FindingKind::QualityGoal => "quality goal",
    }
}

/// Naive English pluralization: every label in [`kind_label`] pluralizes
/// with a plain `s`.
fn pluralize(label: &str, n: usize) -> String {
    if n == 1 {
        label.to_string()
    } else {
        format!("{label}s")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::to_text;
    use svelo_core::{
        ConfigSource, Finding, FindingKind, HealthLevel, ModuleMetrics, Report, ReviewKpis,
        Severity, Status, SuggestedCut, Summary,
    };

    fn cut(from: &str, to: &str, score: f32, reason: &str) -> SuggestedCut {
        SuggestedCut {
            from: from.to_string(),
            to: to.to_string(),
            score,
            reason: reason.to_string(),
        }
    }

    fn finding(
        kind: FindingKind,
        id: &str,
        severity: Severity,
        nodes: &[&str],
        cuts: Vec<SuggestedCut>,
    ) -> Finding {
        Finding {
            message: None,
            evidence: Vec::new(),
            kind,
            id: id.to_string(),
            severity,
            nodes: nodes.iter().map(|n| n.to_string()).collect(),
            edge_count: 5,
            cycles_sampled: 4,
            sampling: None,
            suggested_cuts: cuts,
        }
    }

    /// Same shape as `json.rs`'s golden sample: one cycle finding with a
    /// suggested cut and one bare layer violation.
    fn sample_report() -> Report {
        Report {
            semantic: None,
            review_kpis: None,
            schema_version: 1,
            summary: Summary {
                nodes: 142,
                edges: 519,
                sccs: 2,
                largest_scc: 7,
                layer_violations: 1,
                status: Status::Fail,
                ccd: 0,
                acd: 0.0,
                nccd: 0.0,
            },
            config: [(("rules".to_string()), ConfigSource::Default)]
                .into_iter()
                .collect(),
            findings: vec![
                finding(
                    FindingKind::Cycle,
                    "scc-3",
                    Severity::Error,
                    &["app/billing", "app/tax", "domain/money"],
                    vec![cut(
                        "domain/money",
                        "app/tax",
                        0.91,
                        "Nur 1 Import-Stelle; Trennen bricht 4 von 4 Zyklen.",
                    )],
                ),
                finding(
                    FindingKind::LayerViolation,
                    "lv-1",
                    Severity::Info,
                    &["domain/money", "app/report"],
                    Vec::new(),
                ),
            ],
            metrics: [(
                "domain/money".to_string(),
                ModuleMetrics {
                    fan_in: 5,
                    fan_out: 0,
                    instability: 0.0,
                    in_cycle: false,
                },
            )]
            .into_iter()
            .collect(),
        }
    }

    #[test]
    fn to_text_matches_golden() {
        assert_eq!(
            to_text(&sample_report()),
            "FAIL: 1 cycle, 1 layer violation (142 modules, 519 edges)\n\n[scc-3] error cycle\n  members: app/billing, app/tax, domain/money\n  cut: domain/money -> app/tax (score 0.91): Nur 1 Import-Stelle; Trennen bricht 4 von 4 Zyklen.\n\n[lv-1] info layer_violation\n  members: domain/money, app/report\n  cut: none\n"
        );
    }

    #[test]
    fn to_text_passes_clean_reports_without_blocks() {
        let mut report = sample_report();
        report.findings.clear();
        report.summary.status = Status::Pass;
        assert_eq!(
            to_text(&report),
            "PASS: no findings (142 modules, 519 edges)\n"
        );
    }

    #[test]
    fn zero_cycles_preserves_semantic_coverage_limitations() {
        let mut report = sample_report();
        report.findings.clear();
        report.summary.status = Status::Pass;
        report.summary.sccs = 0;
        report.semantic = Some(svelo_core::SemanticDependencyCoverage {
            status: "partial".into(),
            projected_calls: 7,
            skipped_project_calls: 2,
            ..Default::default()
        });
        let rendered = to_text(&report);
        assert!(rendered.contains("Semantic dependencies: partial"));
        assert!(rendered.contains("7 resolved call sites"));
        assert!(rendered.contains("2 unmapped project calls"));
        assert!(rendered.contains("No detected cycles is not proof of an acyclic codebase"));
        assert!(rendered.contains("runtime wiring is not covered"));
    }

    #[test]
    fn to_text_wraps_members_at_five_names() {
        let mut report = sample_report();
        report.findings = vec![finding(
            FindingKind::Cycle,
            "scc-9",
            Severity::Warning,
            &[
                "a", "b", "c", "d", "e", "f", "g", // six and seven are hidden
            ],
            Vec::new(),
        )];
        assert!(to_text(&report).contains("  members: a, b, c, d, e, …\n"));
        assert!(!to_text(&report).contains("f"));
    }

    #[test]
    fn to_text_counts_every_kind_in_declaration_order() {
        let mut report = sample_report();
        report.summary.status = Status::Pass;
        report.findings = vec![
            finding(
                FindingKind::LayerUnranked,
                "u-2",
                Severity::Info,
                &["x"],
                Vec::new(),
            ),
            finding(
                FindingKind::LayerViolation,
                "lv-3",
                Severity::Info,
                &["y"],
                Vec::new(),
            ),
            finding(
                FindingKind::MetricThreshold,
                "mt-1",
                Severity::Warning,
                &["z"],
                Vec::new(),
            ),
            finding(
                FindingKind::Cycle,
                "scc-1",
                Severity::Error,
                &["c"],
                Vec::new(),
            ),
            finding(
                FindingKind::MetricThreshold,
                "mt-2",
                Severity::Warning,
                &["w"],
                Vec::new(),
            ),
        ];
        // Sorted by kind (not by the order the findings appear in), pluralized.
        let first_line = to_text(&report)
            .lines()
            .next()
            .expect("summary line")
            .to_string();
        assert_eq!(
            first_line,
            "PASS: 1 cycle, 1 layer violation, 2 metric thresholds, 1 unranked module \
             (142 modules, 519 edges)"
        );
    }

    #[test]
    fn a_licence_coverage_warning_is_no_violation_in_the_headline() {
        let mut report = sample_report();
        report.summary.status = Status::Pass;
        report.findings = vec![finding(
            FindingKind::License,
            "license-coverage",
            Severity::Warning,
            &["."],
            Vec::new(),
        )];
        let first_line = to_text(&report)
            .lines()
            .next()
            .expect("summary line")
            .to_string();
        assert_eq!(
            first_line,
            "PASS: 1 licence finding (142 modules, 519 edges)"
        );
    }

    #[test]
    fn to_text_shows_highest_scoring_cut_first_wins_ties() {
        let mut report = sample_report();
        report.findings = vec![finding(
            FindingKind::Cycle,
            "scc-4",
            Severity::Error,
            &["a", "b"],
            vec![
                cut("a", "b", 0.5, "lower"),
                cut("b", "c", 0.9, "best"),
                cut("c", "d", 0.9, "tie: first wins"),
            ],
        )];
        assert!(
            to_text(&report).contains("  cut: b -> c (score 0.9): best\n"),
            "{}",
            to_text(&report)
        );
    }

    #[test]
    fn to_text_is_plain_and_trailing_newline_terminated() {
        let text = to_text(&sample_report());
        // Pipe-safe: no ANSI escapes anywhere.
        assert!(!text.contains('\u{1b}'));
        assert!(text.ends_with('\n'));
        assert!(!text.ends_with("\n\n"));
        // Determinism: same input, same bytes.
        assert_eq!(text, to_text(&sample_report()));
    }

    #[test]
    fn repository_control_chars_are_escaped_visibly() {
        let payload = "x\x1b]0;X\x07\x1b[31m\u{7f}\u{9b}";
        let mut report = sample_report();
        report.findings[0].nodes = vec![payload.into()];
        report.findings[0].message = Some(format!("{payload}\nnext"));
        let text = to_text(&report);
        assert!(
            !text.contains(['\x1b', '\x07', '\u{7f}', '\u{9b}']),
            "{text}"
        );
        assert!(text.contains(r"members: x\u{1b}]0;X\u{7}\u{1b}[31m\u{7f}\u{9b}"));
        assert!(text.contains("\nnext\n"), "newlines stay");
    }

    #[test]
    fn to_text_handles_empty_member_lists() {
        let mut report = sample_report();
        report.findings = vec![finding(
            FindingKind::LayerViolation,
            "lv-9",
            Severity::Info,
            &[],
            Vec::new(),
        )];
        assert!(to_text(&report).contains("  members: (none)\n"));
    }

    #[test]
    fn review_kpis_absent_keeps_the_output_free_of_a_table() {
        // The KPI block is additive: without it the text report is the
        // pre-R26 output byte for byte (the goldens above pin that).
        assert!(!to_text(&sample_report()).contains("Review KPIs:"));
    }

    #[test]
    fn review_kpis_render_one_row_per_kpi() {
        let mut report = sample_report();
        report.review_kpis = Some(ReviewKpis {
            tangledness: Some(svelo_core::Tangledness {
                tangled_nodes: 4,
                total: 10,
                quote: 0.4,
            }),
            debt: Some(svelo_core::DebtDensity {
                markers: 6,
                loc: 0,
                per_kloc: None,
                by_kind: BTreeMap::new(),
            }),
            dependencies: Some(svelo_core::DependencyInventory {
                total: 12,
                by_ecosystem: BTreeMap::new(),
                stale_count: None,
                dependencies: Vec::new(),
                notes: Vec::new(),
            }),
            health: Some(svelo_core::HealthIndex {
                score: Some(85.0),
                level: Some(HealthLevel::Green),
                trend: Some(2.5),
                parts: BTreeMap::new(),
            }),
            ..ReviewKpis::default()
        });
        let text = to_text(&report);
        assert!(text.contains("Review KPIs:\n"));
        assert!(text.contains("tangledness"));
        assert!(text.contains("0.40"));
        assert!(text.contains("6 markers, 0 loc"));
        assert!(text.contains("12 deps, stale not measured"));
        // Health is the one row carrying a real delta and ampel; the
        // column labels stay fixed, values right-aligned.
        assert!(text.contains("+2.5  ampel green"));
        // Unmeasured KPIs stay visible as "not measured", not as 0.
        assert!(text.contains("zones"));
        assert!(text.contains("not measured"));
        // Deterministic.
        assert_eq!(text, to_text(&report));
    }

    fn gap(path: &str, coverage: Option<f64>) -> svelo_core::RiskCoverageGap {
        svelo_core::RiskCoverageGap {
            path: path.into(),
            hotspot: 10.0,
            coverage,
            gap: coverage.map(|c| 10.0 * (1.0 - c)),
        }
    }

    fn risk_row(gaps: Vec<svelo_core::RiskCoverageGap>) -> String {
        let mut report = sample_report();
        report.review_kpis = Some(ReviewKpis {
            risk_gaps: gaps,
            ..ReviewKpis::default()
        });
        to_text(&report)
            .lines()
            .find(|l| l.trim_start().starts_with("risk_coverage_gaps"))
            .expect("risk row")
            .to_string()
    }

    #[test]
    fn risk_gaps_without_coverage_are_not_measured_not_a_count() {
        let row = risk_row(vec![gap("a.rs", None), gap("b.rs", None)]);
        assert!(row.contains("not measured"), "{row}");
    }

    #[test]
    fn risk_gaps_count_only_measured_uncovered_files() {
        // Fully covered (gap 0) and unmeasured files are no gaps.
        let row = risk_row(vec![
            gap("a.rs", Some(0.0)),
            gap("b.rs", Some(1.0)),
            gap("c.rs", None),
        ]);
        assert!(row.contains(" 1  delta"), "{row}");
    }

    #[test]
    fn quality_goal_findings_render_in_summary_and_blocks_with_escaping() {
        let mut report = sample_report();
        report.summary.status = Status::Fail;
        let mut breach = finding(
            FindingKind::QualityGoal,
            "goal:low-latency:p95_latency_ms",
            Severity::Error,
            &["api/orders"],
            Vec::new(),
        );
        breach.message =
            Some("Goal \"Low Latency\" (performance_efficiency): 420ms > 250ms\x1b[31m".into());
        let mut fixed_note = finding(
            FindingKind::QualityGoal,
            "goal:old:scc-1",
            Severity::Info,
            &[],
            Vec::new(),
        );
        fixed_note.message = Some("Fixed: `goal:old:scc-1` no longer occurs.".into());
        report.findings = vec![breach, fixed_note];

        let rendered = to_text(&report);
        let first_line = rendered.lines().next().expect("summary line");
        assert!(first_line.contains("1 quality goal"), "{first_line}");
        assert!(!first_line.contains("2 quality goal"), "{first_line}");
        assert!(
            rendered.contains("[goal:low-latency:p95_latency_ms] error quality_goal\n"),
            "{rendered}"
        );
        assert!(rendered.contains(r"420ms > 250ms\u{1b}[31m"), "{rendered}");
        assert!(!rendered.contains('\x1b'), "{rendered}");
        assert_eq!(rendered, to_text(&report));
    }
}
