//! Engine orchestration for multi-signal bounded-context clustering (ADR 0034).

use std::path::Path;

use svelo_analysis::{
    ClusteringConfig, ClusteringInput, ClusteringReport, SimulationContext,
    cluster_bounded_contexts,
};
use svelo_core::{Config, Cut, Graph, NodeId, NodeKind, SveloError, aggregate};

use crate::clustering_signals::{
    FileLifter, collect_co_change_signal, collect_ownership_signal, collect_shared_tables_signal,
};
use crate::pipeline::{Level, NamedGraph};
use crate::review_sources::collect_file_sources;

/// Options controlling scope, granularity and signal collection for
/// [`analyze_bounded_contexts`].
#[derive(Debug, Clone, PartialEq)]
pub struct DecomposeOptions {
    pub clustering: ClusteringConfig,
    /// Tree depth for `Level::Module`; defaults to `config.modules.depth`.
    pub depth: Option<usize>,
    /// Optional module path restricting clustering to a single subtree.
    pub within: Option<String>,
    /// Module-level (default) or file-level clustering granularity.
    pub level: Level,
    /// Git history window for co-change evidence (default `"180.days"`).
    pub since: String,
    /// Minimum shared commits for a co-change pair (default `3`).
    pub min_shared: u32,
    pub enable_git: bool,
    pub enable_tables: bool,
    pub enable_ownership: bool,
}

impl Default for DecomposeOptions {
    fn default() -> Self {
        Self {
            clustering: ClusteringConfig::default(),
            depth: None,
            within: None,
            level: Level::Module,
            since: "180.days".to_string(),
            min_shared: 3,
            enable_git: true,
            enable_tables: true,
            enable_ownership: true,
        }
    }
}

/// Collect active repository signals (static graph, Git co-change, SQL tables,
/// local CODEOWNERS), lift them onto the resolved `Cut`, and compute a
/// deterministic [`ClusteringReport`] with validated `SimOp` previews.
#[tracing::instrument(skip_all)]
pub fn analyze_bounded_contexts<'a>(
    root: &Path,
    config: &Config,
    graph: impl Into<NamedGraph<'a>>,
    options: &DecomposeOptions,
) -> Result<ClusteringReport, SveloError> {
    options.clustering.validate()?;
    if options.min_shared == 0 {
        return Err(SveloError::Config(
            "decompose requires min_shared >= 1".to_string(),
        ));
    }
    let named = graph.into();
    let full = named.graph;
    let cut = resolve_decompose_cut(full, config, options)?;
    let view = aggregate(full, &cut);

    let file_sources = collect_file_sources(root, config, named)?;
    let lifter = FileLifter::new(full, &cut, &file_sources);

    let co_change = collect_co_change_signal(
        root,
        &options.since,
        options.min_shared,
        options.enable_git,
        &lifter,
    )?;
    let shared_tables = collect_shared_tables_signal(
        root,
        &config.project.source_roots,
        options.enable_tables,
        &lifter,
    )?;
    let ownership =
        collect_ownership_signal(root, full, &file_sources, options.enable_ownership, &lifter)?;

    let input = ClusteringInput {
        view: &view,
        co_change: Some(co_change),
        shared_tables: Some(shared_tables),
        ownership: Some(ownership),
        simulation: Some(SimulationContext {
            full_graph: full,
            cut: &cut,
            layers: &config.layers,
        }),
    };
    cluster_bounded_contexts(&input, &options.clustering)
}

fn resolve_decompose_cut(
    graph: &Graph,
    config: &Config,
    options: &DecomposeOptions,
) -> Result<Cut, SveloError> {
    let base_depth = match options.level {
        Level::File => usize::MAX,
        Level::Module => options.depth.unwrap_or(config.modules.depth as usize),
    };
    let Some(within_raw) = options.within.as_deref() else {
        let raw_cut = Cut::at_depth(graph, base_depth);
        return Ok(strip_pseudo_nodes(graph, &raw_cut));
    };

    let within = within_raw.trim_matches('/');
    let scope = graph
        .nodes
        .iter()
        .find(|n| n.name == within)
        .ok_or_else(|| {
            SveloError::Analysis(format!("decompose: unknown module \"{within_raw}\""))
        })?;
    if scope.kind != NodeKind::Module {
        return Err(SveloError::Analysis(format!(
            "decompose: \"{within_raw}\" is not a module"
        )));
    }
    let scope_depth = graph.ancestors_of(scope.id).len();
    let effective_depth = match (options.level, options.depth) {
        (Level::File, _) => usize::MAX,
        (Level::Module, Some(d)) => d,
        (Level::Module, None) => (config.modules.depth as usize).max(scope_depth + 1),
    };
    let raw_cut = Cut::at_depth(graph, effective_depth);
    let scoped = Cut::new(raw_cut.nodes().iter().copied().filter(|&id| {
        !is_pseudo_node(graph, id) && (id == scope.id || graph.ancestors_of(id).contains(&scope.id))
    }));
    Ok(scoped)
}

fn strip_pseudo_nodes(graph: &Graph, cut: &Cut) -> Cut {
    Cut::new(
        cut.nodes()
            .iter()
            .copied()
            .filter(|&id| !is_pseudo_node(graph, id)),
    )
}

fn is_pseudo_node(graph: &Graph, id: NodeId) -> bool {
    graph.node_name(id).is_some_and(|name| name.ends_with("/*"))
}
