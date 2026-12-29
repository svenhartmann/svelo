//! Deterministic multi-signal bounded-context clustering (ADR 0034).

pub(crate) mod alignment;
#[cfg(test)]
mod alignment_tests;
pub(crate) mod explain;
pub(crate) mod louvain;
pub(crate) mod signals;
#[cfg(test)]
mod signals_tests;
pub(crate) mod sim_bridge;

use serde::{Deserialize, Serialize};
use svelo_core::SveloError;

pub use alignment::ModularityAlignment;
pub use explain::{
    ClusterCutEdge, ClusterOwnershipAlignment, ConwayAlignment, ConwaySummary,
    CrossClusterSharedTable, OwnerClusterSplit, OwnerShare, SharedTableSeverity, SignalBreakdown,
    TableRef,
};
pub use signals::{
    CLUSTERING_DEFINITION, CLUSTERING_KIND, CLUSTERING_SCHEMA_VERSION, ClusteringConfig,
    ClusteringInput, CoChangePairWeight, CoChangeSignalInput, DEFAULT_EPISTEMIC_NOTE,
    DEFAULT_MAX_LEVELS, DEFAULT_MAX_LOCAL_SWEEPS, MAX_RESOLUTION, MIN_MODULARITY_GAIN,
    MIN_RESOLUTION, NodeOwnership, NodeTableUse, OwnershipSignalInput, SharedTablesSignalInput,
    SignalAvailability, SignalKind, SignalStatus, SimulationContext, TableTouchKind,
};
pub use sim_bridge::{ClusterSimulationPreview, RehomeSimulationPreview, SkippedRehomeMove};

/// One proposed bounded context (structural hypothesis, never ground truth).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterProposal {
    /// Stable deterministic id (`bc-1`, `bc-2`, ...).
    pub id: String,
    /// Heuristic hypothesis label from longest common path prefix or hub segment.
    pub label: String,
    /// Sorted visible `Cut` node names belonging to this cluster.
    pub members: Vec<String>,
    pub member_count: usize,
    pub internal_weight: f64,
    pub external_weight: f64,
    pub cohesion_ratio: f64,
    pub signal_breakdown: SignalBreakdown,
    pub internal_static_edges: usize,
    pub cut_edges: Vec<ClusterCutEdge>,
    pub owned_tables: Vec<TableRef>,
    pub shared_tables: Vec<TableRef>,
    pub ownership: ClusterOwnershipAlignment,
    pub extraction_sim: ClusterSimulationPreview,
    pub rehome_sim: RehomeSimulationPreview,
}

/// Full bounded-context clustering report (schema v1, ADR 0034).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusteringReport {
    pub schema_version: u32,
    pub definition: String,
    pub kind: String,
    pub epistemic_note: String,
    pub modularity_q: f64,
    pub resolution: f64,
    pub converged: bool,
    pub levels: usize,
    pub total_sweeps: usize,
    pub diagnostics: Vec<String>,
    pub signals: Vec<SignalStatus>,
    pub clusters: Vec<ClusterProposal>,
    pub unassigned_nodes: Vec<String>,
    pub shared_tables: Vec<CrossClusterSharedTable>,
    pub conway_summary: ConwaySummary,
    pub decomposition_sim: ClusterSimulationPreview,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<ModularityAlignment>,
}

/// Run deterministic multi-signal Leiden-refined Louvain clustering on the
/// visible nodes of `input.view`, enriched with explainability, shared-table
/// warnings, Conway's-Law alignment and validated `SimOp` simulation previews.
#[tracing::instrument(skip_all)]
pub fn cluster_bounded_contexts(
    input: &ClusteringInput<'_>,
    config: &ClusteringConfig,
) -> Result<ClusteringReport, SveloError> {
    let matrix = signals::build_signal_matrix(input, config)?;
    let out = louvain::run_louvain(matrix.node_names.len(), &matrix.combined_adj, config);
    let mut diagnostics = out.diagnostics;
    let unassigned_nodes: Vec<String> = out
        .unassigned
        .iter()
        .map(|&idx| matrix.node_names[idx].clone())
        .collect();
    if !unassigned_nodes.is_empty() && !out.clusters.is_empty() {
        diagnostics.push(format!(
            "{} isolated node(s) had zero coupling across active signals and were placed in unassigned_nodes.",
            unassigned_nodes.len()
        ));
    }
    let (explains, shared_tables, conway_summary) =
        explain::explain_clusters(input, &matrix, &out.clusters);
    let cut_refs: Vec<&[ClusterCutEdge]> =
        explains.iter().map(|e| e.cut_edges.as_slice()).collect();
    let sims = sim_bridge::build_simulation_previews(input, &matrix, &out.clusters, &cut_refs)?;
    let alignment = alignment::compute_modularity_alignment(
        input,
        &matrix,
        &out.clusters,
        out.modularity_q,
        config.resolution,
    );

    let clusters = assemble_clusters(
        &matrix.node_names,
        &out.clusters,
        explains,
        sims.extraction,
        sims.rehome,
    );

    Ok(ClusteringReport {
        schema_version: CLUSTERING_SCHEMA_VERSION,
        definition: CLUSTERING_DEFINITION.to_string(),
        kind: CLUSTERING_KIND.to_string(),
        epistemic_note: DEFAULT_EPISTEMIC_NOTE.to_string(),
        modularity_q: out.modularity_q,
        resolution: config.resolution,
        converged: out.converged,
        levels: out.levels,
        total_sweeps: out.total_sweeps,
        diagnostics,
        signals: matrix.signals,
        clusters,
        unassigned_nodes,
        shared_tables,
        conway_summary,
        decomposition_sim: sims.decomposition,
        alignment,
    })
}

fn assemble_clusters(
    node_names: &[String],
    cluster_idxs: &[Vec<usize>],
    explains: Vec<explain::ClusterExplain>,
    extractions: Vec<ClusterSimulationPreview>,
    rehomes: Vec<RehomeSimulationPreview>,
) -> Vec<ClusterProposal> {
    cluster_idxs
        .iter()
        .zip(explains)
        .zip(extractions)
        .zip(rehomes)
        .enumerate()
        .map(|(i, (((member_idxs, ex), extraction_sim), rehome_sim))| {
            let members: Vec<String> = member_idxs
                .iter()
                .map(|&idx| node_names[idx].clone())
                .collect();
            ClusterProposal {
                id: format!("bc-{}", i + 1),
                label: ex.label,
                member_count: members.len(),
                members,
                internal_weight: ex.internal_weight,
                external_weight: ex.external_weight,
                cohesion_ratio: ex.cohesion_ratio,
                signal_breakdown: ex.signal_breakdown,
                internal_static_edges: ex.internal_static_edges,
                cut_edges: ex.cut_edges,
                owned_tables: ex.owned_tables,
                shared_tables: ex.shared_tables,
                ownership: ex.ownership,
                extraction_sim,
                rehome_sim,
            }
        })
        .collect()
}
