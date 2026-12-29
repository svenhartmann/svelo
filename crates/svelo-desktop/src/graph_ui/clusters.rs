//! Explorer → Clusters (ADR 0034): lazy worker-thread bounded-context
//! clustering per document, cached until re-analysis, with direct hand-off
//! into `graph_ui::simulation`.

use std::sync::Arc;

use slint::ComponentHandle;
use svelo_engine::analysis::{
    ClusterProposal, ClusteringConfig, ClusteringReport, ConwayAlignment, SharedTableSeverity,
    SignalAvailability, SignalKind, SimOp, TableTouchKind,
};
use svelo_engine::{DecomposeOptions, Level, analyze_bounded_contexts};

use crate::context::Analysis;
#[cfg(test)]
use crate::context::Loaded;
use crate::documents::{self, with_store};
use crate::model_sync::sync_rows;
use crate::panes_ui;
use crate::ui::{
    AppWindow, ClusterCutItem, ClusterMemberItem, ClusterOwnerItem, ClusterRow, ClusterTableItem,
    ClustersData, SignalPill,
};

const OWNERSHIP_OPT_IN_WEIGHT: f64 = 0.15;
const RESOLUTIONS: [f64; 3] = [0.75, 1.0, 1.5];

/// Per-document clustering cache; dropped automatically by `Document::forget_derived`
/// when "Analyze again" runs.
pub struct ClustersState {
    pub resolution_preset: i32,
    pub weight_ownership: bool,
    pub loading: bool,
    pub report: Option<ClusteringReport>,
    pub error: Option<String>,
    pub selected: Option<usize>,
    generation: u64,
}

impl Default for ClustersState {
    fn default() -> Self {
        Self {
            resolution_preset: 1,
            weight_ownership: false,
            loading: false,
            report: None,
            error: None,
            selected: None,
            generation: 0,
        }
    }
}

impl ClustersState {
    pub fn options_for(&self, git_since: &str) -> DecomposeOptions {
        let idx = self.resolution_preset.clamp(0, 2) as usize;
        let mut clustering = ClusteringConfig {
            resolution: RESOLUTIONS[idx],
            ..ClusteringConfig::default()
        };
        if self.weight_ownership {
            clustering.weight_ownership = OWNERSHIP_OPT_IN_WEIGHT;
        }
        DecomposeOptions {
            clustering,
            level: Level::Module,
            since: git_since.to_string(),
            ..DecomposeOptions::default()
        }
    }

    /// Blocking computation used by unit tests.
    #[cfg(test)]
    pub fn compute_sync(&mut self, data: &Loaded) {
        let opts = self.options_for(&data.run.config.review.git_since);
        let named = (&data.run.graph, &data.run.source_names);
        match analyze_bounded_contexts(data.root, &data.run.config, named, &opts) {
            Ok(report) => self.apply_result(Ok(report)),
            Err(err) => self.apply_result(Err(err.to_string())),
        }
    }

    pub fn apply_result(&mut self, result: Result<ClusteringReport, String>) {
        self.loading = false;
        match result {
            Ok(report) => {
                self.selected = (!report.clusters.is_empty()).then_some(0);
                self.report = Some(report);
                self.error = None;
            }
            Err(err) => {
                self.report = None;
                self.selected = None;
                self.error = Some(err);
            }
        }
    }

    pub fn select(&mut self, index: usize) {
        if self
            .report
            .as_ref()
            .is_some_and(|r| index < r.clusters.len())
        {
            self.selected = Some(index);
        }
    }

    pub fn ops_for(&self, action: &str, arg: &str) -> Vec<SimOp> {
        let Some(report) = &self.report else {
            return Vec::new();
        };
        match action {
            "clusters-sim-full" => report.decomposition_sim.ops.clone(),
            "clusters-sim-boundary" => find_cluster(report, arg, self.selected)
                .map(|c| c.extraction_sim.ops.clone())
                .unwrap_or_default(),
            "clusters-sim-rehome" => find_cluster(report, arg, self.selected)
                .map(|c| c.rehome_sim.ops.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }
}

fn find_cluster<'a>(
    report: &'a ClusteringReport,
    id: &str,
    selected: Option<usize>,
) -> Option<&'a ClusterProposal> {
    if !id.is_empty()
        && let Some(c) = report.clusters.iter().find(|c| c.id == id)
    {
        return Some(c);
    }
    selected.and_then(|i| report.clusters.get(i))
}

