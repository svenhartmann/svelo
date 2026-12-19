//! What a source reads (`SearchContext`) and what it hands back (`SourceOutput`).
use crate::findings::EsGap;
use std::path::Path;
use svelo_core::{SearchArtifact, SearchIndexUsage, ServiceDiagnostic, ServiceTopology};
use svelo_flow_common::support::Discovery;

/// Reads one file below the root; `None` when it cannot be read safely (no symlinks, size cap).
pub type Reader = dyn Fn(&Path, &Path) -> Option<String>;

/// Read-only input of every source. Unlike the engine's `ExtractContext` it carries the
/// discovery and the service list (code usages are per owning service), and the engine's
/// safe file reader, which cannot move into this crate (ADR 0025).
pub(crate) struct SearchContext<'a> {
    pub(crate) root: &'a Path,
    pub(crate) discovery: &'a Discovery,
    pub(crate) topology: &'a ServiceTopology,
    pub(crate) read: &'a Reader,
}

/// One source's contribution; the merge puts them together.
#[derive(Default)]
pub(crate) struct SourceOutput {
    pub(crate) artifacts: Vec<SearchArtifact>,
    pub(crate) usages: Vec<SearchIndexUsage>,
    pub(crate) diagnostics: Vec<ServiceDiagnostic>,
}

impl SourceOutput {
    /// Takes what the readers wrote into a scratch report.
    pub(crate) fn from_scratch(scratch: ServiceTopology) -> Self {
        Self {
            artifacts: scratch.elasticsearch.artifacts,
            usages: scratch.elasticsearch.usages,
            diagnostics: scratch.diagnostics,
        }
    }

    /// Saved-object notes are no gap; every other diagnostic leaves the report incomplete.
    pub(crate) fn complete(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|d| EsGap::SavedObjects.matches(&d.message))
    }
}
