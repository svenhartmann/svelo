//! The tab's data, from the same engine calls as the CLI's report payload
//! (`review_cmd::html_page_with_services`, `insights`).

use std::collections::BTreeMap;
use std::path::Path;

use svelo_engine::analysis::TestabilityReport;
use svelo_engine::core::{
    CallAnalysis, Config, Graph, NodeKind, Report, ReviewSources, Status, Summary,
};
use svelo_engine::{
    CodeMetricsReport, CohesionReport, DuplicationReport, KnowledgeReport, MeasurementReport,
    MutationReport, QualityHistoryReport, QualityReport, TestEvidenceReport,
};

use super::rows::{NodeInfo, Source};

pub struct Inputs {
    pub source: Source,
    pub code: CodeMetricsReport,
    /// `None` when Git could not be read (the CLI fails the page then).
    pub knowledge: Option<KnowledgeReport>,
    pub measurements: MeasurementReport,
    pub cohesion: CohesionReport,
    pub history: QualityHistoryReport,
    pub tests: TestEvidenceReport,
    pub mutations: MutationReport,
    pub duplicates: DuplicationReport,
    /// Imported SARIF findings (`svelo quality --report`).
    pub findings: QualityReport,
    /// Static testability signals (`svelo_engine::analyze_testability_project`).
    pub testability: TestabilityReport,
}

/// Nodes, file edges and scanned paths of the original graph.
pub fn source(graph: &Graph, sources: &ReviewSources) -> Source {
    let index: BTreeMap<_, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id, i))
        .collect();
    Source {
        nodes: graph
            .nodes
            .iter()
            .map(|n| NodeInfo {
                name: n.name.clone(),
                parent: n.parent.and_then(|p| index.get(&p).copied()),
                module: n.kind == NodeKind::Module,
            })
            .collect(),
        edges: graph
            .edges
            .iter()
            .filter_map(|e| Some((*index.get(&e.from)?, *index.get(&e.to)?)))
            .collect(),
        files: sources
            .files
            .iter()
            .filter_map(|f| Some((*index.get(&f.node_id)?, f.path.clone()?)))
            .collect(),
    }
}

impl Inputs {
    /// Reads Git and imported evidence using an empty analysis report
    /// (for tests and callers without a full [`Report`]).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn compute(
        root: &Path,
        graph: &Graph,
        config: &Config,
        sources: &ReviewSources,
        calls: &CallAnalysis,
    ) -> Self {
        let report = Report {
            schema_version: 1,
            summary: Summary {
                nodes: graph.nodes.len() as u32,
                edges: graph.edges.len() as u32,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: Status::Pass,
                ccd: 0,
                acd: 0.0,
                nccd: 0.0,
            },
            config: BTreeMap::new(),
            findings: Vec::new(),
            metrics: BTreeMap::new(),
            semantic: None,
            review_kpis: None,
        };
        Self::compute_with_report(root, graph, config, &report, sources, calls)
    }

    /// Reads Git, imported evidence and static testability signals; slow
    /// (seconds), so the window calls it on a worker thread.
    pub fn compute_with_report(
        root: &Path,
        graph: &Graph,
        config: &Config,
        report: &Report,
        sources: &ReviewSources,
        calls: &CallAnalysis,
    ) -> Self {
        let _span = svelo_engine::self_trace::tracing::info_span!("compute").entered();
        let options = svelo_engine::CoChangeOptions {
            since: config.review.git_since.clone(),
            ..Default::default()
        };
        let co_change = svelo_engine::co_change(root, config, graph, &options).ok();
        Inputs {
            source: source(graph, sources),
            code: svelo_engine::code_metrics(calls),
            knowledge: svelo_engine::knowledge_metrics(root, config, graph).ok(),
            measurements: svelo_engine::read_measurement_runs(root),
            cohesion: svelo_engine::analyze_cohesion(graph, co_change.as_ref()),
            history: svelo_engine::read_quality_history(root),
            tests: svelo_engine::read_test_evidence(root, config, graph),
            mutations: svelo_engine::read_mutations(root, config, graph),
            duplicates: svelo_engine::read_duplicates(root, config, graph),
            findings: svelo_engine::read_quality_findings(root, config, graph),
            testability: svelo_engine::analyze_testability_project(root, config, graph, report),
        }
    }
}