/// Start computing clusters lazily on a worker thread if the active document
/// does not already hold a cached report or an in-flight computation.
/// Called from `Graph::show`, so it does not re-enter `panes_ui::sync`.
pub fn ensure_loaded(ui: &AppWindow) {
    let should_start = documents::with_active_state_or(ClustersState::default, |s| {
        s.report.is_none() && s.error.is_none() && !s.loading
    });
    if should_start == Some(true) {
        spawn_compute(ui, false);
    }
}

/// Handle `clusters-*` actions from `clusters.slint`. Returns `true` when handled.
pub fn handle_action(ui: &AppWindow, action: &str, arg: &str) -> bool {
    match action {
        "clusters-res" => {
            if let Ok(preset) = arg.parse::<i32>() {
                documents::with_active_state_or(ClustersState::default, |s| {
                    s.resolution_preset = preset.clamp(0, 2);
                });
                spawn_compute(ui, true);
            }
        }
        "clusters-owner-weight" => {
            documents::with_active_state_or(ClustersState::default, |s| {
                s.weight_ownership = !s.weight_ownership;
            });
            spawn_compute(ui, true);
        }
        "clusters-recompute" => spawn_compute(ui, true),
        "clusters-select" => {
            if let Ok(idx) = arg.parse::<usize>() {
                documents::with_active_state_or(ClustersState::default, |s| s.select(idx));
                panes_ui::sync(ui);
            }
        }
        "clusters-sim-boundary" | "clusters-sim-full" | "clusters-sim-rehome" => {
            let ops = documents::with_active_state(|s: &mut ClustersState| s.ops_for(action, arg))
                .unwrap_or_default();
            if !ops.is_empty() {
                super::simulation::act(ui, "plan", "", ops);
                panes_ui::sync(ui);
            }
        }
        _ => return false,
    }
    true
}

fn spawn_compute(ui: &AppWindow, sync_now: bool) {
    let Some((doc, analysis)) = with_store(|s| {
        let d = s.active()?;
        Some((d.id, d.analysis.clone()?))
    }) else {
        return;
    };
    let Some((opts, local_gen)) = documents::with_active_state_or(ClustersState::default, |s| {
        s.generation += 1;
        s.loading = true;
        s.error = None;
        (
            s.options_for(&analysis.run.config.review.git_since),
            s.generation,
        )
    }) else {
        return;
    };
    if sync_now {
        panes_ui::sync(ui);
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let loaded = analysis.loaded();
        let named = (&loaded.run.graph, &loaded.run.source_names);
        let result = analyze_bounded_contexts(loaded.root, &loaded.run.config, named, &opts)
            .map_err(|err| err.to_string());
        let _ = weak.upgrade_in_event_loop(move |ui| {
            finish_compute(&ui, doc, &analysis, local_gen, result);
        });
    });
}

fn finish_compute(
    ui: &AppWindow,
    doc: documents::DocId,
    analysis: &Arc<Analysis>,
    local_gen: u64,
    result: Result<ClusteringReport, String>,
) {
    let still_valid = with_store(|s| {
        s.active().is_some_and(|d| {
            d.id == doc
                && d.analysis
                    .as_ref()
                    .is_some_and(|a| Arc::ptr_eq(a, analysis))
        })
    });
    if !still_valid {
        return;
    }
    documents::with_active_state(|s: &mut ClustersState| {
        if s.generation == local_gen {
            s.apply_result(result);
        }
    });
    panes_ui::sync(ui);
}

/// Active document's [`ClustersData`] for `graph_data`.
pub fn data(old: &ClustersData) -> ClustersData {
    documents::with_active_state(|s: &mut ClustersState| build_data(s, old)).unwrap_or_default()
}

