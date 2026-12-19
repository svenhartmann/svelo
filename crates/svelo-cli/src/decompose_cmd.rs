//! `svelo decompose` (ADR 0034): multi-signal bounded-context hypotheses,
//! shared-table warnings, Conway's-Law alignment and frozen `SimOp` export.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use svelo_engine::analysis::{
    ClusterProposal, ClusteringConfig, ClusteringReport, ConwayAlignment, SharedTableSeverity,
    SignalAvailability, SignalKind, SimOp, apply_ops,
};
use svelo_engine::core::Graph;
use svelo_engine::{
    DecomposeOptions, LoadedConfig, analyze_bounded_contexts, analyze_run, load_config,
};

use crate::args::{Cli, Command, DecomposeOpsMode, Format};
use crate::output::{EXIT_OK, analysis_error, emit, usage};

pub(crate) fn run_project(cli: &Cli, root: &Path) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': decompose supports text and json",
            cli.format_name()
        ));
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let run = match analyze_run(root, &loaded, cli.command.level()) {
        Ok(run) => run,
        Err(err) => return analysis_error(err),
    };
    let effective = run.effective_config();
    let (opts, cluster_filter, emit_ops, ops_mode) = extract_args(cli, &effective);
    let mut report =
        match analyze_bounded_contexts(root, &run.config, (&run.graph, &run.source_names), &opts) {
            Ok(report) => report,
            Err(err) => return analysis_error(err),
        };

    let selected = match resolve_cluster_filter(&report, cluster_filter.as_deref()) {
        Ok(selected) => selected,
        Err(msg) => return usage(msg),
    };
    if let Some(ops_path) = emit_ops.as_deref() {
        let ops = select_ops(&run.graph, &report, selected, ops_mode);
        if let Err(err) = write_ops(ops_path, &ops) {
            return analysis_error(err);
        }
    }
    if let Some(id) = cluster_filter.as_deref() {
        report.clusters.retain(|c| c.id == id);
    }
    if cli.quiet {
        return EXIT_OK;
    }
    match cli.format {
        Format::Json => {
            emit(&serde_json::to_string_pretty(&report).expect("ClusteringReport serializes"))
        }
        _ => emit(&render_text(&report)),
    }
    EXIT_OK
}

fn extract_args(
    cli: &Cli,
    loaded: &LoadedConfig,
) -> (
    DecomposeOptions,
    Option<String>,
    Option<std::path::PathBuf>,
    DecomposeOpsMode,
) {
    let Command::Decompose(args) = &cli.command else {
        unreachable!("decompose_cmd::run only dispatches Command::Decompose");
    };
    let crate::args::DecomposeArgs {
        resolution,
        since,
        min_shared,
        within,
        depth,
        level,
        weight_static,
        weight_cochange,
        weight_tables,
        weight_ownership,
        no_git,
        no_tables,
        no_ownership,
        cluster,
        emit_ops,
        ops_mode,
        ..
    } = args.as_ref();
    let opts = DecomposeOptions {
        clustering: ClusteringConfig {
            resolution: *resolution,
            weight_static: *weight_static,
            weight_co_change: *weight_cochange,
            weight_shared_tables: *weight_tables,
            weight_ownership: *weight_ownership,
            ..ClusteringConfig::default()
        },
        depth: *depth,
        within: within.clone(),
        level: level.to_engine(),
        since: since
            .clone()
            .unwrap_or_else(|| loaded.config.review.git_since.clone()),
        min_shared: *min_shared,
        enable_git: !*no_git,
        enable_tables: !*no_tables,
        enable_ownership: !*no_ownership,
    };
    (opts, cluster.clone(), emit_ops.clone(), *ops_mode)
}

