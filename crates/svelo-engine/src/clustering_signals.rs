//! Repository signal collection and `Cut`-level projection for bounded-context
//! clustering (ADR 0034).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use svelo_analysis::{
    CoChangePairWeight, CoChangeSignalInput, NodeOwnership, NodeTableUse, OwnershipSignalInput,
    SharedTablesSignalInput, SignalAvailability, TableTouchKind,
};
use svelo_core::{
    AccessMode, Cut, GitStatus, Graph, NodeId, NodeKind, ReviewSources, ServiceTopology, SveloError,
};
use svelo_extract::strip_root;

use crate::ownership::{OwnershipStatus, analyze_ownership};
use crate::review_sources::{MAX_COMMITS, MAX_LOG_BYTES, collect_git_history};

const MAX_FILES_PER_COMMIT: usize = 100;
const MAX_PAIR_OCCURRENCES: u64 = 1_000_000;
const MAX_CANDIDATE_PAIRS: usize = 100_000;

/// Maps source file nodes and project-relative paths onto visible `Cut` node names,
/// excluding synthetic `…/*` package pseudo-files (ADR 0034 §2).
pub(crate) struct FileLifter {
    node_to_visible: BTreeMap<NodeId, String>,
    path_to_visible: BTreeMap<String, String>,
    visible_names: BTreeSet<String>,
    visible_modules: BTreeSet<String>,
    pub unmapped_files: usize,
}

impl FileLifter {
    pub(crate) fn new(graph: &Graph, cut: &Cut, sources: &ReviewSources) -> Self {
        let mut visible_names = BTreeSet::new();
        let mut visible_modules = BTreeSet::new();
        for &id in cut.nodes() {
            if let Some(node) = graph.node(id) {
                visible_names.insert(node.name.clone());
                if node.kind == NodeKind::Module {
                    visible_modules.insert(node.name.clone());
                }
            }
        }
        let path_by_id: BTreeMap<NodeId, &str> = sources
            .files
            .iter()
            .filter_map(|f| f.path.as_deref().map(|p| (f.node_id, p)))
            .collect();

        let mut node_to_visible = BTreeMap::new();
        let mut path_to_visible = BTreeMap::new();
        let mut unmapped_files = 0usize;
        for node in &graph.nodes {
            if node.kind != NodeKind::File || node.name.ends_with("/*") {
                continue;
            }
            let Some(vis_id) = visible_ancestor(graph, cut, node.id) else {
                continue;
            };
            let Some(vis_name) = graph.node_name(vis_id) else {
                continue;
            };
            node_to_visible.insert(node.id, vis_name.to_string());
            if let Some(path) = path_by_id.get(&node.id) {
                path_to_visible.insert(normalize_rel_path(path), vis_name.to_string());
            } else {
                unmapped_files += 1;
            }
        }
        Self {
            node_to_visible,
            path_to_visible,
            visible_names,
            visible_modules,
            unmapped_files,
        }
    }

    pub(crate) fn visible_of_node(&self, id: NodeId) -> Option<&str> {
        self.node_to_visible.get(&id).map(String::as_str)
    }

    pub(crate) fn lift_source_path(&self, rel_path: &str) -> Option<&str> {
        let norm = normalize_rel_path(rel_path);
        self.path_to_visible.get(&norm).map(String::as_str)
    }

    /// Lift any project-relative file path (including non-graph files like `.sql`
    /// migrations) onto its visible `Cut` node name.
    pub(crate) fn lift_any_path(&self, rel_path: &str, source_roots: &[String]) -> Option<&str> {
        let norm = normalize_rel_path(rel_path);
        if let Some(vis) = self.path_to_visible.get(&norm) {
            return Some(vis.as_str());
        }
        let stripped = strip_root(&norm, source_roots);
        if let Some(vis) = self.visible_names.get(&stripped) {
            return Some(vis.as_str());
        }
        let mut cur = stripped.as_str();
        while let Some((parent, _)) = cur.rsplit_once('/') {
            if let Some(vis) = self.visible_modules.get(parent) {
                return Some(vis.as_str());
            }
            cur = parent;
        }
        None
    }
}

fn visible_ancestor(graph: &Graph, cut: &Cut, id: NodeId) -> Option<NodeId> {
    if cut.contains(id) {
        return Some(id);
    }
    graph
        .ancestors_of(id)
        .into_iter()
        .find(|anc| cut.contains(*anc))
}

fn normalize_rel_path(raw: &str) -> String {
    let slash = raw.replace('\\', "/");
    slash.strip_prefix("./").unwrap_or(&slash).to_string()
}