/// Pure view-model projection from [`ClustersState`] into [`ClustersData`].
pub fn build_data(state: &ClustersState, old: &ClustersData) -> ClustersData {
    let mut out = ClustersData {
        loading: state.loading,
        ready: state.report.is_some(),
        error: state.error.clone().unwrap_or_default().into(),
        resolution_preset: state.resolution_preset,
        weight_ownership: state.weight_ownership,
        selected: state.selected.map_or(-1, |i| i as i32),
        ..Default::default()
    };
    let Some(report) = &state.report else {
        return out;
    };
    out.modularity = format!("{:.3}", report.modularity_q).into();
    out.cluster_count = report.clusters.len() as i32;
    out.shared_table_count = report.shared_tables.len() as i32;
    out.unassigned_count = report.unassigned_nodes.len() as i32;
    out.conway_summary = format_conway_summary(report).into();
    let dsim = &report.decomposition_sim;
    out.can_simulate_full = !dsim.ops.is_empty();
    out.full_split_summary = format!(
        "Full split: {} cut(s) · ACD {:.2} → {:.2} · SCCs {} → {}",
        dsim.ops.len(),
        dsim.delta.acd_before,
        dsim.delta.acd_after,
        dsim.delta.scc_count_before,
        dsim.delta.scc_count_after
    )
    .into();
    out.signals = sync_rows(&old.signals, signal_pills(report));
    out.clusters = sync_rows(&old.clusters, cluster_rows(report));
    super::clusters_alignment::apply(&mut out, report.alignment.as_ref());

    if let Some(c) = state.selected.and_then(|i| report.clusters.get(i)) {
        fill_selected_details(&mut out, report, c, old);
    }
    out
}

fn fill_selected_details(
    out: &mut ClustersData,
    report: &ClusteringReport,
    c: &ClusterProposal,
    old: &ClustersData,
) {
    out.selected_id = c.id.as_str().into();
    out.selected_label = c.label.as_str().into();
    out.selected_cohesion = format!(
        "Cohesion {:.0}% · {} internal · {} cut edge(s)",
        c.cohesion_ratio * 100.0,
        c.internal_static_edges,
        c.cut_edges.len()
    )
    .into();
    let esim = &c.extraction_sim;
    out.can_simulate_boundary = !esim.ops.is_empty();
    out.selected_sim_summary = format!(
        "Boundary: {} cut(s) · ACD {:.2} → {:.2} · SCCs {} → {}",
        esim.ops.len(),
        esim.delta.acd_before,
        esim.delta.acd_after,
        esim.delta.scc_count_before,
        esim.delta.scc_count_after
    )
    .into();
    out.can_simulate_rehome = !c.rehome_sim.ops.is_empty();
    out.rehome_summary = match (&c.rehome_sim.target_parent, c.rehome_sim.ops.len()) {
        (Some(parent), n) if n > 0 => format!("Re-home: {n} move(s) → {parent}").into(),
        _ => c.rehome_sim.note.as_deref().unwrap_or("").into(),
    };
    out.members = sync_rows(
        &old.members,
        c.members
            .iter()
            .map(|m| ClusterMemberItem { name: m.into() }),
    );
    out.cut_edges = sync_rows(&old.cut_edges, cut_items(c));
    out.tables = sync_rows(&old.tables, table_items(report, c));
    out.owners = sync_rows(&old.owners, owner_items(c));
    out.alignment_summary = format!(
        "{} · {} team(s) · {} owned / {} unowned files",
        alignment_name(c.ownership.alignment),
        c.ownership.team_count,
        c.ownership.owned_files,
        c.ownership.unowned_files
    )
    .into();
}