fn resolve_cluster_filter<'a>(
    report: &'a ClusteringReport,
    cluster_id: Option<&str>,
) -> Result<Option<&'a ClusterProposal>, String> {
    let Some(id) = cluster_id else {
        return Ok(None);
    };
    if let Some(found) = report.clusters.iter().find(|c| c.id == id) {
        return Ok(Some(found));
    }
    let known: Vec<&str> = report.clusters.iter().map(|c| c.id.as_str()).collect();
    let hint = if known.is_empty() {
        "no clusters were proposed".to_string()
    } else {
        format!("available: {}", known.join(", "))
    };
    Err(format!("unknown cluster '{id}' ({hint})"))
}

fn select_ops(
    graph: &Graph,
    report: &ClusteringReport,
    selected: Option<&ClusterProposal>,
    mode: DecomposeOpsMode,
) -> Vec<SimOp> {
    match (selected, mode) {
        (Some(cluster), DecomposeOpsMode::BoundaryCuts) => cluster.extraction_sim.ops.clone(),
        (Some(cluster), DecomposeOpsMode::Rehome) => cluster.rehome_sim.ops.clone(),
        (None, DecomposeOpsMode::BoundaryCuts) => report.decomposition_sim.ops.clone(),
        (None, DecomposeOpsMode::Rehome) => combine_rehome_ops(graph, report),
    }
}

fn combine_rehome_ops(graph: &Graph, report: &ClusteringReport) -> Vec<SimOp> {
    let mut work = graph.clone();
    let mut valid = Vec::new();
    for cluster in &report.clusters {
        for op in &cluster.rehome_sim.ops {
            if let Ok(next) = apply_ops(&work, std::slice::from_ref(op)) {
                work = next;
                valid.push(op.clone());
            }
        }
    }
    valid
}

fn write_ops(path: &Path, ops: &[SimOp]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(ops).expect("SimOp slice serializes");
    fs::write(path, format!("{json}\n"))
}

fn render_text(report: &ClusteringReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Bounded-context proposals (Structural hypotheses — not verified domain boundaries)"
    );
    let _ = writeln!(out, "Note: {}", report.epistemic_note);
    let _ = writeln!(
        out,
        "Modularity Q: {:.4} · resolution={:.2} · clusters={} · unassigned={} · converged={}",
        report.modularity_q,
        report.resolution,
        report.clusters.len(),
        report.unassigned_nodes.len(),
        report.converged
    );
    render_signals(&mut out, report);
    render_globals(&mut out, report);
    for cluster in &report.clusters {
        render_cluster(&mut out, cluster);
    }
    if !report.unassigned_nodes.is_empty() {
        let _ = writeln!(
            out,
            "\nUnassigned isolated nodes ({}): {}",
            report.unassigned_nodes.len(),
            report.unassigned_nodes.join(", ")
        );
    }
    out
}

fn render_signals(out: &mut String, report: &ClusteringReport) {
    let _ = writeln!(out, "\nSignals:");
    for sig in &report.signals {
        let _ = writeln!(
            out,
            "  {:<14} {:<11} cfg={:.2}  eff={:.2}  pairs={:<4} {}",
            signal_label(sig.signal),
            availability_label(sig.status),
            sig.configured_weight,
            sig.effective_weight,
            sig.pairs_contributed,
            sig.reason
        );
    }
}

fn render_globals(out: &mut String, report: &ClusteringReport) {
    let cs = &report.conway_summary;
    let _ = writeln!(
        out,
        "\nConway's Law ({}): aligned={} shared={} fragmented={} unknown={} splits={}",
        availability_label(cs.status),
        cs.aligned_clusters,
        cs.shared_clusters,
        cs.fragmented_clusters,
        cs.unknown_clusters,
        cs.cross_cluster_owner_splits.len()
    );
    for split in &cs.cross_cluster_owner_splits {
        let _ = writeln!(
            out,
            "  Split owner {}: {}",
            split.owner,
            split.clusters.join(", ")
        );
    }
    if !report.shared_tables.is_empty() {
        let _ = writeln!(
            out,
            "\nShared-table warnings ({}):",
            report.shared_tables.len()
        );
        for st in &report.shared_tables {
            let sev = match st.severity {
                SharedTableSeverity::High => "HIGH",
                SharedTableSeverity::Medium => "MEDIUM",
            };
            let _ = writeln!(out, "  [{sev}] {}", st.warning);
        }
    }
    let sim = &report.decomposition_sim;
    let _ = writeln!(
        out,
        "\nFull split simulation: {} cut op(s) · ACD {:.3} -> {:.3} · SCCs {} -> {}",
        sim.ops.len(),
        sim.delta.acd_before,
        sim.delta.acd_after,
        sim.delta.scc_count_before,
        sim.delta.scc_count_after
    );
}

