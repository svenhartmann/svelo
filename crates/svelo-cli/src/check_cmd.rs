//! Optional Git diff and relative ACD gate around the existing check command.
use crate::args::{CheckArgs, Cli, Format};
use crate::output::{EXIT_FOUND, EXIT_OK, analysis_error, emit, usage};
use crate::sarif::to_sarif;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use svelo_engine::core::{Finding, FindingKind, Report, Severity};
/// The baseline reader `baseline diff` shares with the gate.
pub(crate) use svelo_engine::read_baseline;
use svelo_engine::report::{to_json, to_text};
use svelo_engine::{
    LoadedConfig, ViewNotes, accepted_by_note, apply_goal_baseline, check_gate_findings,
    compare_to_ref, gate_fails, goal_gate_findings, note_value, note_word, noted_gaps,
    noted_gaps_value, read_trend,
};
pub(crate) fn run(
    cli: &Cli,
    root: &Path,
    loaded: &LoadedConfig,
    graph: &svelo_engine::core::Graph,
    report: &Report,
    args: &CheckArgs,
) -> i32 {
    if let Some(code) = precondition_error(root, graph, args.fail_on_acd_regression) {
        return code;
    }
    let comparison = match args
        .base
        .as_deref()
        .map(|base| compare_to_ref(root, loaded, graph, report, base))
        .transpose()
    {
        Ok(value) => value,
        Err(error) => return analysis_error(error),
    };
    let mut checked = report.clone();
    if let Some(comparison) = &comparison {
        checked.findings = comparison.new_findings.clone();
    }
    if let Some(limit) = args.fail_on_acd_regression {
        let history = read_trend(root, 1);
        if comparison.is_none()
            && history.last().is_some_and(|row| {
                row.analysis_scope.as_deref() != Some(&svelo_engine::snapshot_scope(&loaded.config))
            })
        {
            return analysis_error(
                "ACD snapshot scope is missing or differs from current configuration; use --base or create a new snapshot with this scope",
            );
        }
        let previous = match comparison
            .as_ref()
            .map(|c| c.base_summary.acd)
            .or_else(|| history.last().map(|row| row.acd))
        {
            Some(value) => value,
            None => {
                return analysis_error(
                    "ACD regression gate needs --base or a saved snapshot; run svelo snapshot first",
                );
            }
        };
        if report.summary.acd > previous * (1.0 + limit / 100.0) {
            checked.findings.push(Finding {kind:FindingKind::MetricThreshold,id:"metric-acd-regression".into(),severity:Severity::Error,nodes:vec![],edge_count:0,cycles_sampled:0,sampling:None,suggested_cuts:vec![],evidence:vec![],message:Some(format!("ACD rose from {previous:.4} to {:.4}; allowed growth is {limit}%. This measures structural coupling, not elapsed build or runtime cost.",report.summary.acd))});
        }
    }
    // R31/ADR 0016: the `[review]` KPI gates and the `[licenses]` policy
    // join the finding list, so text, json and sarif all carry them. Like
    // the ACD regression gate they speak about the current structure, so
    // they are evaluated even when a comparison replaced the list.
    checked.findings.extend(collect_gate_findings(
        root,
        &loaded.config,
        graph,
        report,
        args.fail_on_goal_findings,
    ));
    let (paths, notes) = match output_inputs(cli, root, loaded) {
        Ok(inputs) => inputs,
        Err(error) => return analysis_error(error),
    };
    let baseline = args
        .baseline
        .as_ref()
        .map(|file| load_baseline(root, loaded, file.as_deref()));
    check(cli, baseline, &checked, comparison.as_ref(), &paths, &notes)
}

fn collect_gate_findings(
    root: &Path,
    config: &svelo_engine::core::Config,
    graph: &svelo_engine::core::Graph,
    report: &Report,
    fail_on_goal_findings: bool,
) -> Vec<Finding> {
    let mut gates = check_gate_findings(root, config, graph, report);
    if fail_on_goal_findings {
        gates.retain(|f| f.kind != FindingKind::QualityGoal);
        gates.extend(goal_gate_findings(root, config, graph, report, true));
    }
    gates
}

