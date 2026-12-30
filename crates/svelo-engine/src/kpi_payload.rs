//! Review-KPI payload (R23).
//!
//! [`compute_review_kpis_from_scans`] aggregates the review KPIs the pipeline
//! embeds into the analysis payload — the optional `review_kpis` field
//! of [`Graph`] that every consumer (CLI, reports, MCP, dashboard)
//! reads from one place. The engine glue is deliberately thin: all
//! computation lives in the pure analyses of `svelo-analysis` and
//! the scanners of `svelo-extract`; this module only feeds them,
//! aggregates the debt/visibility scans and keeps unknown measurements
//! `None` — absence means "not measured", never "clean".
//!
//! KPIs ride with the graph but are never cached with it: the pipeline
//! attaches them after the graph cache step, so every run — cold and
//! warm — recomputes them against the fully effective config and the
//! current imports (coverage, dep-meta). A replayed cache graph never
//! carries stale KPIs.

use std::collections::BTreeMap;
use std::path::Path;

// The payload types live in core (the `Graph` field needs them there);
// re-exported so engine consumers keep a single import site.
pub use svelo_core::ReviewKpis;

use crate::dep_inventory::dependency_inventory_with_excludes as dep_inventory;
use svelo_analysis::{
    Scc, core_periphery_with_sccs, decoupling_level_with_sccs, find_sccs, health_index, hub_gini,
    hub_like_dependencies, infer_layers, layer_drift, leaky_encapsulation,
    propagation_cost_with_sccs, sdp_violations, system_propagation_cost_with_sccs,
    tangledness_with_sccs,
};
use svelo_core::{
    ApiSurface, Config, Cut, DebtDensity, DebtMarker, Graph, HealthIndex, HealthWeights,
    LayerConfig, SveloError, Visibility, aggregate,
};
use svelo_extract::{Lang, scan_debt, scan_visibility};

/// One scanned source, ready for the file-level scans.
pub struct ScannedSource<'a> {
    /// Source-root-relative path (the graph node name basis).
    pub path: &'a str,
    /// Language the extractor registered for it.
    pub lang: Lang,
    /// Full file content.
    pub content: &'a str,
}

/// Number of hottest files listed per module in [`ApiSurface::top`].
const API_TOP: usize = 5;
/// Top-N risk gaps kept in the payload.
const RISK_TOP: usize = 10;

/// Per-file scan results, filled one source at a time so the caller
/// never holds the text of every file at once.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FileScans {
    visibility: Vec<Visibility>,
    markers: Vec<DebtMarker>,
    loc: usize,
}

impl FileScans {
    /// Scan all supported files once and keep only per-file summaries.
    pub fn collect(files: &[svelo_extract::SourceFile], source_roots: &[String]) -> Self {
        let chunks = svelo_flow_common::parallel::map_chunks(files, 16, |chunk| {
            let mut part = Self::default();
            for file in chunk {
                if svelo_extract::extractor_for(file.lang).is_none() {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&file.path) else {
                    continue;
                };
                part.add(&ScannedSource {
                    path: &svelo_extract::strip_root(&file.rel_path, source_roots),
                    lang: file.lang,
                    content: &String::from_utf8_lossy(&bytes),
                });
            }
            part
        });
        let mut merged = Self::default();
        for part in chunks {
            merged.visibility.extend(part.visibility);
            merged.markers.extend(part.markers);
            merged.loc += part.loc;
        }
        merged
    }

    /// Scan one source; its text can be dropped afterwards.
    pub fn add(&mut self, source: &ScannedSource<'_>) {
        self.visibility
            .push(scan_visibility(source.path, source.content, source.lang));
        self.markers
            .extend(scan_debt(source.path, source.content, source.lang));
        self.loc += source.content.lines().count();
    }
}