/// Collect commit-level Jaccard co-change pairs projected onto visible `Cut` nodes,
/// **retaining** statically connected pairs (ADR 0034 §2.2).
pub(crate) fn collect_co_change_signal(
    root: &Path,
    since: &str,
    min_shared: u32,
    enabled: bool,
    lifter: &FileLifter,
) -> Result<CoChangeSignalInput, SveloError> {
    if !enabled {
        return Ok(CoChangeSignalInput {
            status: SignalAvailability::Disabled,
            reason: "Git co-change signal disabled via options.".to_string(),
            pairs: Vec::new(),
        });
    }
    crate::config::validate_review_since(since)?;
    let history = collect_git_history(root, since, MAX_COMMITS, MAX_LOG_BYTES);
    if history.evidence.status != GitStatus::Available {
        return Ok(CoChangeSignalInput {
            status: SignalAvailability::Unavailable,
            reason: history
                .evidence
                .message
                .unwrap_or_else(|| "Git history is unavailable.".to_string()),
            pairs: Vec::new(),
        });
    }
    if history.commits.is_empty() {
        return Ok(CoChangeSignalInput {
            status: SignalAvailability::Unavailable,
            reason: format!("No readable Git commits found within --since={since}."),
            pairs: Vec::new(),
        });
    }

    let counts = count_cut_co_changes(&history.commits, lifter);
    let pairs = build_co_change_pairs(&counts.touched, &counts.shared, min_shared);
    let partial = history.evidence.shallow
        || history.evidence.truncated
        || counts.truncated
        || counts.skipped_bulk > 0
        || lifter.unmapped_files > 0;
    let status = if partial {
        SignalAvailability::Partial
    } else {
        SignalAvailability::Available
    };
    let reason = format!(
        "Projected {} commit(s) (since {since}, min_shared={min_shared}) onto visible Cut nodes; {} pair(s) met threshold{}.",
        counts.considered,
        pairs.len(),
        if partial {
            " (partial history or coverage)"
        } else {
            ""
        }
    );
    Ok(CoChangeSignalInput {
        status,
        reason,
        pairs,
    })
}

struct CoChangeCounts<'a> {
    touched: BTreeMap<&'a str, u32>,
    shared: BTreeMap<(&'a str, &'a str), u32>,
    considered: usize,
    skipped_bulk: usize,
    truncated: bool,
}

fn count_cut_co_changes<'a>(
    commits: &'a [crate::review_sources::GitCommit],
    lifter: &'a FileLifter,
) -> CoChangeCounts<'a> {
    let mut touched: BTreeMap<&str, u32> = BTreeMap::new();
    let mut shared: BTreeMap<(&str, &str), u32> = BTreeMap::new();
    let mut pair_occurrences = 0u64;
    let mut considered = 0usize;
    let mut skipped_bulk = 0usize;
    let mut truncated = false;

    'commits: for commit in commits {
        let mut mapped_file_count = 0usize;
        let mut visible_nodes: BTreeSet<&str> = BTreeSet::new();
        for path in &commit.paths {
            if let Some(vis) = lifter.lift_source_path(path) {
                mapped_file_count += 1;
                visible_nodes.insert(vis);
            }
        }
        if mapped_file_count > MAX_FILES_PER_COMMIT {
            skipped_bulk += 1;
            continue;
        }
        if visible_nodes.is_empty() {
            continue;
        }
        considered += 1;
        for &node in &visible_nodes {
            *touched.entry(node).or_default() += 1;
        }
        let list: Vec<&str> = visible_nodes.into_iter().collect();
        if !accumulate_commit_pairs(&list, &mut shared, &mut pair_occurrences) {
            truncated = true;
            break 'commits;
        }
    }
    CoChangeCounts {
        touched,
        shared,
        considered,
        skipped_bulk,
        truncated,
    }
}

fn accumulate_commit_pairs<'a>(
    list: &[&'a str],
    shared: &mut BTreeMap<(&'a str, &'a str), u32>,
    pair_occurrences: &mut u64,
) -> bool {
    for i in 0..list.len() {
        for &right in &list[i + 1..] {
            if *pair_occurrences >= MAX_PAIR_OCCURRENCES {
                return false;
            }
            *pair_occurrences += 1;
            let pair = (list[i], right);
            if !shared.contains_key(&pair) && shared.len() >= MAX_CANDIDATE_PAIRS {
                return false;
            }
            *shared.entry(pair).or_default() += 1;
        }
    }
    true
}

fn build_co_change_pairs(
    touched: &BTreeMap<&str, u32>,
    shared: &BTreeMap<(&str, &str), u32>,
    min_shared: u32,
) -> Vec<CoChangePairWeight> {
    let mut pairs = Vec::new();
    for (&(left, right), &shared_commits) in shared {
        if shared_commits < min_shared {
            continue;
        }
        let denom = touched[left] + touched[right] - shared_commits;
        if denom == 0 {
            continue;
        }
        pairs.push(CoChangePairWeight {
            left: left.to_string(),
            right: right.to_string(),
            jaccard: shared_commits as f64 / denom as f64,
            shared_commits,
        });
    }
    pairs
}

