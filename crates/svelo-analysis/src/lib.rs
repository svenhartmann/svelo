//! `svelo-analysis` — L1: graph analysis (SCC, cycles, metrics,
//! layer checks, cut suggestions, baseline diff). Lands in T12–T17.
//!
//! T12 contributes the SCC detection of [`find_sccs`], T13 the cycle
//! sampling of [`sample_cycles`], T14 the per-module metrics of
//! [`compute_metrics`] and the [`summarize`]d run summary; T15 adds the
//! layer-rule check [`check_layers`]; T16 adds the ranked cut suggestions
//! of [`suggest_cuts`]; T17 adds the baseline ratchet ([`cycle_hash`],
//! [`Baseline`], [`diff`]); T45 adds the zero-config derivations
//! [`suggest_depth`] and [`infer_layers`]; T36 adds the Lakos metrics
//! [`lakos_metrics`] (CCD/ACD/NCCD, Kap. 7); T37 adds the virtual
//! refactoring simulation ([`SimOp`], [`apply_ops`], [`simulate`],
//! [`SimDelta`]); the later tasks build their findings on top of them.

mod adr_drift;
#[cfg(test)]
mod adr_drift_tests;
mod baseline;
mod clustering;
#[cfg(test)]
#[path = "clustering/explain_tests.rs"]
mod clustering_explain_tests;
#[cfg(test)]
#[path = "clustering/louvain_tests.rs"]
mod clustering_louvain_tests;
#[cfg(test)]
#[path = "clustering/sim_bridge_tests.rs"]
mod clustering_sim_bridge_tests;
mod cuts;
mod cycles;
mod decoupling_level;
#[cfg(test)]
mod decoupling_level_tests;
mod derive;
mod dsm;
mod fitness_deps;
#[cfg(test)]
mod fitness_deps_tests;
mod fitness_encapsulation;
#[cfg(test)]
mod fitness_encapsulation_tests;
mod goals;
mod goals_eval;
// Declared here, not in goals.rs: a test file importing its parent back
// would close a file cycle.
#[cfg(test)]
mod goals_tests;
mod goals_thresholds;
mod health;
mod hotspot_profiles;
#[cfg(test)]
mod hotspot_profiles_tests;
mod lakos;
mod layer_drift;
mod layers;
mod leaky;
#[cfg(test)]
mod leaky_tests;
mod metrics;
mod package_cycle;
#[cfg(test)]
mod package_cycle_tests;
mod pc;
mod plan_layer_edges;
mod plan_validation;
#[cfg(test)]
mod plan_validation_identity_tests;
#[cfg(test)]
mod plan_validation_layer_edge_tests;
#[cfg(test)]
mod plan_validation_merge_tests;
#[cfg(test)]
mod plan_validation_prop_tests;
#[cfg(test)]
mod plan_validation_tests;
mod refactoring_brief;
#[cfg(test)]
mod refactoring_brief_identity_tests;
mod refactoring_brief_ops;
#[cfg(test)]
mod refactoring_brief_tests;
mod refactoring_brief_verify;
mod repair_plans;
#[cfg(test)]
mod repair_plans_tests;
mod review;
mod rules;
mod scc;
mod sdp;
mod simulate;
mod simulate_add;
mod structural_smells;
#[cfg(test)]
mod structural_smells_tests;
mod tangles;
mod testability;
#[cfg(test)]
mod testability_tests;
#[cfg(test)]
pub(crate) mod tests_helpers;
mod zones;

