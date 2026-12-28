//! Deep call-graph, hotspot, loop-depth, dead-code, and service-coupling
//! evidence collectors for the offline shareable HTML report.

use std::collections::BTreeMap;
use std::path::Path;

use svelo_core::{
    CallAnalysis, DeadCodeReport, GitStatus, HotspotProfilesReport, LoopDepthReport, ModuleMetrics,
    ReviewSources, ServiceCouplingReport, ServiceTopology, ServicesConfig,
};

use crate::dead_code::analyze_dead_code_with_calls;
use crate::effective::AnalysisRun;
use crate::hotspot_profiles::analyze_hotspot_profiles_with_graph;
use crate::knowledge_metrics::{KnowledgeReport, knowledge_metrics};
use crate::loop_depth::analyze_loops_and_n_plus_one_with_inputs;
use crate::service_coupling::analyze_service_coupling_with_inputs;
use crate::share_report_html::sections::{PathSanitizer, sanitize_service_evidence};

pub(super) struct EvidenceInputs<'a> {
    pub(super) root: &'a Path,
    pub(super) run: &'a AnalysisRun,
    pub(super) review_sources: Option<&'a ReviewSources>,
    pub(super) file_metrics: Option<&'a BTreeMap<String, ModuleMetrics>>,
    pub(super) services: Option<&'a ServiceTopology>,
    pub(super) calls: Option<&'a CallAnalysis>,
    pub(super) sanitizer: &'a PathSanitizer,
}

pub(super) struct DeepEvidence {
    pub(super) hotspot_profiles: Option<HotspotProfilesReport>,
    pub(super) loop_depth: Option<LoopDepthReport>,
    pub(super) dead_code: Option<DeadCodeReport>,
    pub(super) service_coupling: Option<ServiceCouplingReport>,
}

impl DeepEvidence {
    pub(super) fn gather(ctx: &EvidenceInputs<'_>) -> Self {
        let hotspot_profiles = ctx
            .review_sources
            .filter(|s| !s.files.is_empty())
            .zip(ctx.file_metrics)
            .map(|(s, metrics)| build_hotspots(ctx, s, metrics));
        let loop_depth = ctx
            .calls
            .map(|c| build_loops(c, ctx.services, ctx.sanitizer));
        let dead_code = ctx
            .calls
            .and_then(|c| build_dead_code(ctx.root, ctx.run, c, ctx.sanitizer));
        let service_coupling = ctx
            .services
            .filter(|t| has_service_context(t, &ctx.run.config.services))
            .and_then(|t| build_coupling(ctx, t));
        Self {
            hotspot_profiles,
            loop_depth,
            dead_code,
            service_coupling,
        }
    }
}

fn has_service_context(topo: &ServiceTopology, cfg: &ServicesConfig) -> bool {
    !topo.services.is_empty()
        || !topo.projects.is_empty()
        || !topo.dependencies.is_empty()
        || !topo.self_calls.is_empty()
        || !topo.datastores.shared.is_empty()
        || !cfg.is_empty()
}

fn build_hotspots(
    ctx: &EvidenceInputs<'_>,
    sources: &ReviewSources,
    file_metrics: &BTreeMap<String, ModuleMetrics>,
) -> HotspotProfilesReport {
    let run = ctx.run;
    let knowledge = if sources.git.status == GitStatus::Available {
        knowledge_metrics(ctx.root, &run.config, (&run.graph, &run.source_names))
            .unwrap_or_else(|_| empty_knowledge(&run.config.review.git_since))
    } else {
        empty_knowledge(&run.config.review.git_since)
    };
    let code = ctx.calls.map(svelo_semantic::code_metrics::code_metrics);
    let thresholds = run
        .config
        .review
        .hotspot_thresholds
        .clone()
        .unwrap_or_default();
    let report = analyze_hotspot_profiles_with_graph(
        &run.graph,
        sources,
        &knowledge,
        file_metrics,
        code.as_ref(),
        &thresholds,
    );
    sanitize_hotspots(report, ctx.sanitizer)
}

