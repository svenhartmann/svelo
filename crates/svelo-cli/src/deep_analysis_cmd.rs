//! Deep static analysis CLI subcommands and formatters (ADR 0035):
//! `loops`, `dead-code`, `hotspots --profiles`, and `services --coupling`.

use std::path::Path;

use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    DeadCodeReport, HotspotArchetype, HotspotDimensions, HotspotProfilesReport, HotspotSeverity,
    LoopDepthReport, NPlusOneKind, ServiceCouplingReport, ServiceDependencyKind,
    UnreferencedSymbol,
};
use svelo_engine::load_config;

use crate::args::{Cli, Command, Format};
use crate::output::{EXIT_OK, analysis_error, emit_json, usage};

macro_rules! line {
    ($($arg:tt)*) => {
        outln!("{}", one_line(&format!($($arg)*)))
    };
}

fn check_text_or_json(cli: &Cli, label: &str) -> Option<i32> {
    if matches!(cli.format, Format::Text | Format::Json) {
        None
    } else {
        Some(usage(format!(
            "invalid value '{}' for '--format': {label} supports text and json",
            cli.format_name()
        )))
    }
}

pub(crate) fn loops(cli: &Cli, root: &Path) -> i32 {
    if let Some(code) = check_text_or_json(cli, "loops") {
        return code;
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let report = match svelo_engine::analyze_loops_and_n_plus_one(root, &loaded.config) {
        Ok(report) => report,
        Err(err) => return analysis_error(err),
    };
    if cli.quiet {
        return EXIT_OK;
    }
    if cli.format == Format::Json {
        emit_json(|out| serde_json::to_writer_pretty(out, &report));
    } else {
        print_loops_text(&report);
    }
    EXIT_OK
}

fn print_loops_text(report: &LoopDepthReport) {
    let recursive: Vec<_> = report
        .methods
        .iter()
        .filter(|m| m.in_recursive_loop_cycle)
        .collect();
    line!(
        "Loop depth & static N+1 · {} methods · {} nested hotspots · {} recursive loop cycles · {} N+1 candidates",
        report.methods.len(),
        report.nested_loop_hotspots.len(),
        recursive.len(),
        report.n_plus_one_candidates.len()
    );
    print_loop_hotspots(report);
    if !recursive.is_empty() {
        line!("Recursive loop cycles ({}):", recursive.len());
        for m in recursive {
            line!(
                "  {} ({}:{}) · local={} transitive={} [recursive_loop_cycle]",
                one_line(&m.name),
                one_line(&m.file),
                m.line,
                m.local_loop_depth,
                m.transitive_loop_depth
            );
        }
    }
    print_n_plus_one(report);
    if !report.language_coverage.is_empty() {
        line!("Language coverage:");
        for cov in &report.language_coverage {
            let reason = if cov.reason.is_empty() {
                String::new()
            } else {
                format!(" — {}", one_line(&cov.reason))
            };
            line!(
                "  {}: {} (measured={}, methods={}){reason}",
                one_line(&cov.language),
                one_line(&cov.status),
                cov.measured,
                cov.methods_analyzed
            );
        }
    }
    for lim in &report.limitations {
        line!("Note: {}", one_line(lim));
    }
}

fn print_loop_hotspots(report: &LoopDepthReport) {
    if report.nested_loop_hotspots.is_empty() {
        line!("Nested loop hotspots: none");
        return;
    }
    line!(
        "Nested loop hotspots ({}):",
        report.nested_loop_hotspots.len()
    );
    for m in &report.nested_loop_hotspots {
        let cycle = if m.in_recursive_loop_cycle {
            " [recursive_loop_cycle]"
        } else {
            ""
        };
        line!(
            "  {} ({}:{}) · local={} transitive={}{cycle}",
            one_line(&m.name),
            one_line(&m.file),
            m.line,
            m.local_loop_depth,
            m.transitive_loop_depth
        );
        for step in &m.call_chain {
            line!(
                "    -> {} ({}:{}, loop_depth={})",
                one_line(&step.to_method),
                one_line(&step.file),
                step.line,
                step.loop_depth
            );
        }
    }
}

fn print_n_plus_one(report: &LoopDepthReport) {
    if report.n_plus_one_candidates.is_empty() {
        line!("Static N+1 candidates: none");
        return;
    }
    line!(
        "Static N+1 candidates ({}):",
        report.n_plus_one_candidates.len()
    );
    for cand in &report.n_plus_one_candidates {
        line!(
            "  [{}] target={} · loop_depth={} · {}:{} ({})",
            n_plus_one_kind_label(cand.kind),
            one_line(&cand.target),
            cand.loop_depth,
            one_line(&cand.file),
            cand.line,
            one_line(&cand.method_id)
        );
        line!("    reason: {}", one_line(&cand.reason));
        for step in &cand.call_chain {
            line!(
                "    chain: {} -> {} ({}:{}, loop_depth={})",
                one_line(&step.from_method),
                one_line(&step.to_method),
                one_line(&step.file),
                step.line,
                step.loop_depth
            );
        }
    }
}

pub(crate) fn dead_code(cli: &Cli, root: &Path, include_exported: bool) -> i32 {
    if let Some(code) = check_text_or_json(cli, "dead-code") {
        return code;
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let mut report = match svelo_engine::analyze_dead_code(root, &loaded.config) {
        Ok(report) => report,
        Err(err) => return analysis_error(err),
    };
    let hidden_exported = if include_exported {
        0
    } else {
        let count = report.exported_unreferenced.len();
        report.exported_unreferenced.clear();
        count
    };
    if cli.quiet {
        return EXIT_OK;
    }
    if cli.format == Format::Json {
        emit_json(|out| serde_json::to_writer_pretty(out, &report));
    } else {
        print_dead_code_text(&report, include_exported, hidden_exported);
    }
    EXIT_OK
}

fn print_dead_code_text(report: &DeadCodeReport, include_exported: bool, hidden_exported: usize) {
    let total_exported = report.exported_unreferenced.len() + hidden_exported;
    line!(
        "Dead-code screening · internal_unreferenced={} · exported_unreferenced={} · excluded_entry_points={}",
        report.internal_unreferenced.len(),
        total_exported,
        report.excluded_entry_points
    );
    print_unreferenced_list("Internal unreferenced", &report.internal_unreferenced);
    if include_exported {
        print_unreferenced_list("Exported unreferenced", &report.exported_unreferenced);
    } else if hidden_exported > 0 {
        line!(
            "Exported unreferenced: {hidden_exported} hidden (pass --include-exported to list them)"
        );
    }
    if !report.language_coverage.is_empty() {
        line!("Language coverage:");
        for cov in &report.language_coverage {
            let reason = if cov.reason.is_empty() {
                String::new()
            } else {
                format!(" — {}", one_line(&cov.reason))
            };
            line!(
                "  {}: {} (measured={}, symbols={}, unresolved_calls={}, internal={}, exported={}){reason}",
                one_line(&cov.language),
                one_line(&cov.status),
                cov.measured,
                cov.total_symbols,
                cov.unresolved_calls,
                cov.unreferenced_internal,
                cov.unreferenced_exported
            );
        }
    }
    for lim in &report.limitations {
        line!("Note: {}", one_line(lim));
    }
}

fn print_unreferenced_list(heading: &str, items: &[UnreferencedSymbol]) {
    if items.is_empty() {
        line!("{heading}: none");
        return;
    }
    line!("{heading} ({}):", items.len());
    for sym in items {
        line!(
            "  [{}] {} ({}:{}) · module={} — {}",
            one_line(&sym.kind),
            one_line(&sym.name),
            one_line(&sym.file),
            sym.line,
            one_line(&sym.module),
            one_line(&sym.reason)
        );
    }
}

pub(crate) fn hotspot_profiles(
    cli: &Cli,
    root: &Path,
    top: usize,
    since: Option<&str>,
    with_complexity: bool,
) -> i32 {
    if let Some(code) = check_text_or_json(cli, "hotspots --profiles") {
        return code;
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let mut config = loaded.config;
    if let Some(window) = since {
        config.review.git_since = window.to_owned();
    }
    let _ = with_complexity;
    let calls = svelo_engine::analyze_calls(root, &config);
    let mut report = match svelo_engine::analyze_hotspot_profiles(root, &config, Some(&calls)) {
        Ok(report) => report,
        Err(err) => return analysis_error(err),
    };
    let total = report.profiles.len();
    report.profiles.truncate(top);
    if cli.quiet {
        return EXIT_OK;
    }
    if cli.format == Format::Json {
        emit_json(|out| serde_json::to_writer_pretty(out, &report));
    } else {
        print_hotspot_profiles_text(&report, total);
    }
    EXIT_OK
}

fn print_hotspot_profiles_text(report: &HotspotProfilesReport, total: usize) {
    line!(
        "Hotspot 5D profiles · {} of {total} candidates",
        report.profiles.len()
    );
    if report.profiles.is_empty() {
        line!("  (no hotspot profiles exceeded thresholds)");
    }
    for (idx, profile) in report.profiles.iter().enumerate() {
        let archetypes = if profile.archetypes.is_empty() {
            "none".to_string()
        } else {
            profile
                .archetypes
                .iter()
                .map(|a| hotspot_archetype_label(*a))
                .collect::<Vec<_>>()
                .join(", ")
        };
        line!(
            "{:>3}. [{}] score={:.1} {} · archetypes={archetypes}",
            idx + 1,
            hotspot_severity_label(profile.severity),
            profile.score,
            one_line(&profile.node)
        );
        line!(
            "     dimensions: {}",
            format_hotspot_dimensions(&profile.dimensions)
        );
        if !profile.unmeasured_dimensions.is_empty() {
            line!(
                "     unmeasured: {}",
                profile.unmeasured_dimensions.join(", ")
            );
        }
        for reason in &profile.reasons {
            line!("     reason: {}", one_line(reason));
        }
    }
    if !report.unmeasured_dimensions.is_empty() {
        line!(
            "Unmeasured dimensions: {}",
            report.unmeasured_dimensions.join(", ")
        );
    }
    for lim in &report.limitations {
        line!("Note: {}", one_line(lim));
    }
}

fn format_hotspot_dimensions(dims: &HotspotDimensions) -> String {
    let mut parts = Vec::new();
    if let Some(c) = dims.complexity {
        parts.push(format!("complexity={c:.1}"));
    }
    if let Some(l) = dims.lines {
        parts.push(format!("lines={l}"));
    }
    if let Some(ch) = dims.churn {
        parts.push(format!("churn={ch}"));
    }
    if let Some(bf) = dims.bus_factor_50 {
        parts.push(format!("bus_factor_50={bf}"));
    }
    if let Some(days) = dims.active_days {
        parts.push(format!("active_days={days}"));
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(", ")
    }
}

pub(crate) fn service_coupling(cli: &Cli, root: &Path) -> i32 {
    if let Some(code) = check_text_or_json(cli, "services --coupling") {
        return code;
    }
    if let Command::Services(args) = &cli.command
        && args.paths.len() > 1
    {
        return usage("services --coupling supports a single project path");
    }
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let report = match svelo_engine::analyze_service_coupling(root, &loaded.config) {
        Ok(report) => report,
        Err(err) => return analysis_error(err),
    };
    if cli.quiet {
        return EXIT_OK;
    }
    if cli.format == Format::Json {
        emit_json(|out| serde_json::to_writer_pretty(out, &report));
    } else {
        print_service_coupling_text(&report);
    }
    EXIT_OK
}

fn print_service_coupling_text(report: &ServiceCouplingReport) {
    line!(
        "Service coupling · services={} · pairs={} · self_calls={} · shared_libraries={}",
        report.metrics.len(),
        report.pairs.len(),
        report.self_calls.len(),
        report.attributed_shared_libraries.len()
    );
    print_service_self_calls(report);
    if !report.metrics.is_empty() {
        line!("Service metrics:");
        for m in &report.metrics {
            line!(
                "  {} · fan_in={} fan_out={} instability={:.2} shared_types={} self_calls={}",
                one_line(&m.service),
                m.fan_in,
                m.fan_out,
                m.instability,
                m.shared_type_count,
                m.self_call_count
            );
        }
    }
    print_service_pairs(report);
    if !report.attributed_shared_libraries.is_empty() {
        let libs: Vec<_> = report
            .attributed_shared_libraries
            .iter()
            .map(|l| one_line(l))
            .collect();
        line!("Attributed shared libraries: {}", libs.join(", "));
    }
    for lim in &report.limitations {
        line!("Note: {}", one_line(lim));
    }
}

fn print_service_self_calls(report: &ServiceCouplingReport) {
    if report.self_calls.is_empty() {
        line!("Self-calls: none");
        return;
    }
    line!("Self-calls ({}):", report.self_calls.len());
    for sc in &report.self_calls {
        line!(
            "  self-call [{}] {}",
            service_kind_label(sc.kind),
            one_line(&sc.service)
        );
        for ev in &sc.evidence {
            let line_suffix = ev.line.map(|n| format!(":{n}")).unwrap_or_default();
            line!(
                "    {}{line_suffix} {}: {}",
                one_line(&ev.file),
                one_line(&ev.pointer),
                one_line(&ev.description)
            );
        }
    }
}

fn print_service_pairs(report: &ServiceCouplingReport) {
    if report.pairs.is_empty() {
        line!("Service pairs: none");
        return;
    }
    line!("Service pairs ({}):", report.pairs.len());
    for pair in &report.pairs {
        line!(
            "  {} -> {} · calls={} · shared_types={} · shared_tables={}",
            one_line(&pair.from_service),
            one_line(&pair.to_service),
            pair.call_count,
            pair.shared_types.len(),
            pair.shared_tables.len()
        );
        if !pair.shared_tables.is_empty() {
            let tables: Vec<_> = pair.shared_tables.iter().map(|t| one_line(t)).collect();
            line!("    shared_tables: {}", tables.join(", "));
        }
        for st in &pair.shared_types {
            line!(
                "    shared_type {} ({}:{})",
                one_line(&st.type_name),
                one_line(&st.file),
                st.line
            );
        }
    }
}

fn n_plus_one_kind_label(kind: NPlusOneKind) -> &'static str {
    match kind {
        NPlusOneKind::Sql => "sql",
        NPlusOneKind::Http => "http",
        NPlusOneKind::Grpc => "grpc",
    }
}

fn hotspot_severity_label(severity: HotspotSeverity) -> &'static str {
    match severity {
        HotspotSeverity::Critical => "critical",
        HotspotSeverity::High => "high",
        HotspotSeverity::Medium => "medium",
        HotspotSeverity::Low => "low",
    }
}

fn hotspot_archetype_label(archetype: HotspotArchetype) -> &'static str {
    match archetype {
        HotspotArchetype::BusFactorRisk => "bus_factor_risk",
        HotspotArchetype::ChronicHotspot => "chronic_hotspot",
        HotspotArchetype::UnstableModule => "unstable_module",
    }
}

fn service_kind_label(kind: ServiceDependencyKind) -> &'static str {
    match kind {
        ServiceDependencyKind::ConfiguredHttp => "configured HTTP",
        ServiceDependencyKind::Startup => "startup",
        ServiceDependencyKind::HttpCall => "HTTP client",
        ServiceDependencyKind::GrpcCall => "gRPC client",
        ServiceDependencyKind::Event => "event flow (inferred)",
        ServiceDependencyKind::ConfiguredReference => "configured reference",
    }
}
