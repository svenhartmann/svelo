//! L2: the Elasticsearch map of a project (ADR 0023, 0025): sources (Terraform, search templates,
//! code), their merge, findings and the graph. One format is one module in `sources/` and one row
//! in `sources::SOURCES`.
mod analysis;
mod analysis_use;
mod context;
mod findings;
mod graph;
mod merge;
mod quality;
mod sources;
mod synonyms;

pub use analysis::{ChainRef, SearchAnalysisPart, search_analysis_parts, search_builtin};
pub use analysis_use::{
    SearchAnalysisUse, SearchAnalysisUser, SearchAnalyzerDifference, SearchFieldRole,
    search_analysis_users, search_analyzer_difference, search_field_analyzers, search_field_depth,
    search_field_role,
};
pub use context::Reader;
use context::SearchContext;
pub use findings::{is_detail_gap, is_elasticsearch_gap, search_artifact_covers};
pub use graph::{SearchEdge, SearchGraph, SearchNode, search_graph, short_scope};
pub use merge::merge_set;
pub use quality::search_quality;
pub use synonyms::{SynonymFilterInfo, SynonymRule, parse_synonym_rules, synonym_filters};

use std::path::Path;
use svelo_core::ServiceTopology;
use svelo_flow_common::support::Discovery;

/// Runs every source over the report's services and merges the result into `report`.
/// Called after the deployments and tables are known; no earlier step reads the Elasticsearch map.
pub fn analyze(root: &Path, discovery: &Discovery, read: &Reader, report: &mut ServiceTopology) {
    let ctx = SearchContext {
        root,
        discovery,
        topology: report,
        read,
    };
    let mut outputs: Vec<_> = sources::SOURCES.iter().map(|source| source(&ctx)).collect();
    let syn_gaps = synonyms::enrich_outputs(&ctx, &mut outputs);
    outputs.push(syn_gaps);
    merge::apply(report, outputs);
}
