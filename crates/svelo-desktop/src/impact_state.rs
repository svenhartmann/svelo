//! UI-free state and projection helpers for the on-demand Cross-Layer Impact
//! Inspector (`impact_ui.rs`, `ui/impact_view.slint`, ADR 0028).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use svelo_engine::core::{
    DEFAULT_IMPACT_DEPTH, ImpactDirection, ImpactEdge, ImpactLayer, ImpactNode,
    ImpactQueryDirection, ImpactReport, ImpactTarget, MAX_EXPLICIT_TARGETS, MAX_IMPACT_DEPTH,
    SveloError,
};
use svelo_engine::impact::{ImpactOptions, analyze_impact, analyze_impact_set_file};

/// Request snapshot passed to the background worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactRequest {
    pub query: String,
    pub direction: ImpactQueryDirection,
    pub max_depth: usize,
    pub layers: Vec<ImpactLayer>,
}

/// One node row shown inside a collapsible layer section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRow {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub project: String,
    pub depth: usize,
    pub direction: ImpactDirection,
    pub provenance: String,
    pub file: String,
    pub line: u32,
}

/// One of the 7 ordered architectural layer sections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerSection {
    pub layer: ImpactLayer,
    pub layer_index: usize,
    pub count: usize,
    pub collapsed: bool,
    pub nodes: Vec<NodeRow>,
}

/// One visible evidence gap or truncated branch row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapRow {
    pub kind: String,
    pub message: String,
    pub file: String,
    pub line: u32,
    pub truncated: bool,
}

/// Per-document state of the on-demand Impact Inspector.
pub struct ImpactState {
    pub query: String,
    pub direction: ImpactQueryDirection,
    pub max_depth: usize,
    pub layers: BTreeSet<ImpactLayer>,
    pub collapsed: BTreeSet<ImpactLayer>,
    pub gaps_open: bool,
    pub report: Option<ImpactReport>,
    pub error: String,
    pub candidates: Vec<String>,
    pub problem: String,
}

impl Default for ImpactState {
    fn default() -> Self {
        Self {
            query: String::new(),
            direction: ImpactQueryDirection::Downstream,
            max_depth: DEFAULT_IMPACT_DEPTH,
            layers: BTreeSet::new(),
            collapsed: BTreeSet::new(),
            gaps_open: true,
            report: None,
            error: String::new(),
            candidates: Vec::new(),
            problem: String::new(),
        }
    }
}

impl ImpactState {
    pub fn request(&self) -> ImpactRequest {
        ImpactRequest {
            query: self.query.clone(),
            direction: self.direction,
            max_depth: self.max_depth.clamp(1, MAX_IMPACT_DEPTH),
            layers: self.layers.iter().copied().collect(),
        }
    }

    pub fn toggle_layer(&mut self, layer: ImpactLayer) {
        if !self.layers.remove(&layer) {
            self.layers.insert(layer);
        }
    }

    pub fn toggle_section(&mut self, layer: ImpactLayer) {
        if !self.collapsed.remove(&layer) {
            self.collapsed.insert(layer);
        }
    }

    pub fn apply_outcome(&mut self, outcome: Result<ImpactReport, String>) {
        self.problem.clear();
        match outcome {
            Ok(report) => {
                self.report = Some(report);
                self.error.clear();
                self.candidates.clear();
            }
            Err(message) => {
                self.candidates = extract_candidates(&message);
                self.error = message;
            }
        }
    }
}

/// Canonical selector for a tree node from Graph/File views.
pub fn target_for_tree_node(name: &str, is_file: bool) -> String {
    if is_file {
        format!("file:{name}")
    } else {
        name.to_string()
    }
}

/// Parses comma- or newline-separated target inputs strictly via [`ImpactTarget::parse`].
pub fn parse_targets(raw: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for piece in raw.split([',', '\n']) {
        let trimmed = piece.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = ImpactTarget::parse(trimmed).map_err(|e| e.to_string())?;
        out.push(parsed.canonical_id());
    }
    if out.is_empty() {
        return Err(
            "Enter at least one impact target (e.g. table:orders, file:src/app.ts).".into(),
        );
    }
    if out.len() > MAX_EXPLICIT_TARGETS {
        return Err(format!(
            "At most {MAX_EXPLICIT_TARGETS} targets may be analyzed at once."
        ));
    }
    Ok(out)
}

/// Runs single-project or project-set impact analysis on a worker thread.
pub fn run_impact(
    root: &Path,
    set_file: Option<&Path>,
    req: &ImpactRequest,
) -> Result<ImpactReport, String> {
    let targets = parse_targets(&req.query)?;
    let options = ImpactOptions {
        targets,
        base: None,
        direction: req.direction,
        max_depth: req.max_depth.clamp(1, MAX_IMPACT_DEPTH),
        layers: req.layers.clone(),
        ..Default::default()
    };
    let result: Result<ImpactReport, SveloError> = match set_file {
        Some(set) => analyze_impact_set_file(set, &options),
        None => analyze_impact(root, &options),
    };
    result.map_err(|e| e.to_string())
}

