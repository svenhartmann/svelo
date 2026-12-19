//! Project-level orchestration for pre-implementation plan validation.

use svelo_analysis::{PlanRules, PlanValidation, SimOp, validate_plan};
use svelo_core::{Cut, Graph, SveloError};

use crate::config::LoadedConfig;

/// Validate planned [`SimOp`]s against an analyzed project's effective policy:
/// effective layers, configured module cut depth, `loaded.config.rules`,
/// `loaded.config.dependency_rules`, and `loaded.config.review`.
///
/// Pure in-memory evaluation: neither `file_graph` nor any file on disk is
/// modified.
pub fn validate_project_plan(
    loaded: &LoadedConfig,
    file_graph: &Graph,
    ops: &[SimOp],
) -> Result<PlanValidation, SveloError> {
    let cut = Cut::at_depth(file_graph, loaded.config.modules.depth as usize);
    let rules = PlanRules {
        deny_cycles: loaded.config.rules.deny_cycles,
        dependency_rules: &loaded.config.dependency_rules,
    };
    validate_plan(
        file_graph,
        &cut,
        ops,
        &loaded.config.layers,
        &rules,
        &loaded.config.review,
    )
}
