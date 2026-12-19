//! `svelo adr`: deterministic ADR-to-code drift report (F3).
//!
//! Exit codes (Kap. 9): `0` ok · `1` drifted ADRs with `--fail-on-drift` ·
//! `2` usage error · `3` analysis/config/IO error.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::path::Path;

use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrGuardAssessment, AdrGuardStatus,
};
use svelo_engine::{Level, analyze_adr_drift, analyze_run, evaluate_fitness_rules, load_config};

use crate::args::{AdrArgs, Cli, Format};
use crate::output::{EXIT_FOUND, EXIT_OK, analysis_error, emit, emit_json, usage};

/// Handler for `Command::Adr`.
pub(crate) fn run(cli: &Cli, root: &Path, args: &AdrArgs) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': adr supports text and json",
            cli.format_name()
        ));
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let run = match analyze_run(root, &loaded, Level::Module) {
        Ok(run) => run,
        Err(err) => return analysis_error(err),
    };
    let mut findings = run.report.findings.clone();
    match evaluate_fitness_rules(root, &run.config, &run.graph, &run.report) {
        Ok(fitness) => findings.extend(fitness),
        Err(err) => return analysis_error(err),
    }
    let report = analyze_adr_drift(root, &run.config, &run.graph, &findings);
    if !cli.quiet {
        match cli.format {
            Format::Json => emit_json(|w| serde_json::to_writer_pretty(w, &report)),
            _ => emit(&render_text(&report)),
        }
    }
    if args.fail_on_drift && report.summary.drifted > 0 {
        EXIT_FOUND
    } else {
        EXIT_OK
    }
}

/// Deterministic human-readable rendering of the ADR drift summary, table, and guards.
fn render_text(report: &AdrDriftReport) -> String {
    let mut out = String::new();
    let s = &report.summary;
    let _ = writeln!(
        out,
        "ADR drift: {} total · {} enforced · {} drifted · {} paper_adr · {} unmeasured · {} superseded",
        s.total, s.enforced, s.drifted, s.paper_adr, s.unmeasured, s.superseded
    );
    if report.decisions.is_empty() {
        let _ = writeln!(
            out,
            "No ADRs configured. Declare [[architecture.decisions]] or [architecture] adr_dir in svelo.toml."
        );
        return out;
    }
    let (id_w, status_w, decision_w) = column_widths(&report.decisions);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "{:<id_w$}  {:<status_w$}  {:<decision_w$}  TITLE",
        "ADR", "STATUS", "DECISION"
    );
    for decision in &report.decisions {
        write_decision(&mut out, decision, id_w, status_w, decision_w);
    }
    out
}

fn column_widths(decisions: &[AdrAssessment]) -> (usize, usize, usize) {
    let id_w = decisions
        .iter()
        .map(|d| one_line(&d.id).len())
        .max()
        .unwrap_or(0)
        .max("ADR".len());
    let status_w = decisions
        .iter()
        .map(|d| drift_status_label(d.status).len())
        .max()
        .unwrap_or(0)
        .max("STATUS".len());
    let decision_w = decisions
        .iter()
        .map(|d| decision_status_cell(&d.decision_status).len())
        .max()
        .unwrap_or(0)
        .max("DECISION".len());
    (id_w, status_w, decision_w)
}

fn write_decision(
    out: &mut String,
    decision: &AdrAssessment,
    id_w: usize,
    status_w: usize,
    decision_w: usize,
) {
    let status = drift_status_label(decision.status);
    let dec_status = decision_status_cell(&decision.decision_status);
    let _ = writeln!(
        out,
        "{:<id_w$}  {:<status_w$}  {:<decision_w$}  {}",
        one_line(&decision.id),
        status,
        dec_status,
        one_line(&decision.title)
    );
    for guard in &decision.guards {
        write_guard(out, guard);
    }
}

fn write_guard(out: &mut String, guard: &AdrGuardAssessment) {
    let _ = write!(
        out,
        "  - {} [{}]",
        one_line(&guard.guard),
        guard_status_label(guard.status)
    );
    if let Some(reason) = &guard.reason {
        let _ = write!(out, ": {}", one_line(reason));
    }
    if !guard.finding_ids.is_empty() {
        let _ = write!(out, " ({})", guard.finding_ids.join(", "));
    }
    let _ = writeln!(out);
}

fn decision_status_cell(raw: &str) -> Cow<'_, str> {
    let cleaned = one_line(raw);
    if cleaned.is_empty() {
        Cow::Borrowed("-")
    } else {
        cleaned
    }
}

fn drift_status_label(status: AdrDriftStatus) -> &'static str {
    match status {
        AdrDriftStatus::Enforced => "enforced",
        AdrDriftStatus::Drifted => "drifted",
        AdrDriftStatus::PaperAdr => "paper_adr",
        AdrDriftStatus::Unmeasured => "unmeasured",
        AdrDriftStatus::Superseded => "superseded",
    }
}

fn guard_status_label(status: AdrGuardStatus) -> &'static str {
    match status {
        AdrGuardStatus::Enforced => "enforced",
        AdrGuardStatus::Violated => "violated",
        AdrGuardStatus::Unmeasured => "unmeasured",
        AdrGuardStatus::MissingRule => "missing_rule",
    }
}
