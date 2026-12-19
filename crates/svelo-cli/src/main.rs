//! The `svelo` binary — argument parsing, format selection and exit
//! codes (Kap. 9). T24 landed `scan` and `cycles`; T25 adds `check`,
//! `metrics`, `graph`, `suggest`, `baseline write|diff`, `init` and
//! `config`; T33 adds `db sync|query` (graph-DB mirror, Kap. 8 — its
//! handler lives in [`db`], real only with the `db` build feature).
//! T41 adds `snapshot` and `trend` (snapshots & trends, Kap. 9 — their
//! handler lives in [`trend_cmd`]).
//!
//! Exit codes (Kap. 9): `0` ok · `1` violations found (`check`,
//! `cycles --fail-on-found`) · `2` usage error (clap's own code for
//! parse failures) · `3` analysis, IO or config error.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use svelo_engine::core::CanonicalPath;

use clap::{CommandFactory, FromArgMatches};
use serde_json::{Value, json};
use svelo_engine::analysis::cycle_hash;
use svelo_engine::core::{Finding, Graph, ModuleMetrics, Report, Severity, Status};
use svelo_engine::report::{to_dot, to_gexf, to_graphml, to_json, to_mermaid, to_text};
use svelo_engine::self_trace;
use svelo_engine::{
    LoadedConfig, analyze_run, default_config_string, effective_config_string, load_config,
};

// First, so `outln!` is in scope for every module below.
#[macro_use]
mod output;
mod args;
mod suggest_cmd;
use args::{BaselineAction, Cli, Command, Format, McpProfileArg, format_label};
use cycle_view::{cycle_findings, cyclic_edges};
use export_cmd::doc;
use output::{EXIT_FOUND, EXIT_OK, EXIT_USAGE, analysis_error, emit, to_pretty_json, usage};
mod access_layers_cmd;
mod adr_cmd;
mod agent_cmd;
mod architecture_cmd;
mod assessment_cmd;
mod blame_cmd;
mod brief_cmd;
mod check_cmd;
mod coverage_cmd;
mod cycle_view;
mod db;
mod decompose_cmd;
mod deep_analysis_cmd;
mod diagram_cmd;
mod doctor_cmd;
mod domain_cmd;
mod dsm_cmd;
mod engineering_cmd;
mod evaluate_cmd;
mod export_cmd;
mod history_cmd;
mod impact_cmd;
mod insights_cmd;
mod preflight_cmd;
mod project_files;
mod quality_cmd;
mod report_cmd;
mod review_cmd;
mod review_session_cmd;
mod rules_cmd;
#[cfg(test)]
mod rules_cmd_tests;
mod runtime_cmd;
mod sarif;
mod sbom_cmd;
mod security_cmd;
mod service_cmd;
mod simulate_cmd;
mod trend_cmd;
mod ui_flow_cmd;
mod ui_flow_run_cmd;
mod update_cmd;
mod validate_plan_cmd;
mod view_util;
mod workspace_cmd;

/// With `SVELO_PROBE=1` the run records its own spans into the analyzed
/// project's `.svelo/runtime/` (ADR 0004): the command is one request
/// named `svelo <command>`; under `mcp` each tool call is one.
fn main() -> ExitCode {
    let matches = Cli::command().get_matches();
    let mut cli = Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.exit());
    let sub_explicit = matches.subcommand().and_then(|(_, sub)| {
        sub.try_contains_id("format")
            .ok()
            .filter(|&ok| ok)
            .and_then(|_| sub.value_source("format"))
    }) == Some(clap::parser::ValueSource::CommandLine);
    cli.format_explicit = sub_explicit
        || matches.value_source("format") == Some(clap::parser::ValueSource::CommandLine);
    let probe_root = match &cli.command {
        Command::Mcp { root, .. } => resolve_root(Some(root)),
        command => resolve_root(command.path()),
    };
    let _probe = self_trace::start(&probe_root.unwrap_or_default(), "svelo");
    let code = match cli.command {
        Command::Mcp { .. } => run(&cli),
        _ => {
            let command = matches.subcommand_name().unwrap_or_default();
            self_trace::entry_span(&format!("svelo {command}")).in_scope(|| run(&cli))
        }
    };
    if code != 0 {
        self_trace::tracing::warn!(code, "exit");
    }
    ExitCode::from(code as u8)
}

