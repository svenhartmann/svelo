//! Details → pattern candidates and API contracts: read once per document,
//! on the tab's worker thread.

use std::path::Path;

use svelo_engine::AnalysisRun;
use svelo_engine::core::{CallAnalysis, ServiceTopology};

use super::contracts;
use super::coupling;
use super::patterns;
use super::state::ServicesState;

/// Pattern candidates and API contracts of `run` against the tab's
/// topology; an unreadable topology counts as empty.
pub fn read(s: &mut ServicesState, root: &Path, run: &AnalysisRun, calls: &CallAnalysis) {
    let read = s.topology.clone();
    let empty = ServiceTopology::default();
    let topology = read.as_ref().as_ref().unwrap_or(&empty);
    s.patterns = patterns::Patterns::new(svelo_engine::analyze_architecture_patterns(
        root,
        &run.config,
        &run.graph,
        calls,
        topology,
    ));
    s.contracts = contracts::Contracts::new(svelo_engine::read_api_contracts(root, topology));
    s.coupling = coupling::Coupling::from_result(
        svelo_engine::analyze_service_coupling_with_inputs(
            root,
            &run.config,
            &run.graph,
            topology,
            Some(calls),
        )
        .map_err(|e| e.to_string()),
    );
}
