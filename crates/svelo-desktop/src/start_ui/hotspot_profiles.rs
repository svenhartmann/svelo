//! Correlated 5D Hotspot Profiles view-model for Start and Review Insights
//! (ADR 0035, R5). Reuses the loaded run's graph, `ReviewSources`, and
//! optional cached `CallAnalysis` without spawning compilers on its own.

use std::collections::BTreeMap;
use std::path::Path;

use svelo_engine::analysis::{compute_metrics, find_sccs};
use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    CallAnalysis, Config, Cut, GitStatus, Graph, HotspotArchetype, HotspotProfile,
    HotspotProfilesReport, HotspotSeverity, NodeId, NodeKind, ReviewSources, aggregate,
};
use svelo_engine::{KnowledgeReport, SourceNames};

use crate::format::Locale;
use crate::model_sync::sync_rows;
use crate::tab_support::{Texts, model};
use crate::ui::{HotspotProfileItem, HotspotProfilesData, StartGlance};

/// Default rows shown before a truncation note.
pub const HOTSPOT_PAGE: usize = 20;

/// Cached 5D hotspot profiles and node-name → project-relative file path map.
#[derive(Debug, Clone, Default)]
pub struct HotspotProfilesState {
    pub report: Option<HotspotProfilesReport>,
    pub file_paths: BTreeMap<String, String>,
}

impl HotspotProfilesState {
    #[cfg(test)]
    pub fn new(report: HotspotProfilesReport, file_paths: BTreeMap<String, String>) -> Self {
        Self {
            report: Some(report),
            file_paths,
        }
    }

    /// Assemble 5D hotspot profiles from already-loaded analysis inputs.
    pub fn compute(
        root: &Path,
        graph: &Graph,
        source_names: &SourceNames,
        config: &Config,
        sources: &ReviewSources,
        calls: Option<&CallAnalysis>,
    ) -> Self {
        let knowledge = if sources.git.status == GitStatus::Available {
            svelo_engine::knowledge_metrics(root, config, (graph, source_names))
                .unwrap_or_else(|_| empty_knowledge(&config.review.git_since))
        } else {
            empty_knowledge(&config.review.git_since)
        };
        let file_view = aggregate(graph, &Cut::at_depth(graph, usize::MAX));
        let file_sccs = find_sccs(&file_view);
        let metrics = compute_metrics(&file_view, &file_sccs);
        let code = calls.map(svelo_engine::code_metrics);
        let thresholds = config.review.hotspot_thresholds.clone().unwrap_or_default();
        let report = svelo_engine::analyze_hotspot_profiles_with_graph(
            graph,
            sources,
            &knowledge,
            &metrics,
            code.as_ref(),
            &thresholds,
        );
        Self {
            report: Some(report),
            file_paths: collect_file_paths(graph, sources),
        }
    }

    pub fn model(&self, texts: &Texts, limit: usize) -> HotspotProfilesData {
        match &self.report {
            Some(report) => build_model(report, &self.file_paths, texts, limit),
            None => HotspotProfilesData::default(),
        }
    }
}

/// Fill the Start tab's `StartGlance.hotspots` preserving Slint model identity.
pub fn fill(gl: &mut StartGlance, old: &StartGlance, state: &HotspotProfilesState, texts: &Texts) {
    let Some(report) = &state.report else {
        gl.hotspots = HotspotProfilesData::default();
        return;
    };
    let rows = map_rows(report, &state.file_paths, texts, HOTSPOT_PAGE);
    let limits = report
        .limitations
        .iter()
        .map(|l| one_line(l).as_ref().into());
    gl.hotspots = HotspotProfilesData {
        ready: true,
        total: report.profiles.len() as i32,
        items: sync_rows(&old.hotspots.items, rows),
        more: report.profiles.len().saturating_sub(HOTSPOT_PAGE) as i32,
        unmeasured: report.unmeasured_dimensions.join(", ").into(),
        limitations: sync_rows(&old.hotspots.limitations, limits),
    };
}