/// What the output needs besides the report: the source paths SARIF links
/// to, and the notes for agents on view findings.
fn output_inputs(
    cli: &Cli,
    root: &Path,
    loaded: &LoadedConfig,
) -> Result<(BTreeMap<String, String>, ViewNotes), String> {
    let paths = if cli.format == Format::Sarif {
        svelo_engine::source_reference_paths(root, &loaded.config)
            .map_err(|error| error.to_string())?
    } else {
        Default::default()
    };
    Ok((paths, svelo_engine::view_notes(root, &loaded.config)?))
}

/// The baseline file: `file` as given (relative to the working directory),
/// or `[rules].baseline` under the project `root` — the file MCP reads too.
/// The configured path is repository state: it must stay relative without
/// `..`, and a symlink on its way is refused. An operator `file` is not.
pub(crate) fn baseline_path(
    root: &Path,
    loaded: &LoadedConfig,
    file: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(file) = file {
        return Ok(file.to_path_buf());
    }
    let configured = Path::new(&loaded.config.rules.baseline);
    let mut path = root.to_path_buf();
    for part in configured.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(format!(
                "[rules].baseline {:?} must be a relative path inside the project without `..`",
                configured.display().to_string()
            ));
        }
        path.push(part);
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!(
                "[rules].baseline: {} is a symlink and is not followed",
                path.display()
            ));
        }
    }
    Ok(path)
}

/// The baseline [`baseline_path`] names; the configured one is read
/// descriptor-relative, so a symlink swapped in after the check is not followed.
pub(crate) fn load_baseline(
    root: &Path,
    loaded: &LoadedConfig,
    file: Option<&Path>,
) -> Result<svelo_engine::analysis::Baseline, String> {
    let path = baseline_path(root, loaded, file)?;
    match file {
        Some(_) => read_baseline(&path),
        None => svelo_engine::read_repo_baseline(root, Path::new(&loaded.config.rules.baseline)),
    }
}

/// `baseline write`: an operator `file` is written as given; the
/// repository-controlled `[rules].baseline` only below `.svelo`, through
/// the descriptor-relative writer that never follows a symlink.
pub(crate) fn write_baseline(
    root: &Path,
    loaded: &LoadedConfig,
    file: Option<&Path>,
    baseline: &svelo_engine::analysis::Baseline,
) -> Result<PathBuf, String> {
    let path = baseline_path(root, loaded, file)?;
    let json = serde_json::to_string_pretty(baseline).map_err(|err| err.to_string())?;
    let written = match file {
        Some(_) => crate::insights_cmd::write_document(&path, &format!("{json}\n")),
        None => Path::new(&loaded.config.rules.baseline)
            .strip_prefix(".svelo")
            .map_err(|_| {
                std::io::Error::other(
                    "[rules].baseline must lie below .svelo to be written; pass a file argument",
                )
            })
            .and_then(|relative| {
                svelo_engine::write_project_file(
                    root,
                    relative,
                    format!("{json}\n").as_bytes(),
                    true,
                )
            })
            .map(drop),
    };
    written.map(|()| path).map_err(|err| err.to_string())
}

/// The exit code of a check that must not run: an invalid ACD limit
/// (usage) or an analysis without any source file (error).
fn precondition_error(
    root: &Path,
    graph: &svelo_engine::core::Graph,
    acd_limit: Option<f64>,
) -> Option<i32> {
    if acd_limit.is_some_and(|n| !n.is_finite() || n < 0.0) {
        return Some(usage(
            "--fail-on-acd-regression must be finite and nonnegative",
        ));
    }
    svelo_engine::empty_analysis_error(root, graph).map(analysis_error)
}

