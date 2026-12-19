//! `svelo blame-cycle` and `svelo blame-finding` CLI commands (ADR 0029).

use std::path::Path;
use std::str::FromStr;

use svelo_engine::{
    BlameConfidence, BlameMode, BlameMonotonicity, BlameOptions, BlameReport, BlameStatus,
    BlameTarget, CycleMatchMode, HARD_BLAME_MAX_PROBES, IntroductionKind, TransitionKind,
    blame_finding, load_config,
};

use crate::args::{BlameCycleArgs, BlameFindingArgs, Cli, Format, format_label};
use crate::output::{EXIT_OK, analysis_error, emit, to_pretty_json, usage};

pub(crate) fn run_cycle(cli: &Cli, root: &Path, args: &BlameCycleArgs) -> i32 {
    let finding_args = BlameFindingArgs {
        path: args.path.clone(),
        cycle: args.cycle.clone(),
        edge: args.edge.clone(),
        layer_violation: None,
        shared_table: None,
        match_mode: args.match_mode.clone(),
        since: args.since.clone(),
        from: args.from.clone(),
        to: args.to.clone(),
        mode: args.mode.clone(),
        max_probes: args.max_probes,
        format: args.format,
    };
    run_finding(cli, root, &finding_args)
}

pub(crate) fn run_finding(cli: &Cli, root: &Path, args: &BlameFindingArgs) -> i32 {
    if !matches!(args.format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': blame supports text and json",
            format_label(args.format)
        ));
    }
    if args.max_probes == 0 || args.max_probes > HARD_BLAME_MAX_PROBES {
        return usage(format!(
            "--max-probes must be between 1 and {HARD_BLAME_MAX_PROBES}"
        ));
    }
    let target = match parse_target(args) {
        Ok(target) => target,
        Err(msg) => return usage(msg),
    };
    let mode = match BlameMode::from_str(&args.mode) {
        Ok(mode) => mode,
        Err(err) => return usage(err.to_string()),
    };
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let since = if args.from.is_some() {
        None
    } else {
        Some(args.since.clone().unwrap_or_else(|| "12.months".into()))
    };
    let options = BlameOptions {
        from_ref: args.from.clone(),
        since,
        to_ref: args.to.clone(),
        mode,
        max_probes: args.max_probes,
    };
    let report = match blame_finding(root, &loaded, &target, &options) {
        Ok(report) => report,
        Err(err) => return analysis_error(err),
    };
    if cli.quiet {
        return EXIT_OK;
    }
    match args.format {
        Format::Json => {
            let value = serde_json::to_value(&report).expect("blame report serializes");
            emit(&to_pretty_json(&value));
        }
        _ => print_text(&report),
    }
    EXIT_OK
}

fn parse_target(args: &BlameFindingArgs) -> Result<BlameTarget, String> {
    let count = [
        args.cycle.is_some(),
        args.edge.is_some(),
        args.layer_violation.is_some(),
        args.shared_table.is_some(),
    ]
    .into_iter()
    .filter(|flag| *flag)
    .count();
    if count != 1 {
        return Err(
            "specify exactly one target: --cycle, --edge, --layer-violation, or --shared-table"
                .into(),
        );
    }
    if let Some(cycle) = args.cycle.as_deref() {
        let mode_str = args.match_mode.trim().to_ascii_lowercase();
        if mode_str == "edge" {
            return Err("--match edge requires --edge FROM->TO".into());
        }
        let match_mode = CycleMatchMode::from_str(&mode_str).map_err(|e| e.to_string())?;
        return Ok(BlameTarget::Cycle {
            cycle_hash: cycle.trim().to_string(),
            nodes: Vec::new(),
            match_mode,
        });
    }
    if let Some(edge) = args.edge.as_deref() {
        let (from, to) = parse_arrow_pair(edge, "--edge")?;
        return Ok(BlameTarget::CycleEdge { from, to });
    }
    if let Some(layer) = args.layer_violation.as_deref() {
        let (from, to) = parse_arrow_pair(layer, "--layer-violation")?;
        return Ok(BlameTarget::LayerViolation { from, to });
    }
    let raw = args.shared_table.as_deref().unwrap_or_default().trim();
    if raw.is_empty() {
        return Err("--shared-table must not be empty".into());
    }
    let (schema, table) = match raw.split_once('.') {
        Some((s, t)) if !s.trim().is_empty() && !t.trim().is_empty() => {
            (Some(s.trim().to_string()), t.trim().to_string())
        }
        Some(_) => return Err("--shared-table expects TABLE or SCHEMA.TABLE".into()),
        None => (None, raw.to_string()),
    };
    Ok(BlameTarget::SharedTable { schema, table })
}