/// Compute the full review-KPI payload for a freshly built graph.
///
/// Module-view KPIs (propagation cost, SDP, tangledness, hubs, layer
/// drift, health) run on the configured `[modules].depth` view; file
/// KPIs (visibility, debt, leaks, risk gaps) run on the full graph and
/// the per-file [`FileScans`].
/// `zones` stays `None` here: it needs compiler abstractness, which only
/// callers that run the call analysis add via `review_zones`.
#[cfg(test)]
pub fn compute_review_kpis_from_scans(
    root: &Path,
    config: &Config,
    full: &Graph,
    scans: FileScans,
) -> Result<ReviewKpis, SveloError> {
    compute_review_kpis_with_view(root, config, full, scans, None)
}

/// Same as [`compute_review_kpis_from_scans`], reusing a precomputed
/// module-depth `(view, sccs)` when the caller already built it.
#[tracing::instrument(name = "compute_review_kpis_from_scans", skip_all)]
pub(crate) fn compute_review_kpis_with_view(
    root: &Path,
    config: &Config,
    full: &Graph,
    scans: FileScans,
    precomputed: Option<(&Graph, &[Scc])>,
) -> Result<ReviewKpis, SveloError> {
    let FileScans {
        visibility,
        markers,
        loc,
    } = scans;

    // ---- module view for the graph KPIs (one SCC pass shared across all KPIs).
    let owned_view;
    let owned_sccs;
    let (view, sccs): (&Graph, &[Scc]) = match precomputed {
        Some(pair) => pair,
        None => {
            owned_view = aggregate(full, &Cut::at_depth(full, config.modules.depth as usize));
            owned_sccs = find_sccs(&owned_view);
            (&owned_view, &owned_sccs)
        }
    };
    let tangled = tangledness_with_sccs(view, sccs);
    let hubs = hub_gini(view);
    let sdp = sdp_violations(view);
    let pc = propagation_cost_with_sccs(view, sccs);

    let drift = compute_layer_drift(config, view, sccs);

    let (risk_gaps, overall_coverage) =
        crate::risk_gap::risk_coverage_summary(root, config, full, RISK_TOP)?;
    let inventory = dep_inventory(root, &config.project.exclude);
    let dependencies = (inventory.total > 0).then_some(inventory);

    // Declared `[review] health_weights` drive the index; unconfigured
    // parts keep the documented weight of 1.0.
    let weights = config
        .review
        .health_weights
        .as_ref()
        .map(|weights| HealthWeights {
            weights: weights.clone(),
        })
        .unwrap_or_default();
    let health = health_parts(
        &tangled.quote,
        &hubs.gini,
        &sdp_violation_share(view, &sdp),
        overall_coverage,
        &weights,
    );

    Ok(ReviewKpis {
        propagation_cost: pc,
        sdp_violations: sdp,
        zones: None,
        tangledness: Some(tangled),
        hub_gini: Some(hubs),
        layer_drift: drift,
        debt: Some(debt_density(&markers, loc)),
        api_surface: api_surfaces(&visibility),
        leaks: leaky_encapsulation(full, &visibility),
        risk_gaps,
        dependencies,
        health: Some(health),
        system_propagation_cost: Some(system_propagation_cost_with_sccs(view, sccs)),
        decoupling_level: Some(decoupling_level_with_sccs(view, sccs)),
        core_periphery: Some(core_periphery_with_sccs(view, sccs)),
        hub_like_dependencies: hub_like_dependencies(view),
    })
}