/// The shared analysis run. The pipeline leaves zones unmeasured; only the
/// explicit `--measure-zones` opt-in pays for the compiler-backed call
/// analysis that measures them.
fn analyze_with_zones(
    cli: &Cli,
    root: &Path,
    loaded: &LoadedConfig,
) -> Result<svelo_engine::AnalysisRun, svelo_engine::core::SveloError> {
    let mut run = analyze_run(root, loaded, cli.command.level())?;
    if cli.command.measure_zones()
        && let Some(kpis) = run.report.review_kpis.as_mut()
    {
        kpis.zones = svelo_engine::measure_review_zones(root, &run.config, &run.graph, &run.view)?;
    }
    Ok(run)
}

/// `mcp`, `doctor`, `update` and `impact` manage their own project root(s).
fn tool_command(cli: &Cli) -> Option<i32> {
    if let Some(code) = export_cmd::reject_compact_outside_mcp(cli) {
        return Some(code);
    }
    match &cli.command {
        Command::Mcp { root, profile } => Some(mcp(cli, root, *profile)),
        Command::Doctor => Some(doctor_cmd::run(cli)),
        Command::Update { check } => Some(update_cmd::run(cli, *check)),
        Command::Impact(args) => Some(impact_cmd::run(
            cli,
            &impact_cmd::ImpactCliArgs {
                args: &args.args,
                path: args.path.as_deref(),
                paths: &args.paths,
                set: args.set.as_deref(),
                base: args.base.as_deref(),
                direction: &args.direction,
                depth: args.depth,
                layers: args.layers.as_deref(),
                max_nodes: args.max_nodes,
            },
        )),
        _ => None,
    }
}