fn parse_arrow_pair(raw: &str, flag: &str) -> Result<(String, String), String> {
    let Some((left, right)) = raw.split_once("->") else {
        return Err(format!("{flag} expects FROM->TO, got {raw:?}"));
    };
    let (from, to) = (left.trim(), right.trim());
    if from.is_empty() || to.is_empty() {
        return Err(format!("{flag} expects non-empty FROM->TO, got {raw:?}"));
    }
    Ok((from.to_string(), to.to_string()))
}

fn print_text(report: &BlameReport) {
    outln!("status: {}", status_label(report.status));
    outln!("confidence: {}", confidence_label(report.confidence));
    outln!("monotonicity: {}", monotonicity_label(report.monotonicity));
    outln!(
        "semantic: {} | mode: {} | probes: {} | cache_hits: {} | commits: {}",
        report.semantic_status,
        report.mode,
        report.probes_used,
        report.cache_hits,
        report.commits_in_range,
    );
    if let Some(kind) = report.introduction_kind {
        outln!("introduction_kind: {}", intro_label(kind));
    }
    print_culprit(report);
    print_evidence(report);
    print_notes(report);
}

fn print_culprit(report: &BlameReport) {
    if let Some(culprit) = &report.culprit {
        outln!("culprit: {} ({})", culprit.sha, culprit.short_sha);
        outln!("author: {} <{}>", culprit.author, culprit.email);
        outln!("date: {}", culprit.date);
        outln!("subject: {}", culprit.subject);
        outln!("is_merge: {}", culprit.is_merge);
        if !culprit.changed_files.is_empty() {
            outln!("changed_files: {}", culprit.changed_files.join(", "));
        }
    }
    if let Some(merge) = &report.merge_commit
        && report.culprit.as_ref().is_none_or(|c| c.sha != merge.sha)
    {
        outln!(
            "merge_commit: {} ({}) {}",
            merge.short_sha,
            merge.date,
            merge.subject
        );
    }
}

fn print_evidence(report: &BlameReport) {
    if !report.introducing_edges.is_empty() {
        outln!("introducing_edges:");
        for edge in &report.introducing_edges {
            outln!(
                "  {} -> {} ({}:{}) {}",
                edge.from,
                edge.to,
                edge.file,
                edge.line,
                edge.raw.trim()
            );
        }
    }
    if let Some(pred) = &report.predecessor_cycle {
        outln!(
            "predecessor_cycle: [{}] + [{}]",
            pred.nodes.join(", "),
            pred.added_nodes.join(", ")
        );
    }
    if report.transitions.len() > 1 {
        outln!("transitions:");
        for tr in &report.transitions {
            outln!(
                "  {} {} {} {}",
                transition_label(tr.kind),
                tr.date,
                tr.short_sha,
                tr.subject
            );
        }
    }
}

fn print_notes(report: &BlameReport) {
    if !report.uncertain_commits.is_empty() {
        outln!("uncertain_commits: {}", report.uncertain_commits.join(", "));
    }
    for gap in &report.gaps {
        outln!("gap: {gap}");
    }
    for diag in &report.evidence.diagnostics {
        outln!("note: {diag}");
    }
    for limitation in &report.limitations {
        outln!("limitation: {limitation}");
    }
}

fn status_label(status: BlameStatus) -> &'static str {
    match status {
        BlameStatus::Found => "found",
        BlameStatus::UncommittedOrAbsentAtHead => "uncommitted_or_absent_at_head",
        BlameStatus::PreExisting => "pre_existing",
        BlameStatus::Uncertain => "uncertain",
    }
}

fn confidence_label(confidence: BlameConfidence) -> &'static str {
    match confidence {
        BlameConfidence::ExactTransition => "exact_transition",
        BlameConfidence::BoundedRange => "bounded_range",
        BlameConfidence::NotApplicable => "not_applicable",
    }
}

fn monotonicity_label(m: BlameMonotonicity) -> &'static str {
    match m {
        BlameMonotonicity::AssumedMonotonic => "assumed_monotonic",
        BlameMonotonicity::MonotonicVerified => "monotonic_verified",
        BlameMonotonicity::NonMonotonicOscillating => "non_monotonic_oscillating",
    }
}

fn intro_label(kind: IntroductionKind) -> &'static str {
    match kind {
        IntroductionKind::DirectCommit => "direct_commit",
        IntroductionKind::MergeInteraction => "merge_interaction",
        IntroductionKind::MergedBranchCommit => "merged_branch_commit",
        IntroductionKind::SccExpanded => "scc_expanded",
    }
}

fn transition_label(kind: TransitionKind) -> &'static str {
    match kind {
        TransitionKind::Introduced => "introduced",
        TransitionKind::Resolved => "resolved",
        TransitionKind::Reintroduced => "reintroduced",
    }
}