fn empty_knowledge(since: &str) -> KnowledgeReport {
    KnowledgeReport {
        definition: String::new(),
        status: "unavailable".into(),
        since: since.to_string(),
        commits: 0,
        files: Vec::new(),
        packages: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn build_loops(
    calls: &CallAnalysis,
    services: Option<&ServiceTopology>,
    sanitizer: &PathSanitizer,
) -> LoopDepthReport {
    let empty = ServiceTopology::default();
    let topo = services.unwrap_or(&empty);
    let report = analyze_loops_and_n_plus_one_with_inputs(calls, topo);
    sanitize_loop_depth(report, sanitizer)
}

fn build_dead_code(
    root: &Path,
    run: &AnalysisRun,
    calls: &CallAnalysis,
    sanitizer: &PathSanitizer,
) -> Option<DeadCodeReport> {
    let report = analyze_dead_code_with_calls(root, &run.config, calls).ok()?;
    Some(sanitize_dead_code(report, sanitizer))
}

fn build_coupling(
    ctx: &EvidenceInputs<'_>,
    topo: &ServiceTopology,
) -> Option<ServiceCouplingReport> {
    let report = analyze_service_coupling_with_inputs(
        ctx.root,
        &ctx.run.config,
        &ctx.run.graph,
        topo,
        ctx.calls,
    )
    .ok()?;
    Some(sanitize_service_coupling(report, ctx.sanitizer))
}

fn sanitize_hotspots(
    mut report: HotspotProfilesReport,
    sanitizer: &PathSanitizer,
) -> HotspotProfilesReport {
    for p in &mut report.profiles {
        p.node = sanitizer.clean(&p.node);
        p.reasons = sanitizer.clean_vec(std::mem::take(&mut p.reasons));
    }
    report.limitations = sanitizer.clean_vec(report.limitations);
    report
}

fn sanitize_loop_depth(mut report: LoopDepthReport, sanitizer: &PathSanitizer) -> LoopDepthReport {
    for m in &mut report.nested_loop_hotspots {
        m.method_id = sanitizer.clean(&m.method_id);
        m.class_id = sanitizer.clean(&m.class_id);
        m.file = sanitizer.clean(&m.file);
        for step in &mut m.call_chain {
            step.from_method = sanitizer.clean(&step.from_method);
            step.to_method = sanitizer.clean(&step.to_method);
            step.file = sanitizer.clean(&step.file);
        }
    }
    for c in &mut report.n_plus_one_candidates {
        c.method_id = sanitizer.clean(&c.method_id);
        c.file = sanitizer.clean(&c.file);
        c.target = sanitizer.clean(&c.target);
        c.reason = sanitizer.clean(&c.reason);
        for step in &mut c.call_chain {
            step.from_method = sanitizer.clean(&step.from_method);
            step.to_method = sanitizer.clean(&step.to_method);
            step.file = sanitizer.clean(&step.file);
        }
    }
    for cov in &mut report.language_coverage {
        cov.reason = sanitizer.clean(&cov.reason);
    }
    report.limitations = sanitizer.clean_vec(report.limitations);
    report
}

fn sanitize_dead_code(mut report: DeadCodeReport, sanitizer: &PathSanitizer) -> DeadCodeReport {
    for sym in report
        .internal_unreferenced
        .iter_mut()
        .chain(report.exported_unreferenced.iter_mut())
    {
        sym.symbol_id = sanitizer.clean(&sym.symbol_id);
        sym.file = sanitizer.clean(&sym.file);
        sym.module = sanitizer.clean(&sym.module);
        sym.reason = sanitizer.clean(&sym.reason);
    }
    for cov in &mut report.language_coverage {
        cov.reason = sanitizer.clean(&cov.reason);
    }
    report.limitations = sanitizer.clean_vec(report.limitations);
    report
}

fn sanitize_service_coupling(
    mut report: ServiceCouplingReport,
    sanitizer: &PathSanitizer,
) -> ServiceCouplingReport {
    for sc in &mut report.self_calls {
        sanitize_service_evidence(&mut sc.evidence, sanitizer);
    }
    for pair in &mut report.pairs {
        for st in &mut pair.shared_types {
            st.file = sanitizer.clean(&st.file);
        }
    }
    report.attributed_shared_libraries = sanitizer.clean_vec(report.attributed_shared_libraries);
    report.limitations = sanitizer.clean_vec(report.limitations);
    report
}