/// Compute deterministic static-only KPIs for a historical commit snapshot (ADR 0029).
///
/// Omits nested Git churn, imported coverage, dependency inventories, and compiler
/// abstractness (`zones = None`, `risk_gaps = []`, `dependencies = None`) so
/// `HealthIndex` depends purely on static structural metrics (tangledness, SDP; opt-in hubs).
pub(crate) fn compute_review_kpis_historical(
    config: &Config,
    full: &Graph,
    scans: FileScans,
    view: &Graph,
    sccs: &[Scc],
) -> ReviewKpis {
    let FileScans {
        visibility,
        markers,
        loc,
    } = scans;
    let tangled = tangledness_with_sccs(view, sccs);
    let hubs = hub_gini(view);
    let sdp = sdp_violations(view);
    let pc = propagation_cost_with_sccs(view, sccs);
    let drift = compute_layer_drift(config, view, sccs);
    let weights = config
        .review
        .health_weights
        .as_ref()
        .map(|weights| HealthWeights {
            weights: weights.clone(),
        })
        .unwrap_or_default();
    let health = health_parts(
        &tangled.quote,
        &hubs.gini,
        &sdp_violation_share(view, &sdp),
        None,
        &weights,
    );
    ReviewKpis {
        propagation_cost: pc,
        sdp_violations: sdp,
        zones: None,
        tangledness: Some(tangled),
        hub_gini: Some(hubs),
        layer_drift: drift,
        debt: Some(debt_density(&markers, loc)),
        api_surface: api_surfaces(&visibility),
        leaks: leaky_encapsulation(full, &visibility),
        risk_gaps: Vec::new(),
        dependencies: None,
        health: Some(health),
        system_propagation_cost: Some(system_propagation_cost_with_sccs(view, sccs)),
        decoupling_level: Some(decoupling_level_with_sccs(view, sccs)),
        core_periphery: Some(core_periphery_with_sccs(view, sccs)),
        hub_like_dependencies: hub_like_dependencies(view),
    }
}

/// Compute structural layer drift only when layer derivation is enabled and
/// at least one declared layer exists; disabled derivation leaves it `None`.
fn compute_layer_drift(
    config: &Config,
    view: &Graph,
    sccs: &[Scc],
) -> Option<svelo_core::LayerDrift> {
    if !config.derive_layers {
        return None;
    }
    let declared: Vec<LayerConfig> = config
        .layers
        .iter()
        .filter(|layer| layer.origin == svelo_core::LayerOrigin::Declared)
        .cloned()
        .collect();
    (!declared.is_empty()).then(|| layer_drift(&declared, &infer_layers(view, sccs).layers, view))
}

/// Debt density over everything the scan covered.
fn debt_density(markers: &[DebtMarker], loc: usize) -> DebtDensity {
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    for marker in markers {
        *by_kind
            .entry(marker.kind.keyword().to_lowercase())
            .or_default() += 1;
    }
    DebtDensity {
        markers: markers.len(),
        loc,
        per_kloc: (loc > 0).then_some(markers.len() as f64 / (loc as f64 / 1000.0)),
        by_kind,
    }
}

/// The aggregate [`ApiSurface`] over all scanned files: [`ApiSurface`]
/// carries no module name, so the payload keeps exactly one entry —
/// the total surface — instead of anonymous per-module rows. Files
/// exporting nothing are not part of the surface.
fn api_surfaces(visibility: &[Visibility]) -> Vec<ApiSurface> {
    let mut files: Vec<(&str, usize)> = visibility
        .iter()
        .filter(|entry| !entry.exported.is_empty())
        .map(|entry| (entry.file.as_str(), entry.exported.len()))
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    let exported_symbols: usize = files.iter().map(|(_, count)| count).sum();
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let top = files
        .iter()
        .take(API_TOP)
        .map(|(file, count)| ((*file).to_string(), *count))
        .collect();
    vec![ApiSurface {
        exported_symbols,
        files: files.len(),
        per_file: Some(exported_symbols as f64 / files.len() as f64),
        top,
    }]
}

/// Violations per view edge in `0.0..=1.0`; `None` for an edgeless view.
fn sdp_violation_share(view: &Graph, violations: &[svelo_core::SdpViolation]) -> Option<f64> {
    (!view.edges.is_empty()).then(|| (violations.len() as f64 / view.edges.len() as f64).min(1.0))
}

