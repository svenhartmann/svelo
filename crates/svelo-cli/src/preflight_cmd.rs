//! `svelo preflight`: deterministic pre-change / pre-PR risk report (F1).
//!
//! Exit codes (Kap. 9): `0` ok · `2` usage error · `3` analysis/config/Git error.

use std::fmt::Write as _;
use std::path::Path;

use svelo_engine::core::{PreflightReport, PreflightScope, PreflightSection};
use svelo_engine::{PreflightRequest, build_preflight, load_config};

use crate::args::{Cli, Format, PreflightArgs, format_label};
use crate::output::{EXIT_OK, analysis_error, emit, emit_json, usage};

/// Handler for `Command::Preflight`.
pub(crate) fn run(cli: &Cli, root: &Path, args: &PreflightArgs) -> i32 {
    if !matches!(args.format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': preflight supports text and json",
            format_label(args.format)
        ));
    }
    let modes = (!args.targets.is_empty()) as u8 + args.base.is_some() as u8 + args.staged as u8;
    if modes != 1 {
        return usage("preflight requires exactly one of --targets, --base or --staged");
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let request = PreflightRequest {
        targets: args.targets.clone(),
        base: args.base.clone(),
        staged: args.staged,
    };
    let report = match build_preflight(root, &loaded.config, &request) {
        Ok(report) => report,
        Err(err) => return analysis_error(err),
    };
    if !cli.quiet {
        match args.format {
            Format::Json => emit_json(|w| serde_json::to_writer_pretty(w, &report)),
            _ => emit(&render_text(&report)),
        }
    }
    EXIT_OK
}

/// Deterministic human-readable rendering of all six preflight risk signals.
fn render_text(report: &PreflightReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Preflight risk: {}", report.risk_level.as_str());
    write_scope(&mut out, &report.scope);
    for (name, section) in [
        ("layers_and_rules", &report.layers_and_rules),
        ("impact", &report.impact),
        ("tests", &report.tests),
        ("hotspots", &report.hotspots),
        ("reviewers", &report.reviewers),
        ("security", &report.security),
    ] {
        write_section(&mut out, name, section);
    }
    if !report.warnings.is_empty() {
        let _ = writeln!(out, "warnings ({}):", report.warnings.len());
        for warning in &report.warnings {
            let _ = writeln!(out, "  - {warning}");
        }
    }
    out
}

fn write_scope(out: &mut String, scope: &PreflightScope) {
    let _ = write!(out, "Scope: {}", scope.mode);
    if let Some(base) = &scope.base {
        let _ = write!(out, " (base: {base})");
    }
    if scope.staged {
        let _ = write!(out, " (staged)");
    }
    let _ = writeln!(out, " — {} target(s)", scope.targets.len());
    for target in &scope.targets {
        let _ = writeln!(out, "  * {target}");
    }
    if !scope.unresolved_targets.is_empty() {
        let _ = writeln!(out, "  unresolved: {}", scope.unresolved_targets.join(", "));
    }
}

fn write_section(out: &mut String, name: &str, section: &PreflightSection) {
    let count = section
        .count
        .map_or_else(String::new, |n| format!(" ({n})"));
    let _ = writeln!(
        out,
        "{name} [{}]{count}: {}",
        section.status.as_str(),
        section.summary
    );
    for item in &section.items {
        let _ = writeln!(out, "  - {item}");
    }
}