/// Gate semantics ([`gate_fails`]): `check` fails (exit 1) as soon as one [`Finding`]
/// has severity `Error` — the same rule that sets
/// [`Report::summary`] to `Fail` (Kap. 5). With `--baseline <DATEI>`
/// (default: [`baseline_path`]), **cycle** findings whose
/// membership hash — Kap. 7's [`svelo_engine::analysis::cycle_hash`] over the finding's sorted
/// member names, the same identity [`svelo_engine::analysis::Baseline`] stores — is present in
/// the baseline are accepted and no longer fail the gate, and so are
/// convention findings by id ([`svelo_engine::apply_convention_baseline`]); every other
/// Error finding (declared layer violations, metric thresholds) fails
/// regardless. A convention finding with an intentional note
/// ([`accepted_by_note`]) is accepted too; every note shows under its
/// finding. The full report is still printed either way; a missing
/// or unparsable baseline file is an IO error (exit 3).
pub(crate) fn check(
    cli: &Cli,
    baseline: Option<Result<svelo_engine::analysis::Baseline, String>>,
    report: &Report,
    comparison: Option<&svelo_engine::Comparison>,
    source_paths: &BTreeMap<String, String>,
    notes: &ViewNotes,
) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json | Format::Sarif) {
        return usage(format!(
            "invalid value '{}' for '--format': check supports text, json and sarif",
            cli.format_name()
        ));
    }
    let baseline = match baseline {
        None => None,
        Some(loaded) => match loaded {
            Ok(baseline) => Some(baseline),
            Err(err) => return analysis_error(err),
        },
    };
    let mut report = report.clone();
    svelo_engine::apply_convention_baseline(&mut report.findings, baseline.as_ref());
    svelo_engine::apply_fitness_baseline(&mut report.findings, baseline.as_ref());
    apply_goal_baseline(&mut report.findings, baseline.as_ref());
    let fails = gate_fails(&report.findings, baseline.as_ref(), notes);
    report.summary.status = if fails {
        svelo_engine::core::Status::Fail
    } else {
        svelo_engine::core::Status::Pass
    };
    if !cli.quiet {
        match cli.format {
            Format::Json => emit(&json(&report, comparison, notes)),
            Format::Sarif => emit(&to_sarif(&report, source_paths, baseline.as_ref(), notes)),
            _ => emit(&text(to_text(&report), &report, notes)),
        }
    }
    if fails { EXIT_FOUND } else { EXIT_OK }
}

/// The report JSON, plus the comparison and, per noted finding, `note` and
/// `accepted_by_note`, and the `noted_gaps` when there are notes.
fn json(
    report: &Report,
    comparison: Option<&svelo_engine::Comparison>,
    notes: &ViewNotes,
) -> String {
    let json = to_json(report, true);
    if comparison.is_none() && notes.is_empty() {
        return json;
    }
    // Preserve the canonical report's f32 number representation.
    let mut value: Value = serde_json::from_str(&json).expect("valid report JSON");
    if let Some(comparison) = comparison {
        value["comparison"] = serde_json::to_value(comparison).expect("comparison serializes");
    }
    if !notes.is_empty() {
        let rows = value["findings"].as_array_mut().expect("findings array");
        for (finding, row) in report.findings.iter().zip(rows) {
            if let Some(d) = notes.get(&finding.id) {
                row["note"] = note_value(d);
                row["accepted_by_note"] = Value::Bool(accepted_by_note(notes, finding));
            }
        }
        value["noted_gaps"] = noted_gaps_value(notes);
    }
    serde_json::to_string_pretty(&value).unwrap()
}

