//! Report gate helpers for [`super::build_report_with_view`].

use std::collections::BTreeMap;

use svelo_analysis::{Scc, compute_metrics, find_sccs, sample_cycles_bounded, suggest_cuts};
use svelo_core::{
    Config, Cut, DenyCycles, Finding, FindingKind, Graph, ModuleMetrics, Severity, Status, Summary,
    SveloError, aggregate,
};

/// Cycle sampling bound per SCC (Kap. 7: `max_cycles_per_scc`).
pub(crate) const MAX_CYCLES_PER_SCC: usize = 100;
/// Maximum cycle length in nodes (Kap. 7: `max_cycle_len`).
pub(crate) const MAX_CYCLE_LEN: usize = 20;
/// Cut suggestions per SCC finding.
const MAX_CUTS_PER_SCC: usize = 5;

/// The granularity [`analyze`](crate::effective::analyze) reports at (CLI/MCP `--level`, Kap. 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The default view: modules named by `modules.depth` (Kap. 5.2).
    Module,
    /// Every source file is a node of its own (raw tree, `--level file`).
    File,
}

/// Already-computed module-level graph data reused by [`metric_findings`].
pub(super) struct ModuleViewCache<'a> {
    pub(super) view: &'a Graph,
    pub(super) sccs: &'a [Scc],
    pub(super) metrics: &'a BTreeMap<String, ModuleMetrics>,
    pub(super) acd: f64,
}

/// Optional extra cycle findings when `deny_cycles` targets a different level
/// than the displayed view, plus the computed file-level `(view, sccs)` when
/// the gate level is [`Level::File`].
pub(super) fn cross_level_cycle_findings(
    full: &Graph,
    config: &Config,
    level: Level,
) -> (Vec<Finding>, Option<(Graph, Vec<Scc>)>) {
    let gate_level = match config.rules.deny_cycles {
        DenyCycles::Module => Some(Level::Module),
        DenyCycles::File => Some(Level::File),
        DenyCycles::Off => None,
    };
    let Some(gate_level) = gate_level.filter(|gate| *gate != level) else {
        return (Vec::new(), None);
    };
    let depth = if gate_level == Level::File {
        usize::MAX
    } else {
        config.modules.depth as usize
    };
    let gate_view = aggregate(full, &Cut::at_depth(full, depth));
    let gate_sccs = find_sccs(&gate_view);
    let prefix = if gate_level == Level::File {
        "file-"
    } else {
        "module-"
    };
    let findings = cycle_findings(&gate_view, &gate_sccs, Severity::Error, prefix);
    let file_gate = (gate_level == Level::File).then_some((gate_view, gate_sccs));
    (findings, file_gate)
}

/// Metric gates join the findings after the summary; an Error gate fails it.
pub(super) fn add_gates(findings: &mut Vec<Finding>, summary: &mut Summary, gates: Vec<Finding>) {
    if gates.iter().any(|gate| gate.severity == Severity::Error) {
        summary.status = Status::Fail;
    }
    findings.extend(gates);
}