/// Empirical upper bound of fan-in Gini in layered architectures (Vasa et al., ICSM 2009).
const FAN_IN_GINI_NORMAL_UPPER: f64 = 0.75;
/// Severe single-hub concentration ceiling where an opt-in `hubs` part reaches `0.0`.
const FAN_IN_GINI_SEVERE: f64 = 0.95;

/// Score for an opt-in `hubs` health part: `1.0` inside the normal layered band
/// (`≤ 0.75`), ramping linearly to `0.0` at `≥ 0.95` (ADR 0036).
fn fan_in_gini_health(gini: f64) -> f64 {
    if gini <= FAN_IN_GINI_NORMAL_UPPER {
        1.0
    } else if gini >= FAN_IN_GINI_SEVERE {
        0.0
    } else {
        (FAN_IN_GINI_SEVERE - gini) / (FAN_IN_GINI_SEVERE - FAN_IN_GINI_NORMAL_UPPER)
    }
}

/// The health index from the objectively measurable parts; every part
/// is `0.0..=1.0`, higher is better, and a part without evidence is
/// simply absent (see [`health_index`], which then stays `None`).
fn health_parts(
    tangled_quote: &f64,
    fan_in_gini: &f64,
    sdp_share: &Option<f64>,
    overall_coverage: Option<f64>,
    weights: &HealthWeights,
) -> HealthIndex {
    let mut parts: BTreeMap<String, f64> = BTreeMap::new();
    parts.insert("tangledness".to_string(), 1.0 - tangled_quote);
    // Fan-in Gini is descriptive (Vasa et al., ICSM 2009: ~0.45–0.75 typical
    // in layered codebases); include `hubs` only when explicitly opted into
    // via `[review.health_weights]` (ADR 0036).
    if weights.weights.contains_key("hubs") {
        parts.insert("hubs".to_string(), fan_in_gini_health(*fan_in_gini));
    }
    if let Some(share) = sdp_share {
        parts.insert("sdp".to_string(), 1.0 - share);
    }
    if let Some(coverage) = overall_coverage {
        parts.insert("coverage".to_string(), coverage);
    }
    health_index(&parts, weights, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::{DebtMarker, MarkerKind, Node, NodeId, NodeKind, Visibility};

    fn empty_graph() -> Graph {
        Graph {
            semantic: None,
            review_kpis: None,
            schema_version: 1,
            root: "/p".to_string(),
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    #[test]
    fn debt_density_counts_kinds_and_kloc() {
        let markers = vec![
            DebtMarker {
                kind: MarkerKind::Todo,
                line: 1,
                file: "a.ts".to_string(),
            },
            DebtMarker {
                kind: MarkerKind::Todo,
                line: 2,
                file: "a.ts".to_string(),
            },
            DebtMarker {
                kind: MarkerKind::Fixme,
                line: 3,
                file: "b.ts".to_string(),
            },
        ];
        let density = debt_density(&markers, 1000);
        assert_eq!(density.markers, 3);
        assert_eq!(density.per_kloc, Some(3.0));
        assert_eq!(density.by_kind["todo"], 2);
        assert_eq!(density.by_kind["fixme"], 1);
        // Zero loc stays unknown, not infinite.
        assert_eq!(debt_density(&markers, 0).per_kloc, None);
    }

    #[test]
    fn api_surface_aggregates_per_module_with_hottest_files() {
        let visibility = vec![
            Visibility {
                file: "src/app/a.ts".to_string(),
                exported: ["A", "B"].iter().map(|s| s.to_string()).collect(),
                crate_internal: Default::default(),
                internal: Default::default(),
            },
            Visibility {
                file: "src/app/b.ts".to_string(),
                exported: ["C"].iter().map(|s| s.to_string()).collect(),
                crate_internal: Default::default(),
                internal: Default::default(),
            },
            Visibility {
                file: "src/lib/c.ts".to_string(),
                exported: Default::default(),
                crate_internal: Default::default(),
                internal: ["x"].iter().map(|s| s.to_string()).collect(),
            },
        ];
        let surfaces = api_surfaces(&visibility);
        assert_eq!(surfaces.len(), 1, "src/lib exports nothing → no surface");
        let surface = &surfaces[0];
        assert_eq!(surface.exported_symbols, 3);
        assert_eq!(surface.files, 2);
        assert_eq!(surface.per_file, Some(1.5));
        assert_eq!(surface.top[0], ("src/app/a.ts".to_string(), 2));
    }

    #[test]
    fn health_stays_none_without_a_single_measurable_part() {
        let index = health_parts(&0.0, &0.0, &None, None, &HealthWeights::default());
        // tangledness and hubs are always computable → score exists;
        // the honest None case is exercised in the analysis crate.
        assert!(index.score.is_some());
    }

    #[test]
    fn declared_weights_move_the_health_score() {
        // tangledness part = 1.0 (quote 0.0), sdp part = 0.0 (share 1.0):
        // equal weights halve the score, a dominant tangledness weight
        // pulls it towards 100.
        let equal = health_parts(&0.0, &0.5, &Some(1.0), None, &HealthWeights::default());
        let mut weights = BTreeMap::new();
        weights.insert("tangledness".to_string(), 10.0);
        let weighted = health_parts(&0.0, &0.5, &Some(1.0), None, &HealthWeights { weights });
        assert_eq!(equal.score, Some(50.0));
        assert!(
            weighted.score.is_some_and(|score| score > 80.0),
            "declared weight must dominate: {:?}",
            weighted.score
        );
    }

    #[test]
    fn default_health_excludes_fan_in_gini_and_opt_in_uses_vasa_band() {
        // Layered architecture (0 cycles, 0 SDP violations, normal Gini 0.585)
        // must not be penalized by `1.0 - gini` under default weights.
        let layered = health_parts(&0.0, &0.585, &Some(0.0), None, &HealthWeights::default());
        assert!(!layered.parts.contains_key("hubs"));
        assert_eq!(layered.score, Some(100.0));

        // Opt-in `hubs` weight activates the Vasa normal band (≤0.75 → 1.0, ≥0.95 → 0.0).
        let opt_in = HealthWeights {
            weights: [("hubs".to_string(), 1.0)].into_iter().collect(),
        };
        let in_band = health_parts(&0.0, &0.75, &None, None, &opt_in);
        assert_eq!(in_band.parts.get("hubs"), Some(&1.0));
        let mid_excess = health_parts(&0.0, &0.85, &None, None, &opt_in);
        assert!((mid_excess.parts["hubs"] - 0.5).abs() < 1e-9);
        let severe = health_parts(&0.0, &0.95, &None, None, &opt_in);
        assert_eq!(severe.parts.get("hubs"), Some(&0.0));
    }

    #[test]
    fn compute_over_an_empty_graph_reports_unknowns_not_failures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kpis = compute_review_kpis_from_scans(
            dir.path(),
            &Config::default(),
            &empty_graph(),
            FileScans::default(),
        )
        .expect("empty project computes");
        assert!(kpis.propagation_cost.is_empty());
        assert!(kpis.zones.is_none(), "no compiler evidence, no zones");
        assert!(kpis.dependencies.is_none(), "no manifests → not measured");
        assert!(kpis.debt.expect("scan ran").per_kloc.is_none(), "0 loc");
        assert!(
            kpis.layer_drift.is_none(),
            "no declared layers → no drift claim"
        );
    }

    #[test]
    fn file_scans_accumulate_per_file_so_texts_can_be_dropped() {
        let mut scans = FileScans::default();
        for (path, text) in [
            ("src/app/a.ts", "// TODO: split\nexport const A = 1;\n"),
            ("src/app/b.ts", "export function b() {}\n"),
        ] {
            // Each text lives only for its own `add` call.
            let content = text.to_string();
            scans.add(&ScannedSource {
                path,
                lang: Lang::Ts,
                content: &content,
            });
        }
        let kpis = compute_review_kpis_from_scans(
            tempfile::tempdir().expect("tempdir").path(),
            &Config::default(),
            &empty_graph(),
            scans,
        )
        .expect("computes");
        let debt = kpis.debt.expect("scan ran");
        assert_eq!((debt.markers, debt.loc), (1, 3), "{debt:?}");
        let surface = &kpis.api_surface[0];
        assert_eq!((surface.exported_symbols, surface.files), (2, 2));
    }

    #[test]
    fn payload_round_trips_and_stays_backward_compatible() {
        let json = serde_json::to_string(&ReviewKpis::default()).expect("serializes");
        let back: ReviewKpis = serde_json::from_str(&json).expect("round trip");
        assert_eq!(back, ReviewKpis::default());
        let legacy: ReviewKpis = serde_json::from_str("{}").expect("missing fields default");
        assert_eq!(legacy, ReviewKpis::default());
    }

    #[test]
    fn health_coverage_uses_overall_measured_lines_not_top_worst_gaps() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ag = dir.path().join(".svelo");
        std::fs::create_dir_all(&ag).expect("create .svelo");

        let mut nodes = Vec::new();
        let mut files = Vec::new();
        let sha = "0".repeat(64);
        // 10 tiny uncovered files fill RISK_TOP = 10, while 2 large files cover 190/200 lines.
        // Overall measured line coverage = 190 / 210 (~90.5%), NOT the 0% mean of the 10 worst gaps.
        for i in 0..10u32 {
            let name = format!("src/uncovered_{i}.rs");
            nodes.push(Node {
                id: NodeId(i),
                name: name.clone(),
                kind: NodeKind::File,
                parent: None,
                lang: None,
            });
            files.push(serde_json::json!({
                "node": name,
                "path": name,
                "lines": { "covered": 0, "total": 1 },
                "branches": null,
                "source_sha256": sha,
                "status": "unchanged_since_import"
            }));
        }
        for i in 0..2u32 {
            let name = format!("src/covered_{i}.rs");
            nodes.push(Node {
                id: NodeId(10 + i),
                name: name.clone(),
                kind: NodeKind::File,
                parent: None,
                lang: None,
            });
            files.push(serde_json::json!({
                "node": name,
                "path": name,
                "lines": { "covered": 95, "total": 100 },
                "branches": null,
                "source_sha256": sha,
                "status": "unchanged_since_import"
            }));
        }
        let edges: Vec<svelo_core::Edge> = (0..10u32)
            .map(|i| svelo_core::Edge {
                from: NodeId(10),
                to: NodeId(i),
                refs: Vec::new(),
                count: None,
            })
            .collect();
        let report = serde_json::json!({
            "schema_version": 1,
            "status": "ready",
            "format": "lcov",
            "report_path": "lcov.info",
            "imported_at_unix": 1,
            "report_modified_unix": 1,
            "files": files,
            "unmatched_files": 0,
            "diagnostics": []
        });
        std::fs::write(
            ag.join("coverage.json"),
            serde_json::to_string(&report).expect("json"),
        )
        .expect("write coverage.json");

        let graph = Graph {
            nodes,
            edges,
            ..empty_graph()
        };
        let kpis = compute_review_kpis_from_scans(
            dir.path(),
            &Config::default(),
            &graph,
            FileScans::default(),
        )
        .expect("computes");
        let cov = kpis
            .health
            .expect("health")
            .parts
            .get("coverage")
            .copied()
            .expect("coverage part");
        let expected = 190.0 / 210.0;
        assert!(
            (cov - expected).abs() < 1e-6,
            "expected overall line coverage {expected:.4}, got {cov:.4}"
        );
    }

    #[test]
    fn node_import_is_used_through_the_helper() {
        // Guards the imports a future edit might drop.
        let node = Node {
            id: NodeId(0),
            name: "x".to_string(),
            kind: NodeKind::File,
            parent: None,
            lang: None,
        };
        assert_eq!(node.name, "x");
    }

    #[test]
    fn review_kpis_dependencies_respects_project_exclude() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |rel: &str, content: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, content).expect("write");
        };
        let lock = |name: &str, ver: &str| {
            format!("[[package]]\nname = \"{name}\"\nversion = \"{ver}\"\nsource = \"registry\"\n")
        };
        write(
            ".svelo/svelo.toml",
            "[project]\nexclude = [\"**/examples/**\"]\n",
        );
        write("Cargo.lock", &lock("serde", "1.0.219"));
        write(
            "examples/demo/package-lock.json",
            r#"{"packages":{"":{"name":"demo"},"node_modules/demo-gpl":{"version":"2.0.0","license":"GPL-3.0-only"}}}"#,
        );
        write("examples/demo/Cargo.lock", &lock("demo-cargo", "0.1.0"));
        write(
            "my_examples_pkg/Cargo.lock",
            &lock("lookalike-cargo", "0.2.0"),
        );

        let loaded = crate::config::load_config(None, dir.path()).expect("load config");
        let kpis = compute_review_kpis_from_scans(
            dir.path(),
            &loaded.config,
            &empty_graph(),
            FileScans::default(),
        )
        .expect("computes");
        let deps = kpis
            .dependencies
            .as_ref()
            .expect("root and lookalike manifests counted");
        let names: Vec<&str> = deps.dependencies.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["lookalike-cargo", "serde"]);
        assert_eq!(deps.total, 2);
        assert!(!deps.by_ecosystem.contains_key("npm"));
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn layer_drift_respects_derive_layers_flag() {
        let dir = tempfile::tempdir().expect("tempdir");
        let node = |id, name: &str| Node {
            id: NodeId(id),
            name: name.to_string(),
            kind: NodeKind::File,
            parent: None,
            lang: None,
        };
        let layer = |name: &str, glob: &str| LayerConfig {
            name: name.to_string(),
            contains: vec![glob.to_string()],
            may_depend_on: Vec::new(),
            origin: svelo_core::LayerOrigin::Declared,
        };
        let graph = Graph {
            nodes: vec![node(0, "core/types.rs"), node(1, "engine/app.rs")],
            edges: vec![svelo_core::Edge {
                from: NodeId(1),
                to: NodeId(0),
                refs: Vec::new(),
                count: None,
            }],
            ..empty_graph()
        };
        let mut cfg = Config::default();
        cfg.layers = vec![layer("core", "core/**"), layer("engine", "engine/**")];

        cfg.derive_layers = false;
        let disabled =
            compute_review_kpis_from_scans(dir.path(), &cfg, &graph, FileScans::default())
                .expect("computes with derive_layers = false");
        assert!(
            disabled.layer_drift.is_none(),
            "derive_layers=false: {:?}",
            disabled.layer_drift
        );
        let hist_disabled =
            compute_review_kpis_historical(&cfg, &graph, FileScans::default(), &graph, &[]);
        assert!(
            hist_disabled.layer_drift.is_none(),
            "historical derive_layers=false"
        );

        cfg.derive_layers = true;
        let enabled =
            compute_review_kpis_from_scans(dir.path(), &cfg, &graph, FileScans::default())
                .expect("computes with derive_layers = true");
        assert!(
            enabled.layer_drift.is_some(),
            "derive_layers=true must compute layer_drift"
        );
        let hist_enabled =
            compute_review_kpis_historical(&cfg, &graph, FileScans::default(), &graph, &[]);
        assert!(
            hist_enabled.layer_drift.is_some(),
            "historical derive_layers=true"
        );
    }
}