/// Convert a [`HotspotProfilesReport`] into Slint [`HotspotProfilesData`].
pub fn build_model(
    report: &HotspotProfilesReport,
    file_paths: &BTreeMap<String, String>,
    texts: &Texts,
    limit: usize,
) -> HotspotProfilesData {
    let rows = map_rows(report, file_paths, texts, limit);
    let limits = report
        .limitations
        .iter()
        .map(|l| one_line(l).as_ref().into());
    HotspotProfilesData {
        ready: true,
        total: report.profiles.len() as i32,
        items: model(rows),
        more: report.profiles.len().saturating_sub(limit) as i32,
        unmeasured: report.unmeasured_dimensions.join(", ").into(),
        limitations: model(limits),
    }
}

fn map_rows(
    report: &HotspotProfilesReport,
    file_paths: &BTreeMap<String, String>,
    texts: &Texts,
    limit: usize,
) -> Vec<HotspotProfileItem> {
    let locale = texts.locale();
    let missing = texts.t("Not measured");
    report
        .profiles
        .iter()
        .take(limit)
        .map(|p| map_item(p, file_paths, locale, missing))
        .collect()
}

fn map_item(
    p: &HotspotProfile,
    file_paths: &BTreeMap<String, String>,
    locale: Locale,
    missing: &str,
) -> HotspotProfileItem {
    let (severity, severity_label) = severity_meta(p.severity);
    let file = file_paths
        .get(&p.node)
        .cloned()
        .unwrap_or_else(|| p.node.clone());
    let reason = p
        .reasons
        .iter()
        .map(|r| one_line(r).into_owned())
        .collect::<Vec<_>>()
        .join(" · ");
    let opt_count =
        |v: Option<u64>| v.map_or_else(|| missing.to_string(), |n| locale.count(n as usize));
    let complexity = p
        .dimensions
        .complexity
        .map_or_else(|| missing.to_string(), |v| locale.dec(v, 1));
    HotspotProfileItem {
        node: one_line(&p.node).as_ref().into(),
        file: file.into(),
        score: locale.dec(p.score, 1).into(),
        severity,
        severity_label: severity_label.into(),
        bus_factor_risk: p.archetypes.contains(&HotspotArchetype::BusFactorRisk),
        chronic_hotspot: p.archetypes.contains(&HotspotArchetype::ChronicHotspot),
        unstable_module: p.archetypes.contains(&HotspotArchetype::UnstableModule),
        complexity: complexity.into(),
        lines: opt_count(p.dimensions.lines).into(),
        churn: opt_count(p.dimensions.churn).into(),
        bus_factor: opt_count(p.dimensions.bus_factor_50.map(u64::from)).into(),
        active_days: opt_count(p.dimensions.active_days.map(u64::from)).into(),
        reason: reason.into(),
    }
}

fn severity_meta(severity: HotspotSeverity) -> (i32, &'static str) {
    match severity {
        HotspotSeverity::Critical => (0, "CRITICAL"),
        HotspotSeverity::High => (1, "HIGH"),
        HotspotSeverity::Medium => (2, "MEDIUM"),
        HotspotSeverity::Low => (3, "LOW"),
    }
}

fn collect_file_paths(graph: &Graph, sources: &ReviewSources) -> BTreeMap<String, String> {
    let names: BTreeMap<NodeId, &str> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::File)
        .map(|n| (n.id, n.name.as_str()))
        .collect();
    let mut out = BTreeMap::new();
    for ev in &sources.files {
        if let (Some(&name), Some(path)) = (names.get(&ev.node_id), ev.path.as_deref()) {
            out.insert(name.to_owned(), path.to_owned());
        }
    }
    out
}

fn empty_knowledge(since: &str) -> KnowledgeReport {
    KnowledgeReport {
        definition: String::new(),
        status: "unavailable".into(),
        since: since.to_string(),
        commits: 0,
        files: Vec::new(),
        packages: Vec::new(),
        diagnostics: Vec::new(),
    }
}