pub use adr_drift::evaluate_adr_drift;
pub use baseline::{Baseline, BaselineDiff, cycle_hash, diff};
pub use clustering::{
    CLUSTERING_DEFINITION, CLUSTERING_KIND, CLUSTERING_SCHEMA_VERSION, ClusterCutEdge,
    ClusterOwnershipAlignment, ClusterProposal, ClusterSimulationPreview, ClusteringConfig,
    ClusteringInput, ClusteringReport, CoChangePairWeight, CoChangeSignalInput, ConwayAlignment,
    ConwaySummary, CrossClusterSharedTable, DEFAULT_EPISTEMIC_NOTE, DEFAULT_MAX_LEVELS,
    DEFAULT_MAX_LOCAL_SWEEPS, MAX_RESOLUTION, MIN_MODULARITY_GAIN, MIN_RESOLUTION,
    ModularityAlignment, NodeOwnership, NodeTableUse, OwnerClusterSplit, OwnerShare,
    OwnershipSignalInput, RehomeSimulationPreview, SharedTableSeverity, SharedTablesSignalInput,
    SignalAvailability, SignalBreakdown, SignalKind, SignalStatus, SimulationContext,
    SkippedRehomeMove, TableRef, TableTouchKind, cluster_bounded_contexts,
};
pub use cuts::suggest_cuts;
pub use cycles::{CycleSample, DEFAULT_EDGE_BUDGET, sample_cycles, sample_cycles_bounded};
pub use decoupling_level::{decoupling_level, decoupling_level_with_sccs};
pub use derive::{DerivedLayers, infer_layers, suggest_depth};
pub use dsm::dsm_layout;
pub use fitness_deps::{
    CompiledSelector, EdgeException, NodeAttributes, NodeMeta, check_fitness_dependency_rules,
    fitness_empty_scope_finding, fitness_finding_id, fitness_unmeasured_finding,
};
pub use fitness_encapsulation::check_fitness_encapsulation_rules;
pub use goals::{assess_goals, finding_attribute, goal_evidence_sources};
pub use health::health_index;
pub use hotspot_profiles::{HotspotInput, classify_hotspots};
pub use lakos::{lakos_metrics, lakos_metrics_with_sccs};
pub use layer_drift::layer_drift;
pub use layers::{check_layer_pairs, check_layers, layer_assignment};
pub use leaky::leaky_encapsulation;
pub use metrics::{compute_metrics, summarize};
pub use package_cycle::{
    CycleDirection, CycleWitness, PackageCycleExplanation, ScopeCounts, SourceScope, WitnessEdge,
    explain_package_cycle, source_scope,
};
pub use pc::{
    propagation_cost, propagation_cost_with_sccs, system_propagation_cost,
    system_propagation_cost_with_sccs,
};
pub use plan_validation::{
    PlanFinding, PlanFindingKind, PlanRules, PlanStatus, PlanValidation, ReviewGateComparison,
    validate_plan,
};
pub use refactoring_brief::{
    AddedEdgeInvariant, AddedNodeInvariant, BRIEF_SCHEMA_VERSION, BriefBoundaries, BriefMeta,
    BriefOperation, BriefProvenance, BriefSource, BriefVerificationCommands,
    DependencyViolationInvariant, LayerPairInvariant, MAX_BRIEF_EVIDENCE, MergedNodeInvariant,
    RefactoringBrief, RelocatedNodeInvariant, RemovedEdgeInvariant, ResolvedCycleInvariant,
    TargetInvariants, build_refactoring_brief,
};
pub use refactoring_brief_verify::{
    BriefCheckItem, BriefCheckStatus, BriefMetricsComparison, BriefVerificationResult,
    verify_invariants, verify_refactoring_brief,
};
pub use repair_plans::{
    DEFAULT_MAX_EXAMINED, MAX_PLANS, RepairPlan, RepairPlans, RepairSearch, RepairStats,
    plan_cycle_repairs,
};
pub use review::{analyze_review, match_review_entry_points};
pub use rules::{check_dependency_rules, check_orphans, validate_dependency_rules};
pub use scc::{Scc, find_sccs, index_sccs};
pub use sdp::sdp_violations;
pub use simulate::{SimDelta, SimNodeKind, SimOp, apply_ops, simulate, simulate_applied};
pub use structural_smells::{
    MAX_HUB_LIKE, core_periphery, core_periphery_with_sccs, hub_like_dependencies,
};
pub use tangles::{hub_gini, tangledness, tangledness_with_sccs};
pub use testability::{
    FanOutBucket, HIGH_CONCRETE_FAN_OUT_THRESHOLD, HIGH_FAN_IN_THRESHOLD,
    RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE, TESTABILITY_LIMITATION, TestabilityFinding,
    TestabilityHints, TestabilityReport, analyze_testability, analyze_testability_with_hints,
    analyze_testability_with_inline_tests,
};
pub use zones::zone_stats;

#[cfg(test)]
mod tests {
    use svelo_core::{Config, Graph};

    #[test]
    fn crate_root_reexports_evaluate_adr_drift() {
        let graph = Graph {
            schema_version: 1,
            root: "/project".into(),
            nodes: vec![],
            edges: vec![],
            semantic: None,
            review_kpis: None,
        };
        let report = super::evaluate_adr_drift(&[], &Config::default(), &graph, &[]);
        assert_eq!(report.summary.total, 0);
        assert!(report.decisions.is_empty());
    }
}
