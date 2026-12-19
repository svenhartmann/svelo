//! Explicit dependency-advisory scans; cached reads never invoke the scanner.
use std::path::Path;

use svelo_engine::core::ClassificationEvidenceLevel;
use svelo_engine::core::display::one_line;
use svelo_engine::{
    SecurityReport, SecurityScanOptions, load_config, read_security, scan_security,
};

use crate::args::{Cli, Command, Format};
use crate::output::{EXIT_ERROR, EXIT_FOUND, EXIT_OK, analysis_error, emit, usage};

pub(crate) struct SecurityFlags {
    pub cached: bool,
    pub fail_on_found: bool,
    pub include_boundaries: bool,
}

pub(crate) fn standalone(cli: &Cli, root: &Path) -> Option<i32> {
    let Command::Security(args) = &cli.command else {
        return None;
    };
    let crate::args::SecurityArgs {
        cached,
        offline,
        cache_dir,
        fail_on_found,
        include_boundaries,
        ..
    } = args.as_ref();
    Some(run(
        cli,
        root,
        SecurityFlags {
            cached: *cached,
            fail_on_found: *fail_on_found,
            include_boundaries: *include_boundaries,
        },
        &SecurityScanOptions {
            offline: *offline,
            cache_dir: cache_dir.clone(),
        },
    ))
}

/// A line of text output; the whole line, repository share included, passes `one_line`.
macro_rules! line {
    ($($arg:tt)*) => {
        outln!("{}", one_line(&format!($($arg)*)))
    };
}

pub(crate) fn run(
    cli: &Cli,
    root: &Path,
    flags: SecurityFlags,
    options: &SecurityScanOptions,
) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage("security supports text and json");
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(error) => return analysis_error(error),
    };
    let report = if flags.cached {
        read_security(root, &loaded.config)
    } else {
        let report = match scan_security(root, &loaded.config, options) {
            Ok(report) => report,
            Err(error) => return analysis_error(error),
        };
        if let Err(error) = crate::project_files::ensure_ignore_rules(root) {
            return analysis_error(error);
        }
        report
    };
    if !cli.quiet {
        if cli.format == Format::Json {
            emit(&serde_json::to_string_pretty(&report).expect("security report serializes"));
        } else {
            print_report(&report);
        }
    }
    let include_boundaries =
        flags.include_boundaries || loaded.config.security.trust_boundaries.check;
    let include_heuristic = loaded
        .config
        .security
        .trust_boundaries
        .include_heuristic_in_gate;
    exit_code(
        &report,
        flags.fail_on_found,
        include_boundaries,
        include_heuristic,
    )
}

/// Advisories and configuration findings both fail the gate; boundary findings
/// fail only when `--include-boundaries` or `[security.trust_boundaries] check = true` is active.
fn exit_code(
    report: &SecurityReport,
    fail_on_found: bool,
    include_boundaries: bool,
    include_heuristic: bool,
) -> i32 {
    let boundary_found = include_boundaries
        && report.boundary_findings.iter().any(|f| {
            include_heuristic || f.evidence_level == ClassificationEvidenceLevel::Declared
        });
    let found = !(report.findings.is_empty() && report.configuration.is_empty()) || boundary_found;
    if matches!(report.status.as_str(), "not_scanned" | "error")
        || (fail_on_found && report.status != "ready")
    {
        EXIT_ERROR
    } else if fail_on_found && found {
        EXIT_FOUND
    } else {
        EXIT_OK
    }
}

fn print_report(report: &SecurityReport) {
    line!(
        "Dependency security: {} · {} packages · {} advisories",
        report.status,
        report.packages_scanned,
        report.findings.len()
    );
    line!(
        "Scanner: {} {} · scanned: {} · database: {}",
        report.scanner,
        report.scanner_version.as_deref().unwrap_or("unknown"),
        report.scanned_at.as_deref().unwrap_or("not available"),
        report
            .database_updated_at
            .as_deref()
            .unwrap_or("not available")
    );
    line!(
        "{}",
        ["critical", "high", "medium", "low", "unknown"]
            .map(|severity| format!(
                "{severity}: {}",
                report
                    .findings
                    .iter()
                    .filter(|f| f.severity == severity)
                    .count()
            ))
            .join(" · ")
    );
    for target in &report.targets {
        line!(
            "  {} ({}, {} packages)",
            one_line(&target.path),
            target.ecosystem,
            target.packages
        );
    }
    for finding in &report.findings {
        line!(
            "{} {} · {} {} · fix: {}",
            finding.severity.to_uppercase(),
            finding.id,
            one_line(&finding.package),
            finding.installed_version,
            finding.fixed_version.as_deref().unwrap_or("not reported")
        );
        line!("  {}", finding.title);
        line!(
            "  {}",
            finding
                .targets
                .iter()
                .map(|t| one_line(t))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if let Some(url) = &finding.url {
            line!("  {url}");
        }
    }
    line!("Configuration findings: {}", report.configuration.len());
    for row in &report.configuration {
        line!(
            "{}:{}  {}  {}{}",
            one_line(&row.file),
            row.line,
            row.rule,
            one_line(&row.key),
            row.engine
                .as_ref()
                .map_or(String::new(), |engine| format!(" [{}]", one_line(engine)))
        );
    }
    print_boundary_findings(report);
    for diagnostic in &report.diagnostics {
        line!("Note: {diagnostic}");
    }
    line!(
        "Known dependency advisories at the recorded database date; runtime exploitability and application code are not assessed."
    );
}

fn print_boundary_findings(report: &SecurityReport) {
    if report.boundary_findings.is_empty() {
        return;
    }
    let declared = report
        .boundary_findings
        .iter()
        .filter(|f| f.evidence_level == ClassificationEvidenceLevel::Declared)
        .count();
    let heuristic = report.boundary_findings.len() - declared;
    line!(
        "Trust boundary & PII findings: {} (declared: {} · heuristic_candidate: {})",
        report.boundary_findings.len(),
        declared,
        heuristic
    );
    for f in &report.boundary_findings {
        let tier = match f.evidence_level {
            ClassificationEvidenceLevel::Declared => "declared",
            ClassificationEvidenceLevel::HeuristicCandidate => "heuristic_candidate",
        };
        line!(
            "  {} [{}] {} · {} — {}",
            f.severity.to_uppercase(),
            tier,
            f.rule,
            f.subject,
            f.message
        );
        if !f.lineage.is_empty() {
            line!("    lineage: {}", f.lineage.join(" -> "));
        }
        if let Some(caveat) = &f.caveat {
            line!("    note: {caveat}");
        }
    }
}
