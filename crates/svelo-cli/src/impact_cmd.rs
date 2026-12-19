//! CLI handler for `svelo impact` (ADR 0028, Ticket 07).
use crate::args::{Cli, Format};
use crate::output::{EXIT_OK, analysis_error, emit, usage};
use std::path::{Path, PathBuf};
use svelo_engine::core::{
    DEFAULT_IMPACT_EDGES, ImpactLayer, ImpactQueryDirection, ImpactReport, MAX_EXPLICIT_TARGETS,
    MAX_IMPACT_DEPTH, MAX_IMPACT_NODES,
};
use svelo_engine::report::{to_impact_json, to_impact_mermaid, to_impact_text};
use svelo_engine::{ImpactOptions, analyze_impact, analyze_impact_set, analyze_impact_set_file};

const TARGET_PREFIXES: &[&str] = &[
    "table:",
    "column:",
    "file:",
    "symbol:",
    "service:",
    "endpoint:",
    "event:",
    "screen:",
    "contract:",
];

/// Parsed arguments passed from `Command::Impact`.
pub(crate) struct ImpactCliArgs<'a> {
    pub(crate) args: &'a [String],
    pub(crate) path: Option<&'a Path>,
    pub(crate) paths: &'a [PathBuf],
    pub(crate) set: Option<&'a Path>,
    pub(crate) base: Option<&'a str>,
    pub(crate) direction: &'a str,
    pub(crate) depth: usize,
    pub(crate) layers: Option<&'a str>,
    pub(crate) max_nodes: usize,
}

/// Executes `svelo impact` and maps errors to Kap. 9 exit codes (0 / 2 / 3).
pub(crate) fn run(cli: &Cli, cmd: &ImpactCliArgs<'_>) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json | Format::Mermaid) {
        return usage(format!(
            "impact supports text, json or mermaid, not `{}`",
            cli.format_name()
        ));
    }
    let (targets, scope) = match resolve_scope_and_targets(cmd) {
        Ok(pair) => pair,
        Err(msg) => return usage(msg),
    };
    let options = match build_options(cmd, targets) {
        Ok(opts) => opts,
        Err(msg) => return usage(msg),
    };
    let result = match scope {
        ImpactScope::Single(dir) => analyze_impact(&dir, &options),
        ImpactScope::SetFile(file) => analyze_impact_set_file(&file, &options),
        ImpactScope::Paths(dirs) => analyze_impact_set(&dirs, &options),
    };
    match result {
        Ok(report) => {
            if !cli.quiet {
                render_output(cli.format, &report);
            }
            EXIT_OK
        }
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("ambiguous") {
                usage(msg)
            } else {
                analysis_error(err)
            }
        }
    }
}

enum ImpactScope {
    Single(PathBuf),
    SetFile(PathBuf),
    Paths(Vec<PathBuf>),
}

fn resolve_scope_and_targets(
    cmd: &ImpactCliArgs<'_>,
) -> Result<(Vec<String>, ImpactScope), String> {
    let explicit_modes = usize::from(cmd.path.is_some())
        + usize::from(!cmd.paths.is_empty())
        + usize::from(cmd.set.is_some());
    if explicit_modes > 1 {
        return Err("use only one of --path, --paths or --set".into());
    }
    if let Some(set_file) = cmd.set {
        return Ok((
            cmd.args.to_vec(),
            ImpactScope::SetFile(set_file.to_path_buf()),
        ));
    }
    if !cmd.paths.is_empty() {
        return Ok((cmd.args.to_vec(), ImpactScope::Paths(cmd.paths.to_vec())));
    }
    if let Some(dir) = cmd.path {
        return Ok((cmd.args.to_vec(), ImpactScope::Single(dir.to_path_buf())));
    }
    // Support trailing project directory positional: `svelo impact "endpoint:..." examples/service-shop`.
    let mut targets = cmd.args.to_vec();
    if let Some(last) = targets.last()
        && !has_target_prefix(last)
        && Path::new(last).is_dir()
    {
        let dir = PathBuf::from(targets.pop().expect("checked last"));
        return Ok((targets, ImpactScope::Single(dir)));
    }
    Ok((targets, ImpactScope::Single(PathBuf::from("."))))
}

fn has_target_prefix(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    TARGET_PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn build_options(cmd: &ImpactCliArgs<'_>, targets: Vec<String>) -> Result<ImpactOptions, String> {
    if targets.is_empty() && cmd.base.is_none() {
        return Err("supply at least one TARGET or --base <GIT_REF>".into());
    }
    if targets.len() > MAX_EXPLICIT_TARGETS {
        return Err(format!(
            "at most {MAX_EXPLICIT_TARGETS} explicit targets are allowed (got {})",
            targets.len()
        ));
    }
    if cmd.depth > MAX_IMPACT_DEPTH {
        return Err(format!(
            "--depth must be 0..={MAX_IMPACT_DEPTH} (got {})",
            cmd.depth
        ));
    }
    if cmd.max_nodes == 0 || cmd.max_nodes > MAX_IMPACT_NODES {
        return Err(format!(
            "--max-nodes must be 1..={MAX_IMPACT_NODES} (got {})",
            cmd.max_nodes
        ));
    }
    let direction = ImpactQueryDirection::parse_name(cmd.direction).map_err(|e| e.to_string())?;
    let layers = parse_layers(cmd.layers)?;
    let opts = ImpactOptions {
        targets,
        base: cmd.base.map(str::to_string),
        direction,
        max_depth: cmd.depth,
        max_nodes: cmd.max_nodes,
        max_edges: DEFAULT_IMPACT_EDGES,
        layers,
    };
    opts.validate().map_err(|e| e.to_string())?;
    Ok(opts)
}

fn parse_layers(raw: Option<&str>) -> Result<Vec<ImpactLayer>, String> {
    let Some(csv) = raw else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in csv.split(',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            return Err("--layers contains an empty layer name".into());
        }
        let layer = ImpactLayer::parse_name(trimmed).map_err(|e| e.to_string())?;
        if !out.contains(&layer) {
            out.push(layer);
        }
    }
    Ok(out)
}

fn render_output(format: Format, report: &ImpactReport) {
    match format {
        Format::Text => emit(&to_impact_text(report)),
        Format::Json => emit(&to_impact_json(report, true)),
        Format::Mermaid => emit(&to_impact_mermaid(report)),
        _ => unreachable!("validated by run()"),
    }
}
