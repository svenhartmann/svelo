//! Calls tab deep-analysis state and Slint view-model builders for
//! interprocedural loop depth / static N+1 candidates (R3) and call-graph
//! dead-code screening (R4).

use std::path::Path;

use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    CallAnalysis, Config, DeadCodeReport, LoopCallStep, LoopDepthReport, MethodTransitiveLoop,
    NPlusOneCandidate, NPlusOneKind, ServiceTopology, SymbolExposure, UnreferencedSymbol,
};

use crate::tab_support::model;
use crate::ui::{
    CallsDeadCodeModel, CallsDeadCoverageRow, CallsLoopCoverageRow, CallsLoopHotspot,
    CallsLoopsModel, CallsNPlusOneRow, CallsUnrefRow,
};

fn int(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

pub const DEEP_PAGE: usize = 20;
const CHAIN_CAP: usize = 8;

/// Deep-analysis sub-view state kept on [`super::state::State`].
pub struct DeepState {
    pub loops: Option<LoopDepthReport>,
    pub dead_code: Option<DeadCodeReport>,
    pub loops_open: bool,
    pub dead_code_open: bool,
    pub dead_code_exported: bool,
    pub hotspot_limit: usize,
    pub n_plus_one_limit: usize,
    pub dead_code_limit: usize,
}

impl Default for DeepState {
    fn default() -> Self {
        Self {
            loops: None,
            dead_code: None,
            loops_open: false,
            dead_code_open: false,
            dead_code_exported: false,
            hotspot_limit: DEEP_PAGE,
            n_plus_one_limit: DEEP_PAGE,
            dead_code_limit: DEEP_PAGE,
        }
    }
}

impl DeepState {
    pub fn new(loops: LoopDepthReport, dead_code: DeadCodeReport) -> Self {
        Self {
            loops: Some(loops),
            dead_code: Some(dead_code),
            ..Default::default()
        }
    }

    /// Compute both reports reusing already-loaded calls and topology.
    pub fn compute(
        root: &Path,
        config: &Config,
        calls: &CallAnalysis,
        topology: Result<&ServiceTopology, &str>,
    ) -> Self {
        let empty = ServiceTopology::default();
        let topo = topology.unwrap_or(&empty);
        let mut loops = svelo_engine::analyze_loops_and_n_plus_one_with_inputs(calls, topo);
        if topology.is_err() || !topo.complete {
            let note = "Service topology scan is incomplete; static N+1 candidates may be partial.";
            if !loops.limitations.iter().any(|l| l == note) {
                loops.limitations.push(note.into());
            }
        }
        let dead_code = match svelo_engine::analyze_dead_code_with_calls(root, config, calls) {
            Ok(report) => report,
            Err(err) => DeadCodeReport {
                limitations: vec![one_line(&err.to_string()).into_owned()],
                ..Default::default()
            },
        };
        Self::new(loops, dead_code)
    }

    pub fn set_dead_code_exported(&mut self, exported: bool) {
        self.dead_code_exported = exported;
        self.dead_code_limit = DEEP_PAGE;
    }

    pub fn more_hotspots(&mut self) {
        self.hotspot_limit += DEEP_PAGE;
    }

    pub fn more_n_plus_one(&mut self) {
        self.n_plus_one_limit += DEEP_PAGE;
    }

    pub fn more_dead_code(&mut self) {
        self.dead_code_limit += DEEP_PAGE;
    }

    pub fn loops_model(&self) -> CallsLoopsModel {
        let Some(report) = &self.loops else {
            return CallsLoopsModel::default();
        };
        build_loops_model(report, self.hotspot_limit, self.n_plus_one_limit)
    }

    pub fn dead_code_model(&self) -> CallsDeadCodeModel {
        let Some(report) = &self.dead_code else {
            return CallsDeadCodeModel::default();
        };
        build_dead_code_model(report, self.dead_code_exported, self.dead_code_limit)
    }
}

fn short_method(method_id: &str) -> &str {
    let tail = method_id.rsplit("::").next().unwrap_or(method_id);
    tail.split('@').next().unwrap_or(tail)
}

fn format_method_display(h: &MethodTransitiveLoop) -> String {
    let short = short_method(&h.method_id);
    if short.is_empty() {
        one_line(&h.name).into_owned()
    } else {
        one_line(short).into_owned()
    }
}

/// Format a call chain witness into a single readable line.
pub fn format_call_chain(steps: &[LoopCallStep]) -> String {
    if steps.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = steps
        .iter()
        .take(CHAIN_CAP)
        .map(|s| {
            format!(
                "{} → {} ({}:{}, d={})",
                one_line(short_method(&s.from_method)),
                one_line(short_method(&s.to_method)),
                one_line(&s.file),
                s.line,
                s.loop_depth
            )
        })
        .collect();
    if steps.len() > CHAIN_CAP {
        parts.push(format!("… +{}", steps.len() - CHAIN_CAP));
    }
    parts.join(" · ")
}

fn n_plus_one_kind_str(kind: NPlusOneKind) -> &'static str {
    match kind {
        NPlusOneKind::Sql => "sql",
        NPlusOneKind::Http => "http",
        NPlusOneKind::Grpc => "grpc",
    }
}

