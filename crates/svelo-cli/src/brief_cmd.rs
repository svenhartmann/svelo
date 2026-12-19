//! `svelo verify-brief` and shared output formatting for `--brief` (ADR 0031).

use std::path::Path;

use svelo_engine::analysis::{BriefCheckStatus, BriefVerificationResult, RefactoringBrief};
use svelo_engine::{
    Level, analyze_run, empty_analysis_error, load_config, read_brief_file, render_brief_markdown,
    verify_project_brief,
};

use crate::args::{Cli, Format, format_label};
use crate::output::{EXIT_FOUND, EXIT_OK, analysis_error, emit, usage};

/// Resolve the effective output format for `--brief`: Markdown by default,
/// or explicit `--format md|markdown|json`; any other value is a usage error.
pub(crate) fn resolve_brief_format(cli: &Cli, sub_format: Format) -> Result<Format, i32> {
    if !cli.format_explicit {
        return Ok(Format::Markdown);
    }
    if matches!(sub_format, Format::Markdown | Format::Json) {
        return Ok(sub_format);
    }
    Err(usage(format!(
        "invalid value '{}' for '--format': --brief supports md/markdown and json",
        format_label(sub_format)
    )))
}

/// Render `brief` as Markdown or JSON and write it to `out` or stdout.
pub(crate) fn emit_brief(
    cli: &Cli,
    brief: &RefactoringBrief,
    sub_format: Format,
    out: Option<&Path>,
) -> i32 {
    let format = match resolve_brief_format(cli, sub_format) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let text = match format {
        Format::Json => format!(
            "{}\n",
            serde_json::to_string_pretty(brief).expect("brief serializes")
        ),
        _ => render_brief_markdown(brief),
    };
    if let Some(path) = out {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            return analysis_error(format!("creating {}: {err}", parent.display()));
        }
        if let Err(err) = std::fs::write(path, text.as_bytes()) {
            return analysis_error(format!("writing {}: {err}", path.display()));
        }
        if cli.verbose && !cli.quiet {
            outln!("brief {} written to {}", brief.brief_id, path.display());
        }
        return EXIT_OK;
    }
    if !cli.quiet {
        emit(&text);
    }
    EXIT_OK
}

/// Handler for `svelo verify-brief <BRIEF.json> [PFAD] [--format text|json]`.
pub(crate) fn verify(cli: &Cli, root: &Path, brief_path: &Path, format: Format) -> i32 {
    if !matches!(format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': verify-brief supports text and json",
            format_label(format)
        ));
    }
    let brief = match read_brief_file(brief_path) {
        Ok(b) => b,
        Err(err) => return analysis_error(err),
    };
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(l) => l,
        Err(err) => return analysis_error(err),
    };
    let run = match analyze_run(root, &loaded, Level::Module) {
        Ok(r) => r,
        Err(err) => return analysis_error(err),
    };
    if let Some(msg) = empty_analysis_error(root, &run.graph) {
        return analysis_error(msg);
    }
    let result = match verify_project_brief(&brief, &run.effective_config(), &run.graph) {
        Ok(r) => r,
        Err(err) => return analysis_error(err),
    };
    if !cli.quiet {
        match format {
            Format::Json => emit(
                &serde_json::to_string_pretty(&result).expect("verification result serializes"),
            ),
            _ => emit_verification_text(&result),
        }
    }
    if result.status == BriefCheckStatus::Pass {
        EXIT_OK
    } else {
        EXIT_FOUND
    }
}

fn emit_verification_text(result: &BriefVerificationResult) {
    let header = match result.status {
        BriefCheckStatus::Pass => "PASS",
        BriefCheckStatus::Fail => "FAIL",
    };
    outln!(
        "{header}: brief {} (SCCs: {} [expected {}], ACD: {:.3} [expected {:.3}])",
        result.brief_id,
        result.metrics.scc_count_actual,
        result.metrics.scc_count_expected,
        result.metrics.acd_actual,
        result.metrics.acd_expected
    );
    for check in &result.checks {
        let tag = match check.status {
            BriefCheckStatus::Pass => "pass",
            BriefCheckStatus::Fail => "fail",
        };
        outln!("  [{tag}] {}: {}", check.check, check.message);
        for r in &check.evidence {
            outln!("    {}:{}: {}", r.file, r.line, r.raw);
        }
    }
}
