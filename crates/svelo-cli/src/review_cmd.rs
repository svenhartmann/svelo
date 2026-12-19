//! Review priorities (`hotspots`) and the PR comment.
use crate::args::{Cli, Command, Format};
use crate::output::{EXIT_OK, analysis_error, emit, usage};
use std::path::Path;
use svelo_engine::analysis::analyze_review;
use svelo_engine::core::CanonicalPath;
use svelo_engine::core::{Cut, Graph, SveloError, aggregate};
use svelo_engine::{LoadedConfig, collect_review_sources};

pub(crate) fn run(
    cli: &Cli,
    root: &Path,
    graph: &Graph,
    loaded: &LoadedConfig,
    top: usize,
    since: Option<&str>,
) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage("hotspots supports text and json");
    }
    let depth = if matches!(cli.command.level(), svelo_engine::Level::File) {
        usize::MAX
    } else {
        loaded.config.modules.depth as usize
    };
    let view = aggregate(graph, &Cut::at_depth(graph, depth));
    let result = collect_review_sources(
        root,
        &loaded.config,
        graph,
        since.unwrap_or(&loaded.config.review.git_since),
    )
    .and_then(|sources| analyze_review(graph, &view, &sources, &loaded.config.review.entry_points));
    let mut report = match result {
        Ok(report) => report,
        Err(error) => return analysis_error(error),
    };
    let total = report.nodes.len();
    report.nodes.truncate(top);
    if !cli.quiet {
        if cli.format == Format::Json {
            let mut value = serde_json::to_value(&report).expect("review is serializable");
            value["total"] = total.into();
            value["truncated"] = (top < total).into();
            emit(&serde_json::to_string_pretty(&value).unwrap());
        } else {
            outln!(
                "Review priorities · {} of {total} candidates · score is a heuristic, not defect probability",
                report.nodes.len()
            );
            for row in &report.nodes {
                outln!(
                    "{:>3}. {:>3}/100 {:?} {}",
                    row.rank,
                    row.score,
                    row.priority,
                    row.name
                );
                for reason in &row.reasons {
                    outln!("     {reason}");
                }
            }
            if let Some(message) = &report.git.message {
                outln!("Git: {message}");
            }
            for limitation in &report.limitations {
                outln!("Note: {limitation}");
            }
        }
    }
    EXIT_OK
}

/// `svelo review --format pr-comment` (R27): the Markdown comment
/// comparing `--base` against the working tree, annotated with the
/// decision register. Records nothing — the register only decorates.
pub(crate) fn pr_comment(cli: &Cli, root: &Path, base: Option<&str>, out: Option<&Path>) -> i32 {
    let Some(base) = base else {
        return usage("pr-comment needs --base <git-ref> to compare against");
    };
    let result = || -> Result<String, SveloError> {
        let root = root.canonical()?;
        let loaded = svelo_engine::load_config(cli.config.as_deref(), &root)?;
        let run = svelo_engine::analyze_run_quiet(&root, &loaded, svelo_engine::Level::Module)?;
        let view = aggregate(
            &run.graph,
            &Cut::at_depth(&run.graph, run.config.modules.depth as usize),
        );
        let named = (&run.graph, &run.source_names);
        let sources =
            collect_review_sources(&root, &run.config, named, &run.config.review.git_since)?;
        let current = analyze_review(&run.graph, &view, &sources, &run.config.review.entry_points)?;
        // Same effective-policy comparison the review session uses; the
        // base priority report rides along in the comparison (R27).
        let comparison = svelo_engine::compare_to_ref(
            &root,
            &run.effective_config(),
            &run.graph,
            &run.report,
            base,
        )?;
        let base_report = comparison.base_review.as_ref().ok_or_else(|| {
            SveloError::Analysis("comparison returned no base review report".to_string())
        })?;
        let register = svelo_engine::load_register(&root)?;
        let mut markdown =
            render_pr_markdown(&root, &run, base_report, &current, &comparison, &register)?;
        append_optional_delta_diagram(cli, &comparison, &mut markdown);
        Ok(markdown)
    };
    match result() {
        Ok(markdown) => deliver_pr_comment(cli, root, out, &markdown),
        Err(error) => analysis_error(error),
    }
}

fn deliver_pr_comment(cli: &Cli, root: &Path, out: Option<&Path>, markdown: &str) -> i32 {
    let Some(path) = out else {
        emit(markdown);
        return EXIT_OK;
    };
    let target = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    if let Err(error) = write_pr_comment(root, &target, markdown) {
        return analysis_error(error);
    }
    if !cli.quiet {
        outln!("Wrote {}", target.display());
    }
    EXIT_OK
}

fn append_optional_delta_diagram(
    cli: &Cli,
    comparison: &svelo_engine::Comparison,
    markdown: &mut String,
) {
    let suppress = matches!(&cli.command, Command::Review(args) if args.no_diagram);
    if !suppress && !comparison.edge_delta.is_empty() {
        svelo_engine::report::append_delta_diagram(markdown, &comparison.edge_delta);
    }
}

fn render_pr_markdown(
    root: &Path,
    run: &svelo_engine::AnalysisRun,
    base_report: &svelo_engine::core::ReviewReport,
    current: &svelo_engine::core::ReviewReport,
    comparison: &svelo_engine::Comparison,
    register: &svelo_engine::core::ReviewRegister,
) -> Result<String, SveloError> {
    let mut markdown = svelo_engine::report::render_pr_comment(base_report, current, register);
    if run.config.rules.has_fitness_rules() {
        let current_fitness =
            svelo_engine::evaluate_fitness_rules(root, &run.config, &run.graph, &run.report)?;
        svelo_engine::report::append_fitness_section(
            &mut markdown,
            &comparison.base_fitness,
            &current_fitness,
            register,
        );
    }
    Ok(markdown)
}

/// Below `<root>/.svelo` no component may be a symlink (the default
/// path); any other `--out` the user chose gets the document refusal.
fn write_pr_comment(root: &Path, path: &Path, markdown: &str) -> Result<(), SveloError> {
    match path.strip_prefix(root.join(".svelo")) {
        Ok(relative) => {
            svelo_engine::write_project_file(root, relative, markdown.as_bytes(), true)?;
        }
        Err(_) => crate::insights_cmd::write_document(path, markdown)?,
    }
    Ok(())
}