fn render_cluster(out: &mut String, c: &ClusterProposal) {
    let _ = writeln!(
        out,
        "\n[{}] {} ({} members · cohesion={:.2} · internal_edges={} · cut_edges={})",
        c.id,
        c.label,
        c.member_count,
        c.cohesion_ratio,
        c.internal_static_edges,
        c.cut_edges.len()
    );
    let _ = writeln!(out, "  Members: {}", c.members.join(", "));
    for edge in c.cut_edges.iter().take(5) {
        let other = edge.other_cluster.as_deref().unwrap_or("unassigned");
        let bound = if edge.count_is_lower_bound { "+" } else { "" };
        let _ = writeln!(
            out,
            "  Cut: {} -> {} ({}{} refs, other={})",
            edge.from, edge.to, edge.ref_count, bound, other
        );
    }
    if !c.owned_tables.is_empty() {
        let names: Vec<String> = c.owned_tables.iter().map(format_table_ref).collect();
        let _ = writeln!(out, "  Owned tables: {}", names.join(", "));
    }
    if !c.shared_tables.is_empty() {
        let names: Vec<String> = c.shared_tables.iter().map(format_table_ref).collect();
        let _ = writeln!(out, "  SHARED TABLE WARNING: {}", names.join(", "));
    }
    let _ = writeln!(
        out,
        "  Conway: {} (teams={}, owned_files={}, unowned_files={})",
        alignment_label(c.ownership.alignment),
        c.ownership.team_count,
        c.ownership.owned_files,
        c.ownership.unowned_files
    );
    let sim = &c.extraction_sim;
    let _ = writeln!(
        out,
        "  Extraction sim: {} cut op(s) · ACD {:.3} -> {:.3} · SCCs {} -> {}",
        sim.ops.len(),
        sim.delta.acd_before,
        sim.delta.acd_after,
        sim.delta.scc_count_before,
        sim.delta.scc_count_after
    );
    if !c.rehome_sim.ops.is_empty() {
        let target = c.rehome_sim.target_parent.as_deref().unwrap_or("-");
        let _ = writeln!(
            out,
            "  Re-home sim: {} move op(s) -> {target}",
            c.rehome_sim.ops.len()
        );
    }
}

fn format_table_ref(t: &svelo_engine::analysis::TableRef) -> String {
    match &t.schema {
        Some(s) => format!("{s}.{}", t.table),
        None => t.table.clone(),
    }
}

fn signal_label(kind: SignalKind) -> &'static str {
    match kind {
        SignalKind::StaticDep => "static_dep",
        SignalKind::CoChange => "co_change",
        SignalKind::SharedTables => "shared_tables",
        SignalKind::Ownership => "ownership",
    }
}

fn availability_label(status: SignalAvailability) -> &'static str {
    match status {
        SignalAvailability::Available => "available",
        SignalAvailability::Partial => "partial",
        SignalAvailability::Unavailable => "unavailable",
        SignalAvailability::Disabled => "disabled",
    }
}

fn alignment_label(alignment: ConwayAlignment) -> &'static str {
    match alignment {
        ConwayAlignment::Aligned => "aligned",
        ConwayAlignment::Shared => "shared",
        ConwayAlignment::Fragmented => "fragmented",
        ConwayAlignment::Unknown => "unknown",
    }
}
