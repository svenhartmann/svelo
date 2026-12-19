//! `svelo history` CLI command (ADR 0029).

use std::path::Path;
use std::str::FromStr;

use svelo_engine::{
    ArchitectureHistoryReport, HARD_HISTORY_MAX_POINTS, HistoryOptions, HistoryPoint,
    HistoryPointStatus, HistoryStep, load_config, sample_architecture_history,
};

use crate::args::{Cli, Command, Format, HistoryArgs, format_label};
use crate::blame_cmd;
use crate::output::{EXIT_OK, analysis_error, emit, to_pretty_json, usage};

/// Dispatch `trend`, `history`, `blame-cycle`, and `blame-finding` before live semantic analysis.
pub(crate) fn dispatch(cli: &Cli, root: &Path) -> Option<i32> {
    match &cli.command {
        Command::Trend { last, format, .. } => {
            Some(crate::trend_cmd::trend(cli, root, *last, *format))
        }
        Command::History(args) => Some(run(cli, root, args)),
        Command::BlameCycle(args) => Some(blame_cmd::run_cycle(cli, root, args)),
        Command::BlameFinding(args) => Some(blame_cmd::run_finding(cli, root, args)),
        _ => None,
    }
}

pub(crate) fn run(cli: &Cli, root: &Path, args: &HistoryArgs) -> i32 {
    if !matches!(args.format, Format::Table | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': history supports table and json",
            format_label(args.format)
        ));
    }
    if args.max_points == 0 || args.max_points > HARD_HISTORY_MAX_POINTS {
        return usage(format!(
            "--max-points must be between 1 and {HARD_HISTORY_MAX_POINTS}"
        ));
    }
    let step = match HistoryStep::from_str(&args.step) {
        Ok(step) => step,
        Err(err) => return usage(err.to_string()),
    };
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let options = HistoryOptions {
        tip_ref: args.git_ref.clone(),
        since: args.since.clone(),
        step,
        max_points: args.max_points,
        include_services: args.include_services,
        use_cache: !args.no_cache,
        persist_cache: true,
        write_frames: true,
    };
    let report = match sample_architecture_history(root, &loaded, &options) {
        Ok(report) => report,
        Err(err) => return analysis_error(err),
    };
    if cli.quiet {
        return EXIT_OK;
    }
    match args.format {
        Format::Json => {
            let value = serde_json::to_value(&report).expect("history report serializes");
            emit(&to_pretty_json(&value));
        }
        _ => print_table(&report),
    }
    EXIT_OK
}

fn print_table(report: &ArchitectureHistoryReport) {
    if report.points.is_empty() {
        emit("no commits found in the requested history window");
        print_footer(report);
        return;
    }
    let mut headers = vec![
        "DATE", "REF", "HEALTH", "SCCS", "LARGEST", "CYCLIC", "ACD", "LAYERS",
    ];
    if report.include_services {
        headers.extend(["SERVICES", "SHARED"]);
    }
    let rows = build_rows(report);
    let widths = column_widths(&headers, &rows);
    outln!("{}", format_row(&headers_to_strings(&headers), &widths));
    outln!(
        "{}",
        widths
            .iter()
            .map(|w| "-".repeat(*w))
            .collect::<Vec<_>>()
            .join("  ")
    );
    for row in &rows {
        outln!("{}", format_row(row, &widths));
    }
    print_footer(report);
}

fn build_rows(report: &ArchitectureHistoryReport) -> Vec<Vec<String>> {
    let mut rows = Vec::with_capacity(report.points.len());
    let mut prev_ok: Option<&HistoryPoint> = None;
    for point in &report.points {
        let reference = point.tag.clone().unwrap_or_else(|| point.short_sha.clone());
        if point.status == HistoryPointStatus::Skipped {
            let mut row = vec![
                point.date.clone(),
                reference,
                "skipped".into(),
                "-".into(),
                "-".into(),
                "-".into(),
                "-".into(),
                "-".into(),
            ];
            if report.include_services {
                row.extend(["-".into(), "-".into()]);
            }
            rows.push(row);
            continue;
        }
        let health = point
            .health
            .as_ref()
            .and_then(|h| h.score)
            .map(|s| format!("{s:.1}"))
            .unwrap_or_else(|| "-".into());
        let mut row = vec![
            point.date.clone(),
            reference,
            health,
            delta_u32(point.sccs, prev_ok.map(|p| p.sccs)),
            point.largest_scc.to_string(),
            point.cyclic_nodes.to_string(),
            delta_f64(point.acd, prev_ok.map(|p| p.acd)),
            point.layer_violations.to_string(),
        ];
        if report.include_services {
            let (svcs, shared) = point
                .services_summary
                .as_ref()
                .map(|s| (s.services.to_string(), s.shared_tables.to_string()))
                .unwrap_or_else(|| ("-".into(), "-".into()));
            row.extend([svcs, shared]);
        }
        prev_ok = Some(point);
        rows.push(row);
    }
    rows
}

fn print_footer(report: &ArchitectureHistoryReport) {
    outln!(
        "semantic: {} | points: {} (cached: {}, computed: {}, skipped: {}) | depth: {}",
        report.semantic_status,
        report.points.len(),
        report.cached_points,
        report.computed_points,
        report.skipped_points,
        report.module_depth,
    );
    if report.evidence.shallow {
        outln!(
            "warning: shallow Git clone detected; commits before the shallow boundary are unavailable."
        );
    }
    for diag in &report.evidence.diagnostics {
        outln!("note: {diag}");
    }
}

fn headers_to_strings(headers: &[&str]) -> Vec<String> {
    headers.iter().map(|h| (*h).to_string()).collect()
}

fn column_widths(headers: &[&str], rows: &[Vec<String>]) -> Vec<usize> {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (idx, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(idx) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }
    widths
}

fn format_row(cells: &[String], widths: &[usize]) -> String {
    let mut out = String::new();
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push_str("  ");
        }
        let width = widths.get(idx).copied().unwrap_or(0);
        out.push_str(&format!("{cell:<width$}"));
    }
    out.trim_end().to_string()
}

fn delta_u32(value: u32, prev: Option<u32>) -> String {
    match prev {
        None => value.to_string(),
        Some(prev) => {
            let delta = i64::from(value) - i64::from(prev);
            if delta == 0 {
                format!("{value} (±0)")
            } else if delta > 0 {
                format!("{value} (+{delta})")
            } else {
                format!("{value} ({delta})")
            }
        }
    }
}

fn delta_f64(value: f64, prev: Option<f64>) -> String {
    match prev {
        None => format!("{value:.3}"),
        Some(prev) if (value - prev).abs() < 1e-9 => format!("{value:.3} (±0.000)"),
        Some(prev) => format!("{value:.3} ({:+.3})", value - prev),
    }
}