fn signal_pills(report: &ClusteringReport) -> Vec<SignalPill> {
    report
        .signals
        .iter()
        .map(|s| SignalPill {
            label: match s.signal {
                SignalKind::StaticDep => "Static",
                SignalKind::CoChange => "Git",
                SignalKind::SharedTables => "Tables",
                SignalKind::Ownership => "CODEOWNERS",
            }
            .into(),
            status: availability_name(s.status).into(),
            weight: format!("{:.0}%", s.effective_weight * 100.0).into(),
            active: matches!(
                s.status,
                SignalAvailability::Available | SignalAvailability::Partial
            ),
        })
        .collect()
}

fn cluster_rows(report: &ClusteringReport) -> Vec<ClusterRow> {
    report
        .clusters
        .iter()
        .map(|c| ClusterRow {
            id: c.id.as_str().into(),
            label: c.label.as_str().into(),
            members: c.member_count as i32,
            cohesion: format!("{:.0}%", c.cohesion_ratio * 100.0).into(),
            cuts: c.cut_edges.len() as i32,
            shared_tables: c.shared_tables.len() as i32,
            alignment: alignment_name(c.ownership.alignment).into(),
        })
        .collect()
}

fn cut_items(c: &ClusterProposal) -> Vec<ClusterCutItem> {
    c.cut_edges
        .iter()
        .take(12)
        .map(|e| {
            let bound = if e.count_is_lower_bound { "+" } else { "" };
            ClusterCutItem {
                from: e.from.as_str().into(),
                to: e.to.as_str().into(),
                refs: format!("{}{} refs", e.ref_count, bound).into(),
                other: e.other_cluster.as_deref().unwrap_or("unassigned").into(),
            }
        })
        .collect()
}

fn table_items(report: &ClusteringReport, c: &ClusterProposal) -> Vec<ClusterTableItem> {
    let mut items = Vec::new();
    for st in &report.shared_tables {
        if !st.clusters.iter().any(|cid| cid == &c.id) {
            continue;
        }
        let label = match &st.schema {
            Some(s) => format!("{s}.{}", st.table),
            None => st.table.clone(),
        };
        let severity = match st.severity {
            SharedTableSeverity::High => "high",
            SharedTableSeverity::Medium => "medium",
        };
        items.push(ClusterTableItem {
            label: label.into(),
            mode: "shared".into(),
            shared: true,
            severity: severity.into(),
            warning: st.warning.as_str().into(),
        });
    }
    for own in &c.owned_tables {
        let label = match &own.schema {
            Some(s) => format!("{s}.{}", own.table),
            None => own.table.clone(),
        };
        let mode = match own.mode {
            TableTouchKind::Write => "write",
            TableTouchKind::Read => "read",
            TableTouchKind::Declaration => "decl",
        };
        items.push(ClusterTableItem {
            label: label.into(),
            mode: mode.into(),
            shared: false,
            severity: "".into(),
            warning: "".into(),
        });
    }
    items
}

fn owner_items(c: &ClusterProposal) -> Vec<ClusterOwnerItem> {
    c.ownership
        .owners
        .iter()
        .map(|o| ClusterOwnerItem {
            owner: o.owner.as_str().into(),
            files: o.files as i32,
            share: format!("{:.0}%", o.share * 100.0).into(),
        })
        .collect()
}

fn format_conway_summary(report: &ClusteringReport) -> String {
    let cs = &report.conway_summary;
    format!(
        "Conway ({}): {} aligned · {} shared · {} fragmented · {} unknown",
        availability_name(cs.status),
        cs.aligned_clusters,
        cs.shared_clusters,
        cs.fragmented_clusters,
        cs.unknown_clusters
    )
}

fn availability_name(status: SignalAvailability) -> &'static str {
    match status {
        SignalAvailability::Available => "available",
        SignalAvailability::Partial => "partial",
        SignalAvailability::Unavailable => "unavailable",
        SignalAvailability::Disabled => "disabled",
    }
}

fn alignment_name(alignment: ConwayAlignment) -> &'static str {
    match alignment {
        ConwayAlignment::Aligned => "aligned",
        ConwayAlignment::Shared => "shared",
        ConwayAlignment::Fragmented => "fragmented",
        ConwayAlignment::Unknown => "unknown",
    }
}