fn threshold_finding(id: String, nodes: Vec<String>, edge_count: u32) -> Finding {
    Finding {
        message: None,
        evidence: Vec::new(),
        kind: FindingKind::MetricThreshold,
        id,
        severity: Severity::Error,
        nodes,
        edge_count,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

/// Metric gates always use the configured module view; SCC size follows
/// the file policy when enabled. Baselines only accept Cycle findings.
#[tracing::instrument(skip_all)]
pub(super) fn metric_findings(
    full: &Graph,
    config: &Config,
    module_cache: Option<ModuleViewCache<'_>>,
    file_cache: Option<(&Graph, &[Scc])>,
) -> Result<Vec<Finding>, SveloError> {
    let owned_view;
    let owned_sccs;
    let (view, mod_sccs): (&Graph, &[Scc]) = match &module_cache {
        Some(c) => (c.view, c.sccs),
        None => {
            owned_view = aggregate(full, &Cut::at_depth(full, config.modules.depth as usize));
            owned_sccs = find_sccs(&owned_view);
            (&owned_view, &owned_sccs)
        }
    };
    let mut findings = scc_size_findings(full, view, mod_sccs, file_cache, config);
    let acd = || {
        module_cache
            .as_ref()
            .map_or_else(|| svelo_analysis::lakos_metrics(view).1, |c| c.acd)
    };
    if config.rules.max_acd > 0.0 && acd() > config.rules.max_acd as f64 {
        findings.push(threshold_finding(
            "metric-max-acd".into(),
            view.nodes.iter().map(|node| node.name.clone()).collect(),
            view.edges.len() as u32,
        ));
    }
    if config.rules.max_instability_core > 0.0 {
        let cached_metrics = module_cache.as_ref().map(|c| c.metrics);
        findings.extend(core_instability_findings(
            view,
            mod_sccs,
            config,
            cached_metrics,
        )?);
    }
    Ok(findings)
}

fn scc_size_findings(
    full: &Graph,
    view: &Graph,
    mod_sccs: &[Scc],
    file_cache: Option<(&Graph, &[Scc])>,
    config: &Config,
) -> Vec<Finding> {
    let owned_file_view;
    let owned_file_sccs;
    let (scc_view, scc_list): (&Graph, &[Scc]) = if config.rules.deny_cycles == DenyCycles::File {
        match file_cache {
            Some(pair) => pair,
            None => {
                owned_file_view = aggregate(full, &Cut::at_depth(full, usize::MAX));
                owned_file_sccs = find_sccs(&owned_file_view);
                (&owned_file_view, &owned_file_sccs)
            }
        }
    } else {
        (view, mod_sccs)
    };
    let max_size = config.rules.max_scc_size as usize;
    scc_list
        .iter()
        .filter(|scc| scc.node_ids.len() > max_size)
        .map(|scc| {
            let nodes = scc
                .node_ids
                .iter()
                .filter_map(|id| scc_view.node_name(*id).map(str::to_owned))
                .collect();
            threshold_finding(
                format!("metric-max-scc-size-{}", scc.id),
                nodes,
                scc.edges.len() as u32,
            )
        })
        .collect()
}

fn core_instability_findings(
    view: &Graph,
    sccs: &[Scc],
    config: &Config,
    cached_metrics: Option<&BTreeMap<String, ModuleMetrics>>,
) -> Result<Vec<Finding>, SveloError> {
    let mut sets = Vec::with_capacity(config.layers.len());
    for layer in &config.layers {
        let mut builder = globset::GlobSetBuilder::new();
        for pattern in &layer.contains {
            builder.add(
                globset::Glob::new(pattern).map_err(|err| SveloError::Config(err.to_string()))?,
            );
        }
        sets.push(
            builder
                .build()
                .map_err(|err| SveloError::Config(err.to_string()))?,
        );
    }
    let owned_metrics;
    let metrics = match cached_metrics {
        Some(m) => m,
        None => {
            owned_metrics = compute_metrics(view, sccs);
            &owned_metrics
        }
    };
    let mut findings = Vec::new();
    for (name, metric) in metrics {
        let Some(index) = sets.iter().position(|set| set.is_match(name)) else {
            continue;
        };
        let layer = &config.layers[index];
        if layer.origin == svelo_core::LayerOrigin::Declared
            && layer.may_depend_on.is_empty()
            && metric.instability > config.rules.max_instability_core
        {
            findings.push(threshold_finding(
                format!("metric-max-instability-core-{name}"),
                vec![name.clone()],
                metric.fan_out,
            ));
        }
    }
    Ok(findings)
}

#[tracing::instrument(skip_all)]
pub(super) fn cycle_findings(
    view: &Graph,
    sccs: &[Scc],
    severity: Severity,
    prefix: &str,
) -> Vec<Finding> {
    sccs.iter()
        .map(|scc| {
            let sample = sample_cycles_bounded(
                view,
                scc,
                MAX_CYCLES_PER_SCC,
                MAX_CYCLE_LEN,
                svelo_analysis::DEFAULT_EDGE_BUDGET,
            );
            let cycles = sample.cycles;
            let mut suggested_cuts = suggest_cuts(view, scc, &cycles, MAX_CUTS_PER_SCC);
            for cut in &mut suggested_cuts {
                cut.reason
                    .push_str("; root-limited sample, not an exhaustive cycle search");
            }
            Finding {
                message: None,
                evidence: Vec::new(),
                kind: FindingKind::Cycle,
                id: format!("{prefix}{}", scc.id),
                severity,
                nodes: scc
                    .node_ids
                    .iter()
                    .filter_map(|&id| view.node_name(id).map(str::to_string))
                    .collect(),
                edge_count: scc.edges.len() as u32,
                cycles_sampled: cycles.len() as u32,
                sampling: Some(sample.sampling),
                suggested_cuts,
            }
        })
        .collect()
}

/// Whether `deny_cycles` forbids cycles *at* `level` (Kap. 11).
pub(super) fn deny_matches(deny: DenyCycles, level: Level) -> bool {
    matches!(
        (deny, level),
        (DenyCycles::Module, Level::Module) | (DenyCycles::File, Level::File)
    )
}