/// Project static SQL table declarations and read/write accesses from
/// `svelo-services` onto visible `Cut` nodes (ADR 0034 §2.3, ADR 0012).
pub(crate) fn collect_shared_tables_signal(
    root: &Path,
    source_roots: &[String],
    enabled: bool,
    lifter: &FileLifter,
) -> Result<SharedTablesSignalInput, SveloError> {
    if !enabled {
        return Ok(SharedTablesSignalInput {
            status: SignalAvailability::Disabled,
            reason: "SQL shared-tables signal disabled via options.".to_string(),
            uses: Vec::new(),
        });
    }
    let topology = svelo_services::analyze_services(root)?;
    let (uses, unmapped) = project_table_uses(&topology, source_roots, lifter);
    if uses.is_empty() {
        return Ok(SharedTablesSignalInput {
            status: SignalAvailability::Unavailable,
            reason: "No static SQL table definitions or accesses mapped to visible nodes."
                .to_string(),
            uses,
        });
    }
    let has_sql_gaps = !topology.complete
        || unmapped > 0
        || topology.diagnostics.iter().any(|d| {
            d.message.contains("built at run time")
                || d.message.contains("SQL string not read")
                || d.message.contains("Table name is not a literal")
        });
    let status = if has_sql_gaps {
        SignalAvailability::Partial
    } else {
        SignalAvailability::Available
    };
    let reason = format!(
        "Mapped {} SQL table use(s) from static declarations and query literals onto visible Cut nodes{}.",
        uses.len(),
        if has_sql_gaps {
            " (partial coverage: dynamic SQL or unmapped evidence present)"
        } else {
            ""
        }
    );
    Ok(SharedTablesSignalInput {
        status,
        reason,
        uses,
    })
}

fn project_table_uses(
    topology: &ServiceTopology,
    source_roots: &[String],
    lifter: &FileLifter,
) -> (Vec<NodeTableUse>, usize) {
    let mut seen: BTreeSet<(String, String, Option<String>, TableTouchKind)> = BTreeSet::new();
    let mut unmapped = 0usize;

    for table in &topology.datastores.tables {
        for ev in &table.evidence {
            if let Some(node) = lifter.lift_any_path(&ev.file, source_roots) {
                seen.insert((
                    node.to_string(),
                    table.name.clone(),
                    table.schema.clone(),
                    TableTouchKind::Declaration,
                ));
            } else {
                unmapped += 1;
            }
        }
    }
    for access in &topology.datastores.accesses {
        let mode = match access.mode {
            AccessMode::Read => TableTouchKind::Read,
            AccessMode::Write => TableTouchKind::Write,
        };
        for ev in &access.evidence {
            if let Some(node) = lifter.lift_any_path(&ev.file, source_roots) {
                seen.insert((
                    node.to_string(),
                    access.table.clone(),
                    access.schema.clone(),
                    mode,
                ));
            } else {
                unmapped += 1;
            }
        }
    }
    let uses = seen
        .into_iter()
        .map(|(node, table, schema, mode)| NodeTableUse {
            node,
            table,
            schema,
            mode,
        })
        .collect();
    (uses, unmapped)
}

/// Project local `CODEOWNERS` assignments onto visible `Cut` nodes (ADR 0034 §2.4).
pub(crate) fn collect_ownership_signal(
    root: &Path,
    graph: &Graph,
    sources: &ReviewSources,
    enabled: bool,
    lifter: &FileLifter,
) -> Result<OwnershipSignalInput, SveloError> {
    if !enabled {
        return Ok(OwnershipSignalInput {
            status: SignalAvailability::Disabled,
            reason: "CODEOWNERS ownership signal disabled via options.".to_string(),
            nodes: Vec::new(),
        });
    }
    let report = analyze_ownership(root, graph, sources, &[])?;
    if report.status == OwnershipStatus::Unavailable {
        let reason = report
            .warnings
            .last()
            .cloned()
            .unwrap_or_else(|| "No CODEOWNERS file found.".to_string());
        return Ok(OwnershipSignalInput {
            status: SignalAvailability::Unavailable,
            reason,
            nodes: Vec::new(),
        });
    }

    let mut per_node: BTreeMap<String, (u32, u32, BTreeMap<String, u32>)> = BTreeMap::new();
    for assignment in &report.assignments {
        let Some(vis) = lifter.visible_of_node(assignment.node_id) else {
            continue;
        };
        let slot = per_node
            .entry(vis.to_string())
            .or_insert_with(|| (0, 0, BTreeMap::new()));
        if assignment.owners.is_empty() {
            if assignment.path.is_some() {
                slot.1 += 1;
            }
        } else {
            slot.0 += 1;
            for owner in &assignment.owners {
                *slot.2.entry(owner.clone()).or_default() += 1;
            }
        }
    }
    let nodes: Vec<NodeOwnership> = per_node
        .into_iter()
        .map(
            |(node, (owned_files, unowned_files, owner_file_counts))| NodeOwnership {
                node,
                owned_files,
                unowned_files,
                owner_file_counts,
            },
        )
        .collect();
    let status = if report.complete {
        SignalAvailability::Available
    } else {
        SignalAvailability::Partial
    };
    let path_label = report.codeowners_path.as_deref().unwrap_or("CODEOWNERS");
    let reason = format!(
        "Loaded {path_label}: {}/{} mapped files owned.",
        report.owned_files, report.mapped_files
    );
    Ok(OwnershipSignalInput {
        status,
        reason,
        nodes,
    })
}