/// Parse-free core: everything after argument parsing, mapped to a Kap. 9
/// exit code.
fn run(cli: &Cli) -> i32 {
    if let Some(code) = tool_command(cli) {
        return code;
    }
    let root = match resolve_root(cli.command.path()) {
        Ok(root) => root,
        Err(err) => return analysis_error(err),
    };
    if let Command::Diff(args) = &cli.command {
        let (base, to, format) = (&args.base, &args.to, &args.format);
        if !matches!(format, Format::Json | Format::Text) {
            eprintln!("diff supports text or json");
            return EXIT_USAGE;
        }
        if let Some(target) = to {
            return match svelo_engine::compare_branches(&root, base, target, cli.config.as_deref())
            {
                Ok(diff) => {
                    let output = match format {
                        Format::Json => {
                            serde_json::to_string_pretty(&diff).expect("diff serializes")
                        }
                        _ => format!(
                            "{} → {}: +{} / -{} dependencies, {} changed evidence; {} new / {} resolved findings\n",
                            diff.base_ref,
                            diff.target_ref,
                            diff.details.added_edges.len(),
                            diff.details.removed_edges.len(),
                            diff.details.changed_edges.len(),
                            diff.details.new_findings.len(),
                            diff.details.resolved_findings.len()
                        ),
                    };
                    emit(&output);
                    EXIT_OK
                }
                Err(error) => analysis_error(error),
            };
        }
        return match svelo_engine::compare_staged(&root, base, cli.config.as_deref()) {
            Ok(diff) => {
                let output = match format {
                    Format::Json => serde_json::to_string_pretty(&diff).expect("diff serializes"),
                    _ => format!(
                        "{} → index: +{} / -{} dependencies, {} changed evidence; {} new / {} resolved findings\n",
                        diff.base_ref,
                        diff.added_edges.len(),
                        diff.removed_edges.len(),
                        diff.changed_edges.len(),
                        diff.new_findings.len(),
                        diff.resolved_findings.len()
                    ),
                };
                emit(&output);
                EXIT_OK
            }
            Err(error) => analysis_error(error),
        };
    }
    if let Some(code) = standalone(cli, &root)
        .or_else(|| review_command(cli, &root))
        .or_else(|| pre_analysis(cli, &root))
    {
        return code;
    }
    let loaded = match load_config(cli.config.as_deref(), &root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    // Every command runs the effective pipeline with the LOADED config:
    // a declared `svelo.toml` section must keep its provenance and its
    // values (`analyze` would re-derive `project` and `modules` over the
    // user's word — see the contract note in `svelo_engine::pipeline`).
    let run = match analyze_with_zones(cli, &root, &loaded) {
        Ok(run) => run,
        Err(err) => return analysis_error(err),
    };
    let loaded = run.effective_config();
    let (graph, report) = (run.graph, run.report);
    match &cli.command {
        Command::Scan(args) => scan(cli, &root, args.out.as_deref(), &graph, &report, &loaded),
        Command::Cycles(args) => cycles(
            cli,
            &root,
            args.max_cycles,
            args.fail_on_found,
            &graph,
            &report,
            &loaded,
        ),
        Command::Check(args) => check_cmd::run(
            cli,
            &root,
            &loaded,
            &graph,
            &report,
            args.baseline.as_ref().map(Option::as_deref),
            args.base.as_deref(),
            args.fail_on_acd_regression,
        ),
        Command::Metrics(args::MetricsArgs { extended: true, .. }) => {
            engineering_cmd::run(cli, &root, &loaded, &graph)
        }
        Command::Metrics(args) => metrics(cli, &root, args.module.as_deref(), args.top, &report),
        Command::Hotspots(args) => {
            review_cmd::run(cli, &root, &graph, &loaded, args.top, args.since.as_deref())
        }
        Command::CoChange(args) => insights_cmd::co_change(
            cli,
            &root,
            &loaded,
            &graph,
            args.since.as_deref(),
            args.min_shared,
            args.min_ratio,
            args.top,
        ),
        Command::Ownership { .. } => insights_cmd::ownership(cli, &root, &loaded, &graph),
        Command::Performance { .. } => insights_cmd::performance(cli, &root, &loaded, &graph),
        Command::Calls { .. } => insights_cmd::calls(cli, &root, &loaded),
        Command::Cohesion { .. }
        | Command::QualityHistory { .. }
        | Command::TestEvidence(_)
        | Command::Duplicates(_)
        | Command::Mutations { .. } => engineering_cmd::run(cli, &root, &loaded, &graph),
        Command::Coverage {
            report,
            source_root,
            ..
        } => coverage_cmd::run(
            cli,
            &root,
            &loaded,
            &graph,
            report.as_deref(),
            source_root.as_deref(),
        ),
        Command::Quality(args) => quality_cmd::run(
            cli,
            &root,
            &loaded,
            &graph,
            quality_cmd::QualityRequest {
                report: args.report.as_deref(),
                source_root: args.source_root.as_deref(),
                base: args.base.as_deref(),
                thresholds: svelo_engine::QualityGateOptions {
                    min_changed_coverage: args.min_changed_coverage,
                    max_complexity: args.max_complexity,
                    max_nesting: args.max_nesting,
                },
            },
        ),
        Command::Architecture { .. } => architecture_cmd::run(cli, &loaded, &graph),
        Command::Patterns { .. } => architecture_cmd::patterns(cli, &root, &loaded, &graph),
        Command::Doc(_) | Command::Diagram(_) => doc(cli, &root, &loaded, &graph, &report),
        Command::Graph(args) => graph_export(
            cli,
            &root,
            args.format,
            args.focus.as_deref(),
            args.depth,
            &args.expand,
            &loaded,
            &graph,
            &report,
        ),
        Command::Dsm(args) => dsm_cmd::run(
            cli,
            args.format,
            &args.expand,
            args.within.as_deref(),
            &loaded,
            &graph,
        ),
        Command::Simulate(_) => simulate_cmd::run(cli, &root, &loaded, &graph),
        Command::Suggest(_) => suggest_cmd::run(cli, &root, &loaded, &graph, &report),
        Command::Baseline { action } => baseline(cli, &root, &loaded, action, &graph, &report),
        Command::Config { .. } => config(cli, &report, &loaded),
        Command::Snapshot { tag, .. } => {
            trend_cmd::snapshot(cli, &root, tag.as_deref(), &report, &loaded)
        }
        // Dispatched before the analysis above; reaching them is a bug.
        _ => unreachable!("handled before the analysis"),
    }
}

/// Commands that skip the full graph analysis (history, db, init, trend,
/// incremental `check --changed`).
fn pre_analysis(cli: &Cli, root: &Path) -> Option<i32> {
    if let Some(code) = history_cmd::dispatch(cli, root) {
        return Some(code);
    }
    Some(match &cli.command {
        Command::QualityHistory { record: false, .. } => engineering_cmd::history(cli, root),
        Command::Loops { .. } => deep_analysis_cmd::loops(cli, root),
        Command::DeadCode {
            include_exported, ..
        } => deep_analysis_cmd::dead_code(cli, root, *include_exported),
        Command::Hotspots(args) if args.profiles => insights_cmd::hotspot_profiles(
            cli,
            root,
            args.top,
            args.since.as_deref(),
            args.with_complexity,
        ),
        Command::Db { action } => db::dispatch(action, cli, root),
        Command::Init { defaults, .. } => init(cli, root, *defaults),
        Command::Agent { action } => agent_cmd::run(cli, root, action),
        Command::Check(args) if !args.changed.is_empty() => check_cmd::run_changed_standalone(
            cli,
            root,
            &args.changed,
            args.baseline.as_ref().map(|b| b.as_deref()),
            args.budget_ms,
        ),
        _ => return None,
    })
}

/// Review, review decisions and expert evaluation: they run their own
/// analysis (or none) instead of the shared analysis path.
fn review_command(cli: &Cli, root: &Path) -> Option<i32> {
    Some(match &cli.command {
        Command::Review(args) => assessment_cmd::run(
            cli,
            root,
            args.base.as_deref(),
            args.decisions.as_deref(),
            args.save,
            args.out.as_deref(),
        ),
        Command::Evaluate {
            assessment, init, ..
        } => evaluate_cmd::run(cli, root, assessment.as_deref(), *init),
        // The register needs no analysis; run before the analysis path.
        Command::ReviewDecision { action } => review_session_cmd::run(cli, root, action),
        Command::QualityHistory { record: false, .. } => engineering_cmd::history(cli, root),
        Command::Decompose(_) => decompose_cmd::run_project(cli, root),
        Command::ValidatePlan { .. } => validate_plan_cmd::run(cli, root),
        Command::Preflight(args) => preflight_cmd::run(cli, root, args),
        Command::Adr(args) => adr_cmd::run(cli, root, args),
        _ => return None,
    })
}

/// The project root to analyse: the `PATH` argument or the current
/// directory, canonicalised so an unreadable path fails early (exit 3).
/// Commands that need neither an import graph nor svelo.toml
/// (Compose-only repositories, recorded runtime traces, manifests).
fn standalone(cli: &Cli, root: &Path) -> Option<i32> {
    if let Some(code) = export_cmd::standalone(cli, root)
        .or_else(|| rules_cmd::standalone(cli, root))
        .or_else(|| security_cmd::standalone(cli, root))
    {
        return Some(code);
    }
    Some(match &cli.command {
        Command::Services(args) => service_cmd::run(cli, root, args.fail_on_found, args.coupling),
        Command::Runtime { .. } => runtime_cmd::run(cli, root),
        Command::AccessLayers { from, only, .. } => {
            access_layers_cmd::run(cli, root, *from, only.is_some())
        }
        Command::UiFlow {
            action: Some(action),
            ..
        } => ui_flow_cmd::action(cli, root, action),
        Command::UiFlow {
            role, anonymous, ..
        } => ui_flow_cmd::run(cli, root, role, *anonymous),
        Command::Domain(args) => {
            let simulated =
                (args.anonymous || !args.role.is_empty()).then_some(args.role.as_slice());
            domain_cmd::run(
                cli,
                root,
                args.entity.as_deref(),
                args.chain,
                args.state.as_deref(),
                simulated,
            )
        }
        Command::Contracts(args) => engineering_cmd::contracts(
            cli,
            root,
            args.report.as_deref(),
            args.service.as_deref(),
            args.usage.as_deref(),
        ),
        Command::Sbom { .. } => sbom_cmd::run(cli, root),
        Command::Report { out, .. } => report_cmd::run(cli, root, out.as_deref()),
        Command::VerifyBrief { brief, format, .. } => brief_cmd::verify(cli, root, brief, *format),
        Command::Workspace {
            sources, target, ..
        } => workspace_cmd::run(cli, root, *sources, target),
        _ => return None,
    })
}

fn resolve_root(path: Option<&Path>) -> Result<PathBuf, std::io::Error> {
    let root = path.unwrap_or_else(|| Path::new("."));
    root.canonical().map_err(|err| {
        std::io::Error::other(format!("path {} not readable: {err}", root.display()))
    })
}

/// The `mcp` subcommand: canonicalise `--root` (an unreadable path is a
/// Kap. 9 error 3) and hand over to the stdio MCP server (Kap. 10).
fn mcp(cli: &Cli, root: &Path, profile: McpProfileArg) -> i32 {
    let root = match resolve_root(Some(root)) {
        Ok(root) => root,
        Err(err) => return analysis_error(err),
    };
    let profile = match profile {
        McpProfileArg::Full => svelo_mcp::McpProfile::Full,
        McpProfileArg::Compact => svelo_mcp::McpProfile::Compact,
    };
    let response_format = if !cli.format_explicit {
        profile.default_response_format()
    } else {
        match cli.format {
            Format::Compact => svelo_mcp::McpResponseFormat::Compact,
            Format::Json => svelo_mcp::McpResponseFormat::Json,
            other => {
                return usage(format!(
                    "invalid value '{}' for '--format': mcp supports compact and json",
                    format_label(other)
                ));
            }
        }
    };
    match svelo_mcp::run_stdio_server_with_options(root, profile, response_format) {
        Ok(()) => EXIT_OK,
        Err(err) => analysis_error(err),
    }
}

fn scan(
    cli: &Cli,
    root: &Path,
    out: Option<&Path>,
    graph: &Graph,
    report: &Report,
    loaded: &LoadedConfig,
) -> i32 {
    if matches!(
        cli.format,
        Format::Mermaid
            | Format::Sarif
            | Format::Dot
            | Format::Graphml
            | Format::Gexf
            | Format::Table
    ) {
        return usage(format!(
            "invalid value '{}' for '--format': only text and json are supported here",
            cli.format_name()
        ));
    }
    let saved = match out {
        Some(out) => write_json_file(
            out,
            &serde_json::to_string_pretty(graph).expect("graph serializes"),
        ),
        None => project_files::write_project_graph(root, graph),
    };
    if let Err(err) = saved.and_then(|()| project_files::write_effective_config(root, loaded)) {
        return analysis_error(err);
    }
    if !cli.quiet {
        match cli.format {
            Format::Json => emit(&to_json(report, true)),
            _ => emit(&to_text(report)),
        }
        if cli.verbose {
            outln!(
                "graph with {} nodes and {} edges written to {}",
                graph.nodes.len(),
                graph.edges.len(),
                out.map(Path::to_path_buf)
                    .unwrap_or_else(|| root.join(".svelo/graph.json"))
                    .display()
            );
        }
    }
    EXIT_OK
}

fn cycles(
    cli: &Cli,
    root: &Path,
    max_cycles: Option<usize>,
    fail_on_found: bool,
    graph: &Graph,
    report: &Report,
    loaded: &LoadedConfig,
) -> i32 {
    if matches!(
        cli.format,
        Format::Sarif | Format::Dot | Format::Graphml | Format::Gexf | Format::Table
    ) {
        return usage(format!(
            "invalid value '{}' for '--format': cycles supports text, json and mermaid (sarif comes from check)",
            cli.format_name()
        ));
    }
    let mut shown: Vec<&Finding> = cycle_findings(report).collect();
    let total = shown.len();
    if let Some(max) = max_cycles {
        shown.truncate(max);
    }
    let diagram = match cli.format {
        Format::Mermaid => Some((
            "cycles.mmd",
            to_mermaid(graph, None, 0, &cyclic_edges(graph, &shown)),
        )),
        _ => None,
    };
    if let Some((name, text)) = &diagram {
        let saved = project_files::write_project_graph(root, graph)
            .and_then(|()| project_files::write_report(root, name, text))
            .and_then(|_| project_files::write_effective_config(root, loaded));
        if let Err(error) = saved {
            return analysis_error(error);
        }
    }
    if !cli.quiet {
        match cli.format {
            Format::Json => emit(&to_json(&cycle_report(report, &shown), true)),
            Format::Mermaid => emit(&diagram.as_ref().expect("rendered diagram").1),
            _ => {
                emit(&to_text(&cycle_report(report, &shown)));
                if shown.len() < total {
                    outln!("({} of {} cycles shown)", shown.len(), total);
                }
            }
        }
        if cli.verbose {
            outln!("{total} cycle findings");
        }
    }
    if !fail_on_found {
        return EXIT_OK;
    }
    // A gate like `check`: an analysis without source files is no pass.
    let found = if total > 0 { EXIT_FOUND } else { EXIT_OK };
    svelo_engine::empty_analysis_error(root, graph).map_or(found, analysis_error)
}

/// The CI command (Kap. 9): the full report plus the quality gate.
///
/// `metrics`: one row per module, sorted by instability (descending),
/// then by fan-in + fan-out, then by name. `--module` filters to a
/// single module (an unknown name is a usage error, exit 2); `--top N`
/// caps the table.
fn metrics(
    cli: &Cli,
    root: &Path,
    module: Option<&str>,
    top: Option<usize>,
    report: &Report,
) -> i32 {
    if matches!(
        cli.format,
        Format::Mermaid
            | Format::Sarif
            | Format::Dot
            | Format::Graphml
            | Format::Gexf
            | Format::Table
    ) {
        return usage(format!(
            "invalid value '{}' for '--format': metrics supports text and json",
            cli.format_name()
        ));
    }
    if let Some(name) = module
        && !report.metrics.contains_key(name)
    {
        return usage(format!("unknown module '{name}'"));
    }
    let mut rows: Vec<(&str, &ModuleMetrics)> = report
        .metrics
        .iter()
        .filter(|(name, _)| module.is_none_or(|wanted| name.as_str() == wanted))
        .map(|(name, metrics)| (name.as_str(), metrics))
        .collect();
    rows.sort_by(|a, b| {
        b.1.instability
            .partial_cmp(&a.1.instability)
            .unwrap_or(Ordering::Equal)
            .then((b.1.fan_in + b.1.fan_out).cmp(&(a.1.fan_in + a.1.fan_out)))
            .then(a.0.cmp(b.0))
    });
    if let Some(n) = top {
        rows.truncate(n);
    }
    if !cli.quiet {
        if cli.format == Format::Json {
            let rows: Vec<Value> = rows
                .iter()
                .map(|(name, m)| {
                    json!({
                        "module": name,
                        "fan_in": m.fan_in,
                        "fan_out": m.fan_out,
                        "instability": m.instability,
                        "in_cycle": m.in_cycle,
                    })
                })
                .collect();
            emit(&to_pretty_json(&json!(rows)));
        } else {
            let width = rows
                .iter()
                .map(|(name, _)| name.len())
                .max()
                .unwrap_or(6)
                .max(6);
            outln!(
                "{:<width$} {:>6} {:>7} {:>11} {:>9}",
                "MODULE",
                "FAN-IN",
                "FAN-OUT",
                "INSTABILITY",
                "IN-CYCLE",
                width = width
            );
            for (name, m) in rows {
                outln!(
                    "{name:<width$} {:>6} {:>7} {:>11.2} {:>9}",
                    m.fan_in,
                    m.fan_out,
                    m.instability,
                    if m.in_cycle { "yes" } else { "no" },
                    width = width
                );
            }
            // R28: the review KPI table rides below the module table,
            // with deltas against the KPIs of the newest snapshot.
            if let Some(kpis) = &report.review_kpis {
                let baseline = svelo_engine::latest_snapshot(root).and_then(|s| s.review_kpis);
                for line in insights_cmd::review_kpi_lines(kpis, baseline.as_ref()) {
                    outln!("{line}");
                }
            }
        }
    }
    EXIT_OK
}

/// `graph`: dot/mermaid/graphml/gexf via the report renderers
/// (focus and depth pass straight through to their `focus_subset`),
/// json as the canonical graph. Cyclic edges are highlighted from every
/// cycle finding.
///
/// With `--expand a,b` (T40) the export renders the module view the
/// analysis checked — [`Cut::at_depth`] at the effective zoom — with the
/// named modules unfolded; every renderer and JSON use the aggregate.
#[expect(clippy::too_many_arguments, reason = "one argument per CLI flag")]
fn graph_export(
    cli: &Cli,
    root: &Path,
    format: Format,
    focus: Option<&str>,
    depth: Option<u32>,
    expand: &[String],
    loaded: &LoadedConfig,
    graph: &Graph,
    report: &Report,
) -> i32 {
    if !matches!(
        format,
        Format::Dot | Format::Mermaid | Format::Json | Format::Graphml | Format::Gexf
    ) {
        return usage(format!(
            "invalid value '{}' for '--format': graph supports dot, mermaid, json, graphml, gexf and structurizr",
            format_label(format)
        ));
    }
    // Unknown module names are a usage error even under `--quiet`, so
    // validate before the quiet shortcut.
    let expanded_cut = if expand.is_empty() {
        None
    } else {
        let base = view_util::module_cut(graph, loaded);
        match view_util::expand_cut(graph, &base, expand) {
            Ok(cut) => Some(cut),
            Err(name) => return usage(format!("unknown module '{name}' for '--expand'")),
        }
    };
    let expanded = expanded_cut
        .as_ref()
        .map(|cut| svelo_engine::core::aggregate(graph, cut));
    let shown_graph = expanded.as_ref().unwrap_or(graph);
    let text = match format {
        Format::Json => serde_json::to_string_pretty(shown_graph)
            .expect("graph is plain data and always serializable"),
        _ => {
            let shown: Vec<&Finding> = cycle_findings(report).collect();
            let cyclic_edges = cyclic_edges(shown_graph, &shown);
            // Without --focus the whole graph renders; with --focus the
            // default radius is 1 (the neighbourhood).
            let depth = depth.unwrap_or(u32::from(focus.is_some()));
            match format {
                Format::Mermaid => to_mermaid(shown_graph, focus, depth, &cyclic_edges),
                Format::Graphml => to_graphml(shown_graph, focus, depth, &cyclic_edges),
                Format::Gexf => to_gexf(shown_graph, focus, depth, &cyclic_edges),
                _ => to_dot(shown_graph, focus, depth, &cyclic_edges),
            }
        }
    };
    let extension = match format {
        Format::Dot => "dot",
        Format::Mermaid => "mmd",
        Format::Json => "json",
        Format::Graphml => "graphml",
        Format::Gexf => "gexf",
        _ => unreachable!(),
    };
    let saved = project_files::write_project_graph(root, graph)
        .and_then(|()| project_files::write_report(root, &format!("graph.{extension}"), &text))
        .and_then(|_| project_files::write_effective_config(root, loaded));
    if let Err(err) = saved {
        return analysis_error(err);
    }
    if !cli.quiet {
        emit(&text);
    }
    EXIT_OK
}

/// `baseline write|diff` (Kap. 7 ratchet). The identity of a cycle is
/// Kap. 7's [`cycle_hash`] over the sorted member names of its finding
/// — the very hashes `Baseline` stores — so write and `check
/// --baseline` agree by construction, and so does the default file
/// ([`check_cmd::baseline_path`]).
fn baseline(
    cli: &Cli,
    root: &Path,
    loaded: &LoadedConfig,
    action: &BaselineAction,
    graph: &Graph,
    report: &Report,
) -> i32 {
    let hashes = cycle_hashes(report);
    let ctx = rules_cmd::BaselineContext {
        cli,
        root,
        loaded,
        graph,
        report,
        cycle_hashes: &hashes,
    };
    match action {
        BaselineAction::Write { file, .. } => rules_cmd::run_baseline_write(&ctx, file.as_deref()),
        BaselineAction::Diff { file, .. } => rules_cmd::run_baseline_diff(&ctx, file.as_deref()),
    }
}

/// `init`: write the derived `.svelo/svelo.toml` into the project.
/// Refuses to overwrite or shadow an existing config (exit 3 — an IO error,
/// not a usage error); `--defaults` writes the commented stock
/// defaults instead of the derived config.
fn init(cli: &Cli, root: &Path, defaults: bool) -> i32 {
    let target = root.join(svelo_engine::DEFAULT_CONFIG_PATH);
    for existing in [&target, &root.join("svelo.toml")] {
        if fs::symlink_metadata(existing).is_ok() {
            return analysis_error(format!(
                "refusing to overwrite or shadow existing {}",
                existing.display()
            ));
        }
    }
    let text = if defaults {
        default_config_string()
    } else {
        effective_config_string(root)
    };
    let text = if text.ends_with('\n') {
        text
    } else {
        format!("{text}\n")
    };
    let result = project_files::ensure_ignore_rules(root).and_then(|()| {
        svelo_engine::write_project_file(root, Path::new("svelo.toml"), text.as_bytes(), false)
    });
    if let Err(err) = result {
        return analysis_error(err);
    }
    if !cli.quiet {
        outln!("wrote {}", target.display());
    }
    EXIT_OK
}

/// `config` (Kap. 9/11): the per-section provenance of the effective
/// config, taken from [`Report::config`] produced by
/// [`analyze_run`] — so declared sections show `Declared`.
fn config(cli: &Cli, report: &Report, loaded: &LoadedConfig) -> i32 {
    if matches!(
        cli.format,
        Format::Mermaid
            | Format::Sarif
            | Format::Dot
            | Format::Graphml
            | Format::Gexf
            | Format::Table
    ) {
        return usage(format!(
            "invalid value '{}' for '--format': config supports text and json",
            cli.format_name()
        ));
    }
    if cli.quiet {
        return EXIT_OK;
    }
    if cli.format == Format::Json {
        emit(&to_pretty_json(
            &json!({ "config": &report.config, "effective": &loaded.config }),
        ));
    } else {
        outln!("effective config provenance (declared ⇐ derived ⇐ default):");
        let width = report
            .config
            .keys()
            .map(String::len)
            .max()
            .unwrap_or(0)
            .max(7);
        for (section, source) in &report.config {
            outln!("{section:<width$}  {}", source_name(*source));
        }
    }
    EXIT_OK
}

/// `scc-N` id → [`cycle_hash`] of the finding's member names, for every
/// cycle finding (the identity `Baseline` stores, Kap. 7).
fn cycle_hashes(report: &Report) -> BTreeMap<String, String> {
    cycle_findings(report)
        .map(|finding| (finding.id.clone(), cycle_hash(&finding.nodes)))
        .collect()
}

/// Write `json` (plus trailing newline) to `path`, creating parent
/// directories; IO errors surface for the caller's exit-3 mapping.
fn write_json_file(path: &Path, json: &str) -> Result<(), std::io::Error> {
    // Refuses symlinks, writes atomically: a committed link cannot redirect it.
    insights_cmd::write_document(path, &format!("{json}\n"))
}

/// A copy of `report` carrying exactly the given (already capped) cycle
/// findings, so the svelo-report renderers produce a cycles-only view.
fn cycle_report(report: &Report, shown: &[&Finding]) -> Report {
    // The verdict of the cycles alone (all of them, also those past
    // `--max-cycles`): other findings are not shown here.
    let failing = cycle_findings(report).any(|f| f.severity == Severity::Error);
    let status = if failing { Status::Fail } else { Status::Pass };
    Report {
        semantic: report.semantic.clone(),
        review_kpis: report.review_kpis.clone(),
        schema_version: report.schema_version,
        summary: svelo_engine::core::Summary {
            status,
            ..report.summary.clone()
        },
        config: report.config.clone(),
        findings: shown.iter().map(|finding| (*finding).clone()).collect(),
        metrics: report.metrics.clone(),
    }
}

/// The lowercase name of a [`ConfigSource`](svelo_engine::core::ConfigSource)
/// (same spelling as its serde form, used in `config --format text`).
fn source_name(source: svelo_engine::core::ConfigSource) -> &'static str {
    use svelo_engine::core::ConfigSource;
    match source {
        ConfigSource::Declared => "declared",
        ConfigSource::Derived => "derived",
        ConfigSource::Default => "default",
        ConfigSource::Mixed => "mixed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn measure_zones_is_an_opt_in_on_scan_and_check_only() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).map(|cli| cli.command);
        assert!(!parse(&["svelo", "scan"]).unwrap().measure_zones());
        assert!(!parse(&["svelo", "check"]).unwrap().measure_zones());
        assert!(
            parse(&["svelo", "scan", "--measure-zones"])
                .unwrap()
                .measure_zones()
        );
        assert!(
            parse(&["svelo", "check", "--measure-zones"])
                .unwrap()
                .measure_zones()
        );
        assert!(parse(&["svelo", "metrics", "--measure-zones"]).is_err());
    }

    /// A committed `.svelo/baseline.json -> ~/x` must not redirect the
    /// baseline write onto the link target.
    #[cfg(unix)]
    #[test]
    fn baseline_write_refuses_a_symlinked_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "keep").expect("victim");
        let link = dir.path().join(".svelo/baseline.json");
        fs::create_dir_all(link.parent().expect("parent")).expect("dirs");
        std::os::unix::fs::symlink(&victim, &link).expect("symlink");

        assert!(write_json_file(&link, "{}").is_err());
        assert_eq!(fs::read_to_string(&victim).expect("victim"), "keep");
    }
}