/// `text` with each note under its finding's block (a block starts with
/// `[id] ` and ends at the next blank line) and a "Noted gaps" block.
fn text(mut text: String, report: &Report, notes: &ViewNotes) -> String {
    let line = |d: &svelo_engine::core::ReviewDecision| {
        let note = d.note.replace('\n', "\n    ");
        format!("note ({}, by {}): {note}", note_word(d), d.author)
    };
    for finding in &report.findings {
        let Some(d) = notes.get(&finding.id) else {
            continue;
        };
        let Some(start) = text.find(&format!("\n[{}] ", finding.id)) else {
            continue;
        };
        let end = text[start + 1..]
            .find("\n\n")
            .map_or(text.len(), |e| start + e + 2);
        let mut lines = format!("  {}\n", line(d));
        if accepted_by_note(notes, finding) {
            lines.push_str("  accepted: intentional note; does not fail check\n");
        }
        text.insert_str(end, &lines);
    }
    let gaps: Vec<String> = noted_gaps(notes)
        .map(|d| format!("  [{}] {}\n", d.finding_ref, line(d)))
        .collect();
    if !gaps.is_empty() {
        text.push_str(&format!("\nNoted gaps:\n{}", gaps.concat()));
    }
    text
}

/// Load config and run fast incremental check for `svelo check --changed`.
pub(crate) fn run_changed_standalone(
    cli: &Cli,
    root: &Path,
    changed: &[PathBuf],
    baseline: Option<Option<&Path>>,
    budget_ms: Option<u64>,
) -> i32 {
    let loaded = match svelo_engine::load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    run_changed(cli, root, &loaded, changed, baseline, budget_ms)
}

/// Fast incremental check for `svelo check --changed <FILE>...` (ADR 0031 T06).
pub(crate) fn run_changed(
    cli: &Cli,
    root: &Path,
    loaded: &LoadedConfig,
    changed: &[PathBuf],
    baseline: Option<Option<&Path>>,
    budget_ms: Option<u64>,
) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': check --changed supports text and json",
            cli.format_name()
        ));
    }
    let baseline = match baseline
        .map(|file| load_baseline(root, loaded, file))
        .transpose()
    {
        Ok(b) => b,
        Err(err) => return analysis_error(err),
    };
    let notes = match svelo_engine::view_notes(root, &loaded.config) {
        Ok(n) => n,
        Err(err) => return analysis_error(err),
    };
    let opts = svelo_engine::IncrementalCheckOptions {
        budget_ms,
        allow_full_fallback: budget_ms.is_none(),
    };
    let mut result = match svelo_engine::check_changed_files(root, loaded, changed, &opts) {
        Ok(r) => r,
        Err(err) => return analysis_error(err),
    };
    let fails = if matches!(
        result.status,
        svelo_engine::IncrementalStatus::ColdCacheSkipped
            | svelo_engine::IncrementalStatus::BudgetExceeded
    ) {
        false
    } else {
        svelo_engine::apply_convention_baseline(&mut result.findings, baseline.as_ref());
        let f = gate_fails(&result.findings, baseline.as_ref(), &notes);
        result.status = if f {
            svelo_engine::IncrementalStatus::Fail
        } else {
            svelo_engine::IncrementalStatus::Pass
        };
        f
    };
    if !cli.quiet {
        let out = match cli.format {
            Format::Json => format!(
                "{}\n",
                serde_json::to_string_pretty(&result).expect("incremental result serializes")
            ),
            _ => format_changed_text(&result),
        };
        emit(&out);
    }
    if fails { EXIT_FOUND } else { EXIT_OK }
}

fn format_changed_text(result: &svelo_engine::IncrementalCheckResult) -> String {
    let mut out = format!(
        "{:?}: {} changed file(s), {} new, {} touched, {} resolved (scope: {}, semantic: {}, {} ms)\n",
        result.status,
        result.changed_files.len(),
        result.new_findings.len(),
        result.touched_findings.len(),
        result.resolved_findings.len(),
        result.scope,
        result.semantic_status,
        result.elapsed_ms,
    );
    for finding in &result.findings {
        out.push_str(&format!(
            "  [{:?}] {} ({:?}): {}\n",
            finding.severity,
            finding.id,
            finding.kind,
            finding.nodes.join(" -> ")
        ));
    }
    for diag in &result.diagnostics {
        out.push_str(&format!(
            "  diagnostic [{}] {}: {}\n",
            diag.kind, diag.file, diag.message
        ));
    }
    if let Some(hint) = &result.hint {
        out.push_str(&format!("hint: {hint}\n"));
    }
    out
}
