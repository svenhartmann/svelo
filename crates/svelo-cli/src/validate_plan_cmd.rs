//! `svelo validate-plan`: pre-implementation validation of planned nodes,
//! edges and refactorings against declared layers, cycles, dependency rules and
//! `[review]` KPI gates (Kap. 9 exit codes: 0 pass · 1 fail · 2 usage · 3 error).

use std::path::Path;

use svelo_engine::analysis::{
    PlanFinding, PlanFindingKind, PlanStatus, PlanValidation, ReviewGateComparison,
};
use svelo_engine::core::Severity;
use svelo_engine::{Level, analyze_run, empty_analysis_error, load_config, validate_project_plan};

use crate::args::{Cli, Command, Format, format_label};
use crate::output::{EXIT_FOUND, EXIT_OK, analysis_error, emit, usage};
use crate::simulate_cmd::parse_ops;

/// Handler for `Command::ValidatePlan`.
pub(crate) fn run(cli: &Cli, root: &Path) -> i32 {
    let Command::ValidatePlan {
        sim_ops, format, ..
    } = &cli.command
    else {
        unreachable!("dispatched for validate-plan only");
    };
    if !matches!(format, Format::Text | Format::Json) {
        return usage(format!(
            "invalid value '{}' for '--format': validate-plan supports text and json",
            format_label(*format)
        ));
    }
    let ops = match parse_ops(sim_ops) {
        Ok(ops) => ops,
        Err(code) => return code,
    };
    let loaded = match load_config(cli.config.as_deref(), root) {
        Ok(loaded) => loaded,
        Err(err) => return analysis_error(err),
    };
    let run = match analyze_run(root, &loaded, Level::Module) {
        Ok(run) => run,
        Err(err) => return analysis_error(err),
    };
    if let Some(msg) = empty_analysis_error(root, &run.graph) {
        return analysis_error(msg);
    }
    let validation = match validate_project_plan(&run.effective_config(), &run.graph, &ops) {
        Ok(result) => result,
        Err(err) => return analysis_error(err),
    };
    if !cli.quiet {
        match format {
            Format::Json => emit(
                &serde_json::to_string_pretty(&validation)
                    .expect("PlanValidation is plain data and always serializable"),
            ),
            _ => emit_validation_text(&validation),
        }
    }
    if validation.status == PlanStatus::Pass {
        EXIT_OK
    } else {
        EXIT_FOUND
    }
}

fn emit_validation_text(v: &PlanValidation) {
    let status = match v.status {
        PlanStatus::Pass => "PASS",
        PlanStatus::Fail => "FAIL",
    };
    outln!("status: {status}");
    outln!("ACD: {:.3} -> {:.3}", v.acd_before, v.acd_after);
    outln!("SCCs: {} -> {}", v.scc_count_before, v.scc_count_after);
    emit_findings_section("introduced findings", &v.introduced_findings);
    emit_findings_section("resolved findings", &v.resolved_findings);
    emit_review_gates(&v.review_gates);
}

fn emit_findings_section(title: &str, findings: &[PlanFinding]) {
    if findings.is_empty() {
        outln!("{title}: none");
        return;
    }
    outln!("{title} ({}):", findings.len());
    for finding in findings {
        outln!(
            "  [{}] {} {}: {}",
            severity_label(finding.severity),
            kind_label(finding.kind),
            finding.id,
            finding.message
        );
    }
}

fn emit_review_gates(gates: &ReviewGateComparison) {
    if gates.breached_gates.is_empty() {
        outln!("review gates: ok");
    } else {
        outln!(
            "review gates: BREACHED ({})",
            gates.breached_gates.join(", ")
        );
    }
    let sdp_limit = gates
        .max_sdp_violations
        .map_or_else(|| "none".to_string(), |v| v.to_string());
    let sdp_flag = breach_tag(gates, "max_sdp_violations");
    outln!(
        "  sdp_violations: {} -> {} (limit: {sdp_limit}){sdp_flag}",
        gates.sdp_violations_before,
        gates.sdp_violations_after
    );
    let tan_limit = gates
        .max_tangledness
        .map_or_else(|| "none".to_string(), |v| format!("{v:.3}"));
    let tan_flag = breach_tag(gates, "max_tangledness");
    outln!(
        "  tangledness: {:.3} -> {:.3} (limit: {tan_limit}){tan_flag}",
        gates.tangledness_before,
        gates.tangledness_after
    );
    let pc_limit = gates
        .max_propagation_cost_limit
        .map_or_else(|| "none".to_string(), |v| format!("{v:.3}"));
    let pc_flag = breach_tag(gates, "max_propagation_cost");
    outln!(
        "  max_propagation_cost: {:.3} -> {:.3} (limit: {pc_limit}){pc_flag}",
        gates.max_propagation_cost_before,
        gates.max_propagation_cost_after
    );
}

fn breach_tag(gates: &ReviewGateComparison, name: &str) -> &'static str {
    if gates.breached_gates.iter().any(|g| g == name) {
        " [BREACHED]"
    } else {
        ""
    }
}

fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

fn kind_label(kind: PlanFindingKind) -> &'static str {
    match kind {
        PlanFindingKind::LayerViolation => "layer_violation",
        PlanFindingKind::ModuleCycle => "module_cycle",
        PlanFindingKind::FileCycle => "file_cycle",
        PlanFindingKind::DependencyRule => "dependency_rule",
    }
}