fn map_hotspot(h: &MethodTransitiveLoop) -> CallsLoopHotspot {
    CallsLoopHotspot {
        method: format_method_display(h).into(),
        location: format!("{}:{}", h.file, h.line).into(),
        file: h.file.as_str().into(),
        line: h.line as i32,
        local_depth: h.local_loop_depth as i32,
        transitive_depth: h.transitive_loop_depth as i32,
        recursive: h.in_recursive_loop_cycle,
        call_chain: format_call_chain(&h.call_chain).into(),
    }
}

fn map_n_plus_one(c: &NPlusOneCandidate) -> CallsNPlusOneRow {
    CallsNPlusOneRow {
        kind: n_plus_one_kind_str(c.kind).into(),
        target: one_line(&c.target).as_ref().into(),
        location: format!("{}:{}", c.file, c.line).into(),
        file: c.file.as_str().into(),
        line: c.line as i32,
        effective_depth: c.loop_depth as i32,
        call_chain: format_call_chain(&c.call_chain).into(),
        reason: one_line(&c.reason).as_ref().into(),
    }
}

/// Build the Slint model for the Calls tab Loop Depth & N+1 section.
pub fn build_loops_model(
    report: &LoopDepthReport,
    hotspot_limit: usize,
    n_plus_one_limit: usize,
) -> CallsLoopsModel {
    let unmeasured: Vec<&str> = report
        .language_coverage
        .iter()
        .filter(|c| !c.measured || c.status == "unmeasured")
        .map(|c| c.language.as_str())
        .collect();
    CallsLoopsModel {
        ready: true,
        hotspot_count: int(report.nested_loop_hotspots.len()),
        n_plus_one_count: int(report.n_plus_one_candidates.len()),
        hotspots: model(
            report
                .nested_loop_hotspots
                .iter()
                .take(hotspot_limit)
                .map(map_hotspot),
        ),
        hotspots_more: report.nested_loop_hotspots.len() > hotspot_limit,
        n_plus_one: model(
            report
                .n_plus_one_candidates
                .iter()
                .take(n_plus_one_limit)
                .map(map_n_plus_one),
        ),
        n_plus_one_more: report.n_plus_one_candidates.len() > n_plus_one_limit,
        coverage: model(
            report
                .language_coverage
                .iter()
                .map(|c| CallsLoopCoverageRow {
                    language: one_line(&c.language).as_ref().into(),
                    status: c.status.as_str().into(),
                    measured: c.measured,
                    methods: c.methods_analyzed as i32,
                    reason: one_line(&c.reason).as_ref().into(),
                }),
        ),
        has_unmeasured: !unmeasured.is_empty(),
        unmeasured_languages: unmeasured.join(", ").into(),
        limitations: model(
            report
                .limitations
                .iter()
                .map(|l| one_line(l).as_ref().into()),
        ),
    }
}

fn map_unref(sym: &UnreferencedSymbol) -> CallsUnrefRow {
    CallsUnrefRow {
        name: one_line(&sym.name).as_ref().into(),
        kind: sym.kind.as_str().into(),
        module: one_line(&sym.module).as_ref().into(),
        location: format!("{}:{}", sym.file, sym.line).into(),
        file: sym.file.as_str().into(),
        line: sym.line as i32,
        exported: sym.exposure == SymbolExposure::Exported,
        reason: one_line(&sym.reason).as_ref().into(),
    }
}

/// Build the Slint model for the Calls tab Unreferenced Symbols section.
pub fn build_dead_code_model(
    report: &DeadCodeReport,
    show_exported: bool,
    limit: usize,
) -> CallsDeadCodeModel {
    let selected = if show_exported {
        &report.exported_unreferenced
    } else {
        &report.internal_unreferenced
    };
    let has_unmeasured = report
        .language_coverage
        .iter()
        .any(|c| !c.measured || c.status == "unmeasured");
    CallsDeadCodeModel {
        ready: true,
        show_exported,
        internal_count: int(report.internal_unreferenced.len()),
        exported_count: int(report.exported_unreferenced.len()),
        excluded_entry_points: report.excluded_entry_points as i32,
        rows: model(selected.iter().take(limit).map(map_unref)),
        more: selected.len() > limit,
        coverage: model(
            report
                .language_coverage
                .iter()
                .map(|c| CallsDeadCoverageRow {
                    language: one_line(&c.language).as_ref().into(),
                    status: c.status.as_str().into(),
                    measured: c.measured,
                    total_symbols: c.total_symbols as i32,
                    unresolved_calls: c.unresolved_calls as i32,
                    internal_count: c.unreferenced_internal as i32,
                    exported_count: c.unreferenced_exported as i32,
                    reason: one_line(&c.reason).as_ref().into(),
                }),
        ),
        has_unmeasured,
        limitations: model(
            report
                .limitations
                .iter()
                .map(|l| one_line(l).as_ref().into()),
        ),
    }
}