/// Extracts clickable canonical candidate IDs from an ambiguous-target error.
pub fn extract_candidates(error: &str) -> Vec<String> {
    let Some((_, tail)) = error.split_once(" candidates: ") else {
        return Vec::new();
    };
    tail.split(", ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Builds the 7 ordered layer sections for the UI from `report`.
pub fn build_sections(
    report: &ImpactReport,
    collapsed: &BTreeSet<ImpactLayer>,
) -> Vec<LayerSection> {
    let edge_notes = edge_summaries(&report.edges);
    let mut by_layer: BTreeMap<ImpactLayer, Vec<NodeRow>> = BTreeMap::new();
    for node in &report.nodes {
        by_layer
            .entry(node.layer)
            .or_default()
            .push(node_row(node, edge_notes.get(node.id.as_str())));
    }
    ImpactLayer::ALL
        .iter()
        .enumerate()
        .filter_map(|(idx, &layer)| {
            let nodes = by_layer.remove(&layer)?;
            let count = nodes.len();
            let is_collapsed = collapsed.contains(&layer);
            Some(LayerSection {
                layer,
                layer_index: idx,
                count,
                collapsed: is_collapsed,
                nodes: if is_collapsed { Vec::new() } else { nodes },
            })
        })
        .collect()
}

/// Builds display rows for all explicit gaps and truncated branches.
pub fn build_gaps(report: &ImpactReport) -> Vec<GapRow> {
    report
        .gaps
        .iter()
        .map(|g| GapRow {
            kind: serde_enum(&g.kind),
            message: g.message.clone(),
            file: g.file.clone().unwrap_or_default(),
            line: g.line.unwrap_or(0),
            truncated: g.kind.is_truncated_branch(),
        })
        .collect()
}

/// Converts a Slint ComboBox index (`0..=2`) to [`ImpactQueryDirection`].
pub fn direction_from_index(idx: i32) -> ImpactQueryDirection {
    match idx {
        1 => ImpactQueryDirection::Upstream,
        2 => ImpactQueryDirection::Both,
        _ => ImpactQueryDirection::Downstream,
    }
}

/// Converts [`ImpactQueryDirection`] to a Slint ComboBox index (`0..=2`).
pub fn direction_to_index(dir: ImpactQueryDirection) -> i32 {
    match dir {
        ImpactQueryDirection::Downstream => 0,
        ImpactQueryDirection::Upstream => 1,
        ImpactQueryDirection::Both => 2,
    }
}

fn edge_summaries(edges: &[ImpactEdge]) -> BTreeMap<&str, BTreeSet<String>> {
    let mut map: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for e in edges {
        let tag = format!(
            "{} [{}]",
            serde_enum(&e.relation),
            serde_enum(&e.provenance)
        );
        map.entry(e.to.as_str()).or_default().insert(tag.clone());
        map.entry(e.from.as_str()).or_default().insert(tag);
    }
    map
}

fn node_row(node: &ImpactNode, tags: Option<&BTreeSet<String>>) -> NodeRow {
    let provenance = tags
        .map(|set| set.iter().take(3).cloned().collect::<Vec<_>>().join(" · "))
        .unwrap_or_default();
    NodeRow {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: serde_enum(&node.kind),
        project: node.project.clone().unwrap_or_default(),
        depth: node.depth,
        direction: node.direction,
        provenance,
        file: node.file.clone().unwrap_or_default(),
        line: node.line.unwrap_or(0),
    }
}

fn serde_enum<T: serde::Serialize>(val: &T) -> String {
    serde_json::to_value(val)
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use svelo_engine::core::CanonicalPath;

    fn repo_path(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(rel)
            .canonical()
            .expect(rel)
    }

    #[test]
    fn extracts_disambiguation_candidates_and_handles_plain_errors() {
        let err =
            "ambiguous impact target `orders` matches 2 candidates: table:orders, service:orders";
        assert_eq!(
            extract_candidates(err),
            vec!["table:orders".to_string(), "service:orders".to_string()]
        );
        assert!(extract_candidates("unresolved impact target `foo`").is_empty());
    }

    #[test]
    fn parses_multiple_targets_and_rejects_empty_or_invalid() {
        assert!(parse_targets("  , \n ").is_err());
        assert!(parse_targets("file:../escape.rs").is_err());
        assert_eq!(
            parse_targets("table:Orders, file:src/app.ts").unwrap(),
            vec!["table:orders", "file:src/app.ts"]
        );
    }

    #[test]
    fn runs_on_service_shop_and_groups_sections_with_gaps() {
        let root = repo_path("examples/service-shop");
        let req = ImpactRequest {
            query: "endpoint:POST /checkout".into(),
            direction: ImpactQueryDirection::Downstream,
            max_depth: 4,
            layers: Vec::new(),
        };
        let report = run_impact(&root, None, &req).expect("service-shop impact");
        assert!(!report.coverage.complete, "gaps stay honest");
        assert!(report.nodes.len() >= 5);

        let mut state = ImpactState::default();
        state.apply_outcome(Ok(report.clone()));
        let sections = build_sections(&report, &state.collapsed);
        assert!(sections.len() >= 2);
        // Sections follow canonical ImpactLayer::ALL ordering.
        assert!(sections.windows(2).all(|w| w[0].layer < w[1].layer));

        let first_layer = sections[0].layer;
        state.toggle_section(first_layer);
        let collapsed = build_sections(&report, &state.collapsed);
        assert!(collapsed[0].collapsed && collapsed[0].nodes.is_empty());

        let gaps = build_gaps(&report);
        assert!(!gaps.is_empty());
    }

    #[test]
    fn runs_on_project_set_fixture() {
        let set_file = repo_path("fixtures/cross-layer-impact/07/shop.svelo-set.toml");
        let root = repo_path("fixtures/cross-layer-impact/07/orders-repo");
        let req = ImpactRequest {
            query: "table:orders".into(),
            direction: ImpactQueryDirection::Downstream,
            max_depth: 4,
            layers: Vec::new(),
        };
        let report = run_impact(&root, Some(&set_file), &req).expect("set impact");
        assert_eq!(report.projects.len(), 2);
        assert!(report.nodes.iter().any(|n| n.project.is_some()));
    }
}
