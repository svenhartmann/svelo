//! Acceptance tests for Ticket 04 (`SPEC: R3`): Start Bento Telemetry Cockpit
//! above the World map — Multi-Ring Radial Gauge, DSM Coupling Density Heatmap
//! Miniature, Architecture Trend Area Chart, StartKpis bounded bars, layout &
//! callback wiring, and German translations.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use slint::Model;
use svelo_engine::core::{
    DebtDensity, DecouplingLevel, Edge, Graph, HealthIndex, HealthLevel, HubLikeDependency, Node,
    NodeId, NodeKind, PropagationCost, ReviewKpis, RiskCoverageGap, SdpViolation,
    SystemPropagationCost, Tangledness,
};

use super::bento::{self, DSM_MAX_PACKAGES, DsmMiniature, GaugeRing, MultiRingGauge, TrendArea};
use super::kpis::{self, Glance, card};
use super::kpis_profile::Point;
use crate::format::Locale;
use crate::matrix::Matrix;
use crate::tree::Tree;
use crate::ui::{StartKpiCard, StartModel};

/// Parsed geometry of the first SVG arc (`M mx my A rx ry rot large sweep ex ey`)
/// plus total `A` command count in `path`.
struct ParsedArc {
    cx: f64,
    cy: f64,
    r: f64,
    large: u8,
    end_x: f64,
    end_y: f64,
    arcs: usize,
}

fn parse_arc(path: &str) -> ParsedArc {
    let tokens: Vec<&str> = path.split_whitespace().collect();
    assert!(
        tokens.len() >= 11 && tokens[0] == "M" && tokens[3] == "A",
        "expected SVG `M x y A rx ry rot large sweep ex ey ...`, got `{path}`"
    );
    let num = |i: usize| -> f64 {
        let v: f64 = tokens[i]
            .parse()
            .unwrap_or_else(|_| panic!("bad coord `{}` in `{path}`", tokens[i]));
        assert!(v.is_finite(), "non-finite coord in `{path}`");
        v
    };
    let (mx, my) = (num(1), num(2));
    let (rx, ry) = (num(4), num(5));
    assert!((rx - ry).abs() < 1e-3, "arc must be circular: `{path}`");
    assert!(rx > 0.0, "arc radius must be positive: `{path}`");
    let large: u8 = tokens[7]
        .parse()
        .unwrap_or_else(|_| panic!("bad large-arc flag in `{path}`"));
    let (end_x, end_y) = (num(9), num(10));
    let arcs = tokens.iter().filter(|&&t| t == "A").count();
    ParsedArc {
        cx: mx,
        cy: my + rx,
        r: rx,
        large,
        end_x,
        end_y,
        arcs,
    }
}

/// Extract finite `(x, y)` pairs from `M`/`L` commands in a polyline/area SVG path.
fn parse_points(path: &str) -> Vec<(f64, f64)> {
    let tokens: Vec<&str> = path.split_whitespace().collect();
    let mut pts = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i] {
            "M" | "L" => {
                assert!(
                    i + 2 < tokens.len(),
                    "truncated `{}` in `{path}`",
                    tokens[i]
                );
                let x: f64 = tokens[i + 1].parse().expect("finite x");
                let y: f64 = tokens[i + 2].parse().expect("finite y");
                assert!(
                    x.is_finite() && y.is_finite(),
                    "non-finite point in `{path}`"
                );
                pts.push((x, y));
                i += 3;
            }
            "Z" | "z" => i += 1,
            other => panic!("unexpected SVG command `{other}` in `{path}`"),
        }
    }
    pts
}

/// Build a module/file `Graph` with one file per package and unit-weight edges
/// between distinct packages (`count = Some(1)`), matching `Matrix::build`.
fn pkg_graph(names: &[&str], edges: &[(&str, &str)]) -> Graph {
    let mut nodes = Vec::with_capacity(names.len() * 2);
    let mut file_of = HashMap::new();
    for (idx, name) in names.iter().enumerate() {
        let mod_id = (idx * 2) as u32;
        let file_id = mod_id + 1;
        nodes.push(Node {
            id: NodeId(mod_id),
            name: (*name).into(),
            kind: NodeKind::Module,
            parent: None,
            lang: None,
        });
        nodes.push(Node {
            id: NodeId(file_id),
            name: format!("{name}/mod.rs"),
            kind: NodeKind::File,
            parent: Some(NodeId(mod_id)),
            lang: None,
        });
        file_of.insert(*name, NodeId(file_id));
    }
    let edges = edges
        .iter()
        .map(|(from, to)| Edge {
            from: file_of[from],
            to: file_of[to],
            refs: Vec::new(),
            count: Some(1),
        })
        .collect();
    Graph {
        schema_version: 1,
        root: ".".into(),
        nodes,
        edges,
        semantic: None,
        review_kpis: None,
    }
}

fn sample_kpis() -> ReviewKpis {
    ReviewKpis {
        propagation_cost: vec![PropagationCost {
            scc_id: "scc-1".into(),
            size: 3,
            affected: 6,
            total: 20,
            pc: 0.30,
        }],
        sdp_violations: vec![SdpViolation {
            from: "core".into(),
            to: "ui".into(),
            ..Default::default()
        }],
        tangledness: Some(Tangledness {
            tangled_nodes: 12,
            total: 20,
            quote: 0.60,
        }),
        debt: Some(DebtDensity {
            markers: 42,
            loc: 12_000,
            per_kloc: Some(3.5),
            ..Default::default()
        }),
        risk_gaps: vec![RiskCoverageGap {
            path: "src/a.rs".into(),
            hotspot: 3.1,
            coverage: Some(0.5),
            gap: Some(0.5),
        }],
        health: Some(HealthIndex {
            score: Some(72.5),
            level: Some(HealthLevel::Yellow),
            trend: Some(2.4),
            ..Default::default()
        }),
        system_propagation_cost: Some(SystemPropagationCost {
            ccd: 160,
            nodes: 20,
            pc: 0.40,
        }),
        decoupling_level: Some(DecouplingLevel {
            dl: 0.75,
            independent_modules: 15,
            layers: 4,
            ..Default::default()
        }),
        hub_like_dependencies: vec![HubLikeDependency {
            module: "core".into(),
            fan_in: 6,
            fan_out: 5,
            total_degree: 11,
            balance_ratio: 5.0 / 6.0,
        }],
        ..Default::default()
    }
}

fn ui_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn load_de_po() -> HashMap<String, String> {
    let mut po = HashMap::new();
    let dir = std::fs::read_dir(ui_path("../svelo-desktop-ui/lang/de")).expect("lang/de");
    let unquote = |s: &str| {
        s.strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or_default()
            .replace("\\\"", "\"")
    };
    for text in dir
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
    {
        let (mut ctx, mut id) = (false, None::<String>);
        for line in text.lines() {
            if line.starts_with("msgctxt ") {
                ctx = true;
            } else if let Some(rest) = line.strip_prefix("msgid ") {
                id = Some(unquote(rest));
            } else if let Some(rest) = line
                .strip_prefix("msgstr ")
                .or_else(|| line.strip_prefix("msgstr[0] "))
            {
                if let (false, Some(key)) = (ctx, id.take()) {
                    po.insert(key, unquote(rest));
                }
                ctx = false;
            }
        }
    }
    po
}

/// Extract `@tr("...")` message templates from `slint` and return those lacking
/// a non-empty German translation across `svelo-desktop-ui/lang/de/*.po`.
fn missing_de_translations(slint: &str) -> Vec<String> {
    let po = load_de_po();
    slint
        .split("@tr(\"")
        .skip(1)
        .map(|rest| {
            let mut out = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => out.extend(chars.next()),
                    c => out.push(c),
                }
            }
            out
        })
        .filter(|t| po.get(t).is_none_or(String::is_empty))
        .collect()
}

// SPEC: R3
#[test]
fn multi_ring_gauge_draws_three_concentric_arcs_and_formats_locales() {
    let k = sample_kpis();
    let en: MultiRingGauge = bento::build_gauge(Some(&k), Locale::En);
    assert_eq!(en.level, 2);
    assert!(en.score.measured && en.decoupling.measured && en.propagation.measured);
    assert_eq!(en.score.value, "72.5");
    assert_eq!(en.decoupling.value, "75.0%");
    assert_eq!(en.propagation.value, "40.0%");

    let outer = parse_arc(&en.score.path);
    let mid = parse_arc(&en.decoupling.path);
    let inner = parse_arc(&en.propagation.path);
    assert!(
        outer.r > mid.r && mid.r > inner.r,
        "rings must be strictly concentric: outer={} mid={} inner={}",
        outer.r,
        mid.r,
        inner.r
    );
    for (ring, share, expected_large) in [
        (&outer, 0.725_f64, 1_u8),
        (&mid, 0.75_f64, 1_u8),
        (&inner, 0.40_f64, 0_u8),
    ] {
        assert!((ring.cx - outer.cx).abs() < 0.1 && (ring.cy - outer.cy).abs() < 0.1);
        assert_eq!(ring.large, expected_large);
        let a = share * std::f64::consts::TAU;
        assert!((ring.end_x - (ring.cx + ring.r * a.sin())).abs() < 0.2);
        assert!((ring.end_y - (ring.cy - ring.r * a.cos())).abs() < 0.2);
    }

    let de = bento::build_gauge(Some(&k), Locale::De);
    assert_eq!(de.score.value, "72,5");
    assert_eq!(de.decoupling.value, "75,0\u{a0}%");
    assert_eq!(de.propagation.value, "40,0\u{a0}%");

    let full = ReviewKpis {
        health: Some(HealthIndex {
            score: Some(100.0),
            level: Some(HealthLevel::Green),
            ..Default::default()
        }),
        decoupling_level: Some(DecouplingLevel {
            dl: 1.0,
            ..Default::default()
        }),
        system_propagation_cost: Some(SystemPropagationCost {
            pc: 0.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let edge = bento::build_gauge(Some(&full), Locale::En);
    assert_eq!(parse_arc(&edge.score.path).arcs, 2);
    assert_eq!(parse_arc(&edge.decoupling.path).arcs, 2);
    assert!(edge.propagation.measured);
    assert_eq!(edge.propagation.value, "0.0%");
    assert!(edge.propagation.path.is_empty());
}

// SPEC: R3
#[test]
fn multi_ring_gauge_omits_unmeasured_and_non_finite_kpis_without_zeroing() {
    let assert_unmeasured = |ring: &GaugeRing, name: &str| {
        assert!(!ring.measured, "{name} must stay unmeasured (ADR 0003)");
        assert!(ring.path.is_empty(), "{name} arc must be empty");
        assert!(ring.value.is_empty(), "{name} value must never fabricate 0");
    };

    let none = bento::build_gauge(None, Locale::En);
    assert_eq!(none.level, 0);
    assert_unmeasured(&none.score, "score(None)");
    assert_unmeasured(&none.decoupling, "decoupling(None)");
    assert_unmeasured(&none.propagation, "propagation(None)");

    let partial = ReviewKpis {
        health: Some(HealthIndex {
            score: Some(81.0),
            level: Some(HealthLevel::Green),
            ..Default::default()
        }),
        decoupling_level: None,
        system_propagation_cost: Some(SystemPropagationCost {
            ccd: 10,
            nodes: 10,
            pc: 0.25,
        }),
        ..Default::default()
    };
    let g = bento::build_gauge(Some(&partial), Locale::En);
    assert!(g.score.measured && !g.score.path.is_empty() && g.score.value == "81.0");
    assert_unmeasured(&g.decoupling, "decoupling(partial)");
    assert!(
        g.propagation.measured && !g.propagation.path.is_empty() && g.propagation.value == "25.0%"
    );

    let non_finite = ReviewKpis {
        health: Some(HealthIndex {
            score: Some(f64::NAN),
            ..Default::default()
        }),
        decoupling_level: Some(DecouplingLevel {
            dl: f64::INFINITY,
            ..Default::default()
        }),
        system_propagation_cost: Some(SystemPropagationCost {
            pc: f64::NEG_INFINITY,
            ..Default::default()
        }),
        ..Default::default()
    };
    let nf = bento::build_gauge(Some(&non_finite), Locale::En);
    assert_unmeasured(&nf.score, "score(NaN)");
    assert_unmeasured(&nf.decoupling, "decoupling(Inf)");
    assert_unmeasured(&nf.propagation, "propagation(-Inf)");
}

// SPEC: R3
#[test]
fn dsm_miniature_handles_empty_small_and_eight_package_graphs() {
    assert_eq!(DSM_MAX_PACKAGES, 8);
    let empty_tree = Tree::from_graph(&pkg_graph(&[], &[]));
    let empty: DsmMiniature = bento::build_dsm(&empty_tree, None, "empty");
    assert_eq!(
        (empty.total_packages, empty.back_edges, empty.cycle_groups),
        (0, 0, 0)
    );
    assert!(!empty.truncated && empty.packages.is_empty() && empty.cells.is_empty());

    let small_tree = Tree::from_graph(&pkg_graph(
        &["p_a", "p_b", "p_c", "p_d"],
        &[("p_a", "p_b"), ("p_b", "p_a"), ("p_c", "p_a")],
    ));
    let matrix = Matrix::build(&small_tree, None, "small");
    let small = bento::build_dsm(&small_tree, None, "small");
    assert_eq!(small.total_packages, 4);
    assert_eq!(small.packages.len(), 4);
    assert_eq!(small.cells.len(), 16);
    assert!(!small.truncated);
    assert_eq!(small.cycle_groups, matrix.cycles.len());
    assert_eq!(small.cycle_groups, 1);
    assert_eq!(
        small.back_edges, 1,
        "only p_a -> p_b lies above the diagonal"
    );
    assert_eq!(small.cells.iter().filter(|c| c.diagonal).count(), 4);
    let idx = |name: &str| small.packages.iter().position(|p| p == name).unwrap();
    let ab = small
        .cells
        .iter()
        .find(|c| c.row == idx("p_a") && c.col == idx("p_b"))
        .unwrap();
    assert_eq!(ab.count, 1);
    assert!(ab.intensity > 0.0 && ab.cyclic && !ab.diagonal);
    let dc = small
        .cells
        .iter()
        .find(|c| c.row == idx("p_d") && c.col == idx("p_c"))
        .unwrap();
    assert_eq!(dc.count, 0);
    assert_eq!(dc.intensity, 0.0);

    let eight_names = ["p1", "p2", "p3", "p4", "p5", "p6", "p7", "p8"];
    let eight_tree = Tree::from_graph(&pkg_graph(&eight_names, &[("p2", "p1"), ("p3", "p2")]));
    let eight = bento::build_dsm(&eight_tree, None, "eight");
    assert_eq!(
        (
            eight.total_packages,
            eight.packages.len(),
            eight.cells.len()
        ),
        (8, 8, 64)
    );
    assert!(!eight.truncated);
}

// SPEC: R3
#[test]
fn dsm_miniature_selects_top_8_deterministically_and_preserves_full_matrix_truth() {
    // 17 packages with unit cross-package edges so incident/outgoing degrees are unambiguous:
    // Top 5 hubs a_h1..a_h5 (incident >= 4), then incident=3 tier:
    //   k_high_out (out=3), m_alpha (out=2), m_beta (out=2) -> IN Top 8;
    //   m_gamma (out=2, loses name asc) and j_low_out (out=1, loses outgoing desc despite 'j' < 'k') -> OUT;
    // Hidden cycle z_cyc1 <-> z_cyc2 (incident=2) -> OUT of Top 8, but MUST remain counted in full totals.
    let names = [
        "a_h1",
        "a_h2",
        "a_h3",
        "a_h4",
        "a_h5",
        "j_low_out",
        "k_high_out",
        "m_alpha",
        "m_beta",
        "m_gamma",
        "t_h1",
        "u_h2",
        "v_h3",
        "w_h4",
        "w_h5",
        "z_cyc1",
        "z_cyc2",
    ];
    let edges = [
        ("a_h2", "a_h1"),
        ("a_h3", "a_h1"),
        ("a_h3", "a_h2"),
        ("a_h4", "a_h1"),
        ("a_h4", "a_h2"),
        ("a_h4", "a_h3"),
        ("a_h5", "a_h1"),
        ("a_h5", "a_h2"),
        ("a_h5", "a_h3"),
        ("a_h5", "a_h4"),
        ("j_low_out", "a_h1"),
        ("w_h4", "j_low_out"),
        ("w_h5", "j_low_out"),
        ("k_high_out", "a_h1"),
        ("k_high_out", "a_h2"),
        ("k_high_out", "a_h3"),
        ("m_alpha", "a_h1"),
        ("m_alpha", "a_h2"),
        ("t_h1", "m_alpha"),
        ("m_beta", "a_h1"),
        ("m_beta", "a_h2"),
        ("u_h2", "m_beta"),
        ("m_gamma", "a_h1"),
        ("m_gamma", "a_h2"),
        ("v_h3", "m_gamma"),
        ("z_cyc1", "z_cyc2"),
        ("z_cyc2", "z_cyc1"),
    ];
    let tree = Tree::from_graph(&pkg_graph(&names, &edges));
    let dsm = bento::build_dsm(&tree, None, "monorepo");
    assert_eq!(dsm, bento::build_dsm(&tree, None, "monorepo"));
    assert!(dsm.truncated);
    assert_eq!(
        dsm.total_packages, 17,
        "must report honest full-matrix package count"
    );
    assert_eq!(
        dsm.cycle_groups, 1,
        "hidden cycle outside Top 8 must stay counted"
    );
    assert_eq!(
        dsm.back_edges, 1,
        "z_cyc1 -> z_cyc2 upper-triangle edge must stay counted"
    );
    assert_eq!((dsm.packages.len(), dsm.cells.len()), (8, 64));

    let chosen: BTreeSet<&str> = dsm.packages.iter().map(String::as_str).collect();
    let expected: BTreeSet<&str> = BTreeSet::from([
        "a_h1",
        "a_h2",
        "a_h3",
        "a_h4",
        "a_h5",
        "k_high_out",
        "m_alpha",
        "m_beta",
    ]);
    assert_eq!(chosen, expected);
    assert!(
        !chosen.contains("j_low_out"),
        "outgoing desc must beat alphabetical 'j'"
    );
    assert!(
        !chosen.contains("m_gamma"),
        "name asc must pick m_alpha & m_beta before m_gamma"
    );
    assert!(!chosen.contains("z_cyc1") && !chosen.contains("z_cyc2"));

    let row = dsm.packages.iter().position(|p| p == "a_h2").unwrap();
    let col = dsm.packages.iter().position(|p| p == "a_h1").unwrap();
    let cell = dsm
        .cells
        .iter()
        .find(|c| c.row == row && c.col == col)
        .unwrap();
    assert_eq!(cell.count, 1);
    assert!(cell.intensity > 0.0);
}

// SPEC: R3
#[test]
fn trend_area_chart_handles_zero_and_one_snapshot_with_git_cta() {
    let p = |timestamp: u64, score: f64| Point { timestamp, score };
    for (label, series, expected_count) in [
        ("empty", vec![], 0_usize),
        ("single", vec![p(1_700_000_000, 74.0)], 1_usize),
        ("one-finite", vec![p(0, 70.0), p(86_400, f64::NAN)], 1_usize),
    ] {
        let t: TrendArea = bento::build_trend(&series, Locale::En);
        assert!(
            !t.has_trend,
            "{label}: < 2 valid snapshots must not draw trend"
        );
        assert!(
            t.show_git_cta,
            "{label}: < 2 valid snapshots must enable Git CTA"
        );
        assert!(t.area_path.is_empty(), "{label}: area path must be empty");
        assert!(t.line_path.is_empty(), "{label}: line path must be empty");
        assert!(t.delta.is_empty(), "{label}: delta must be empty");
        assert_eq!(t.snapshot_count, expected_count, "{label}");
    }
}

// SPEC: R3
#[test]
fn trend_area_chart_builds_closed_area_stroke_endpoint_and_delta() {
    let p = |timestamp: u64, score: f64| Point { timestamp, score };
    let series = [p(0, 50.0), p(86_400, 70.0), p(172_800, 60.0)];
    let t = bento::build_trend(&series, Locale::En);
    assert!(t.has_trend && !t.show_git_cta);
    assert_eq!(t.snapshot_count, 3);
    assert_eq!(
        (t.from_date.as_str(), t.to_date.as_str()),
        ("1970-01-01", "1970-01-03")
    );
    assert_eq!(t.delta, "+10.0");
    assert!(t.rising);

    let line = parse_points(&t.line_path);
    assert_eq!(line.len(), 3);
    assert!(
        line[0].0 < line[1].0 && line[1].0 < line[2].0,
        "x must strictly increase"
    );
    assert!(
        line[1].1 < line[2].1 && line[2].1 < line[0].1,
        "higher score => smaller y"
    );
    assert!((f64::from(t.end_x) - line[2].0).abs() < 0.2);
    assert!((f64::from(t.end_y) - line[2].1).abs() < 0.2);

    assert!(t.area_path.starts_with("M ") && t.area_path.trim_end().ends_with('Z'));
    let area = parse_points(&t.area_path);
    assert!(
        area.len() >= line.len() + 2,
        "closed area must drop to baseline"
    );
    assert_eq!(&area[..line.len()], &line[..]);
    let max_line_y = line.iter().map(|pt| pt.1).fold(0.0_f64, f64::max);
    assert!(area[line.len()].1 >= max_line_y - 0.1);

    let de = bento::build_trend(&series, Locale::De);
    assert_eq!(de.delta, "+10,0");

    let falling = bento::build_trend(&[p(0, 80.0), p(86_400, 67.5)], Locale::En);
    assert_eq!(falling.delta, "-12.5");
    assert!(!falling.rising);

    let flat = bento::build_trend(&[p(0, 65.0), p(86_400, 65.0)], Locale::En);
    let flat_pts = parse_points(&flat.line_path);
    assert_eq!(flat_pts.len(), 2);
    assert!((flat_pts[0].1 - flat_pts[1].1).abs() < 1e-3);
    assert!(flat.area_path.trim_end().ends_with('Z'));
    assert_eq!(flat.delta, "+0.0");
    assert!(flat.rising);
}

// SPEC: R3
#[test]
fn bento_fill_populates_start_model_with_gauge_dsm_and_trend() {
    let graph = pkg_graph(
        &["alpha", "beta", "gamma"],
        &[("alpha", "beta"), ("beta", "alpha")],
    );
    let mut glance = Glance::new(Some(sample_kpis()), &[], &[]);
    glance.history = vec![
        Point {
            timestamp: 0,
            score: 62.5,
        },
        Point {
            timestamp: 86_400,
            score: 72.5,
        },
    ];
    let mut model = StartModel::default();
    bento::fill(
        &mut model,
        &StartModel::default(),
        &graph,
        &glance,
        "demo",
        Locale::En,
    );

    let b = &model.bento;
    assert!(b.shown);
    assert!(b.score_measured && !b.score_ring.is_empty() && b.score_value == "72.5");
    assert!(b.decoupling_measured && !b.decoupling_ring.is_empty());
    assert!(b.propagation_measured && !b.propagation_ring.is_empty());
    assert_eq!(
        (b.dsm_size, b.dsm_total_packages, b.dsm_cycle_groups),
        (3, 3, 1)
    );
    assert!(!b.dsm_truncated && b.dsm_cells.row_count() == 9 && b.dsm_labels.row_count() == 3);
    assert!(b.trend_has_data && !b.trend_show_cta && b.trend_delta == "+10.0");
    assert!(!b.trend_area.is_empty() && !b.trend_line.is_empty());
}

// SPEC: R3
#[test]
fn start_bento_and_view_wire_layout_modes_callbacks_and_scroll_offset() {
    let bento_slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_bento.slint"))
        .expect("start_bento.slint must exist");
    assert!(bento_slint.contains("component StartBento"));
    assert!(
        bento_slint.contains("narrow"),
        "StartBento must adapt to narrow < 960px"
    );
    assert!(
        bento_slint.contains("StartData.open-matrix("),
        "DSM click must open Matrix"
    );
    assert!(
        bento_slint.contains("StartData.build-history("),
        "CTA must trigger ADR-0029 builder"
    );
    assert!(
        bento_slint.contains("Path"),
        "StartBento must draw Rust SVG Paths"
    );

    let view_slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_view.slint"))
        .expect("start_view.slint");
    assert!(view_slint.contains("start_bento.slint"));
    let col_pos = view_slint
        .find("column := VerticalLayout")
        .expect("column layout in start_view.slint");
    let col = &view_slint[col_pos..];
    let bento_pos = col
        .find("StartBento")
        .expect("StartBento inside column layout");
    let card_pos = col
        .find("card := Rectangle")
        .expect("World card in column layout");
    assert!(
        bento_pos < card_pos,
        "StartBento must render directly above World card"
    );
    let prefix = &col[bento_pos.saturating_sub(48)..bento_pos];
    assert!(
        !prefix.contains("!root.services"),
        "StartBento must show in both Mode::Services and Mode::Architecture"
    );
    assert!(
        view_slint.contains("960px"),
        "narrow breakpoint must stay < 960px"
    );
    assert!(
        view_slint.contains("bento.height"),
        "card.height and reveal offset must include bento.height"
    );

    let view_rs = std::fs::read_to_string(ui_path("src/start_ui/view.rs")).expect("view.rs");
    let push_pos = view_rs
        .find("pub fn push(")
        .expect("pub fn push in view.rs");
    let push_fn = &view_rs[push_pos..];
    let fill_pos = push_fn
        .find("bento::fill(")
        .expect("view::push must call bento::fill");
    let svc_pos = push_fn
        .find("Mode::Services")
        .expect("Mode::Services branch in view::push");
    assert!(
        fill_pos < svc_pos,
        "bento::fill must run BEFORE Mode::Services early return"
    );

    let start_rs = std::fs::read_to_string(ui_path("src/start_ui.rs")).expect("start_ui.rs");
    assert!(
        start_rs.contains("on_open_matrix"),
        "start_ui.rs must wire open-matrix callback"
    );
}

// SPEC: R3
#[test]
fn kpi_cards_attach_proportional_bars_only_to_bounded_percent_kpis() {
    let (cards, _) = kpis::cards(&Glance::new(Some(sample_kpis()), &[], &[]), Locale::En);
    let find = |kind: i32| -> &StartKpiCard {
        cards
            .iter()
            .find(|c| c.kind == kind)
            .expect("expected card")
    };
    for (kind, expected_bar) in [
        (card::PROPAGATION, 0.30_f32),
        (card::TANGLED, 0.60_f32),
        (card::SYSTEM_PC, 0.40_f32),
        (card::DECOUPLING, 0.75_f32),
    ] {
        let c = find(kind);
        assert!(
            c.has_bar,
            "bounded [0, 100] KPI kind {kind} must enable proportional bar"
        );
        assert!(
            (c.bar - expected_bar).abs() < 1e-3,
            "kind {kind} bar={} != {expected_bar}",
            c.bar
        );
    }
    for unbounded in [
        card::SDP,
        card::DEBT,
        card::LEAKS,
        card::GAPS,
        card::LOC,
        card::HUB_LIKE,
    ] {
        assert!(
            !find(unbounded).has_bar,
            "unbounded KPI kind {unbounded} must never show a bar"
        );
    }

    let (empty_cards, _) = kpis::cards(
        &Glance::new(Some(ReviewKpis::default()), &[], &[]),
        Locale::En,
    );
    let empty_prop = empty_cards
        .iter()
        .find(|c| c.kind == card::PROPAGATION)
        .unwrap();
    assert!(
        empty_prop.empty && !empty_prop.has_bar,
        "unrecorded propagation must not draw a bar"
    );

    let kpis_slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_kpis.slint"))
        .expect("start_kpis.slint");
    assert!(
        kpis_slint.contains("has-bar"),
        "start_kpis.slint must gate bar rendering on has-bar"
    );
}

// SPEC: R3
#[test]
fn start_bento_and_kpis_slint_translate_all_tr_strings_in_start_po() {
    let bento_slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_bento.slint"))
        .expect("start_bento.slint must exist");
    let lower = bento_slint.to_lowercase();
    assert!(
        lower.contains("top 8 of") || (lower.contains("top ") && lower.contains("packages")),
        "start_bento.slint must include honest Top 8 of N packages label"
    );
    assert!(
        bento_slint.contains("Build history from Git"),
        "start_bento.slint must include inline Git history CTA text"
    );
    let missing_bento = missing_de_translations(&bento_slint);
    assert!(
        missing_bento.is_empty(),
        "missing German translations for start_bento.slint: {missing_bento:?}"
    );
    let kpis_slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_kpis.slint"))
        .expect("start_kpis.slint");
    let missing_kpis = missing_de_translations(&kpis_slint);
    assert!(
        missing_kpis.is_empty(),
        "missing German translations for start_kpis.slint: {missing_kpis:?}"
    );
}

// SPEC: R3
#[test]
fn dsm_miniature_orders_packages_topologically_with_zero_back_edges_on_dags() {
    let build = |names: &[&str], edges: &[(&str, &str)]| {
        bento::build_dsm(&Tree::from_graph(&pkg_graph(names, edges)), None, "p")
    };
    let lower_only = |dsm: &DsmMiniature| {
        dsm.cells
            .iter()
            .filter(|c| c.count > 0 && !c.diagonal)
            .all(|c| c.row > c.col && !c.cyclic)
    };
    let dag = build(
        &["app", "domain", "infra"],
        &[("app", "domain"), ("domain", "infra")],
    );
    assert_eq!((dag.back_edges, dag.cycle_groups), (0, 0));
    assert_eq!(dag.packages, ["infra", "domain", "app"]);
    assert!(lower_only(&dag), "DAG edges must sit in lower triangle");

    let n10 = ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7", "a8", "a9"];
    let mut e10: Vec<(&str, &str)> = (0..9).map(|i| (n10[i], n10[i + 1])).collect();
    e10.push(("a0", "a9"));
    let big = build(&n10, &e10);
    assert!(big.truncated && big.total_packages == 10 && big.back_edges == 0);
    assert!(lower_only(&big), "truncated DAG must keep lower triangle");

    let layered = build(
        &["app", "cli", "domain", "infra"],
        &[
            ("cli", "app"),
            ("app", "domain"),
            ("domain", "app"),
            ("domain", "infra"),
        ],
    );
    assert_eq!((layered.cycle_groups, layered.back_edges), (1, 1));
    assert_eq!(layered.packages, ["infra", "app", "domain", "cli"]);

    let tri = build(
        &["app", "domain", "infra"],
        &[("app", "domain"), ("domain", "infra"), ("infra", "app")],
    );
    assert_eq!((tri.cycle_groups, tri.back_edges), (1, 2));
}

// SPEC: R3
#[test]
fn start_state_caches_bento_dsm_and_view_push_reuses_it() {
    let graph = pkg_graph(
        &["app", "domain", "infra"],
        &[("app", "domain"), ("domain", "infra")],
    );
    let calls = svelo_engine::core::CallAnalysis::default();
    let cov = svelo_engine::TestCoverageReport {
        schema_version: 1,
        status: "missing".into(),
        format: None,
        report_path: None,
        imported_at_unix: None,
        report_modified_unix: None,
        files: Vec::new(),
        unmatched_files: 0,
        diagnostics: Vec::new(),
    };
    let world = svelo_engine::architecture_world(&graph, &calls, &cov);
    let ev = super::evidence::Evidence::new(graph, Vec::new(), &calls, world);
    let s = super::state::from_evidence(ev, None);
    assert_eq!(s.bento_dsm, bento::build_dsm_for_graph(&s.ev.graph));
    assert_eq!((s.bento_dsm.total_packages, s.bento_dsm.back_edges), (3, 0));

    let (old, g) = (
        StartModel::default(),
        Glance::new(Some(sample_kpis()), &[], &[]),
    );
    let (mut m1, mut m2, mut m3) = (
        StartModel::default(),
        StartModel::default(),
        StartModel::default(),
    );
    bento::fill(&mut m1, &old, &s.bento_dsm, &g, "d", Locale::En);
    bento::fill_with_dsm(&mut m2, &old, &s.bento_dsm, &g, Locale::En);
    bento::fill(&mut m3, &old, &s.ev.graph, &g, "d", Locale::En);
    let sig = |m: &StartModel| {
        (
            m.bento.dsm_size,
            m.bento.dsm_total_packages,
            m.bento.dsm_back_edges,
            m.bento.dsm_cells.row_count(),
        )
    };
    assert_eq!(sig(&m1), sig(&m3));
    assert_eq!(sig(&m2), sig(&m3));

    let view = std::fs::read_to_string(ui_path("src/start_ui/view.rs")).expect("view.rs");
    let push = &view[view.find("pub fn push(").expect("push")..];
    let body = &push[..push.find("\n/// Render a read-only").unwrap_or(push.len())];
    assert!(
        body.contains("&s.bento_dsm"),
        "view::push must reuse &s.bento_dsm"
    );
    assert!(
        !body.contains("&s.ev.graph")
            && !body.contains("Tree::from_graph")
            && !body.contains("Matrix::build")
    );
}

// SPEC: R3
#[test]
fn multi_ring_gauge_keeps_inner_hole_clear_for_five_char_score() {
    let g = bento::build_gauge(Some(&sample_kpis()), Locale::En);
    let outer = parse_arc(&g.score.path);
    let mid = parse_arc(&g.decoupling.path);
    let inner = parse_arc(&g.propagation.path);
    assert!(
        inner.r >= 28.0 && outer.r <= 46.5,
        "radii must yield a wide inner hole without clipping: outer={} inner={}",
        outer.r,
        inner.r
    );
    assert!(
        outer.r - mid.r >= 8.0 && mid.r - inner.r >= 7.0,
        "rings must stay cleanly separated: outer={} mid={} inner={}",
        outer.r,
        mid.r,
        inner.r
    );
    // In a 104px gauge box with 4px inner stroke, Slint fits into (104 - 4) = 100px:
    // inner hole diameter = 2 * (inner.r - 2.0) must leave generous room for "100.0".
    let hole_px = 2.0 * (inner.r * (104.0 - 4.0) / 100.0 - 2.0);
    assert!(
        hole_px >= 52.0,
        "inner hole {hole_px:.1}px is too narrow for 5-char score 100.0"
    );

    let slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_bento.slint"))
        .expect("start_bento.slint");
    let gauge_start = slint
        .find("component GaugeBentoCard")
        .expect("GaugeBentoCard");
    let gauge_end = slint.find("component DsmBentoCard").expect("DsmBentoCard");
    let gauge = &slint[gauge_start..gauge_end];
    assert!(
        gauge.contains("width: 112px;") && gauge.contains("height: 112px;"),
        "GaugeBentoCard must use a 112px x 112px gauge box"
    );
    for r in [outer.r, mid.r, inner.r] {
        let frag = format!("A {} {}", r as i32, r as i32);
        assert!(
            gauge.contains(&frag),
            "GaugeBentoCard track must match Rust ring radius `{frag}`"
        );
    }
    let score_pos = gauge.find("b.score-value : \"—\"").expect("center score");
    let score_block = &gauge[score_pos..score_pos + 260];
    assert!(
        score_block.contains("Theme.font-small"),
        "center score must use Theme.font-small for clear inner-ring readability"
    );
}

// SPEC: R3
#[test]
fn trend_area_chart_renders_endpoint_dot_and_area_in_aligned_viewbox() {
    let p = |timestamp: u64, score: f64| Point { timestamp, score };
    let empty = bento::build_trend(&[p(0, 70.0)], Locale::En);
    assert!(empty.dot_path.is_empty(), "< 2 snapshots must omit dot");

    for (label, series) in [
        ("mixed", vec![p(0, 50.0), p(86_400, 70.0), p(172_800, 60.0)]),
        ("peak-end", vec![p(0, 40.0), p(86_400, 100.0)]),
        ("low-end", vec![p(0, 100.0), p(86_400, 40.0)]),
    ] {
        let t = bento::build_trend(&series, Locale::En);
        let line = parse_points(&t.line_path);
        let area = parse_points(&t.area_path);
        let last = *line.last().expect("last point");
        assert!(
            (area[line.len()].0 - last.0).abs() < 1e-3
                && (area[line.len() + 1].0 - line[0].0).abs() < 1e-3,
            "{label}: area baseline x-span must align flush with line endpoints"
        );

        let dot = parse_arc(&t.dot_path);
        assert_eq!(dot.arcs, 2, "{label}: endpoint dot must be a full circle");
        assert!(
            (dot.cx - last.0).abs() < 0.15 && (dot.cy - last.1).abs() < 0.15,
            "{label}: dot ({}, {}) must sit on final vertex ({}, {})",
            dot.cx,
            dot.cy,
            last.0,
            last.1
        );
        assert!(
            dot.r >= 2.5
                && dot.cx + dot.r <= 250.0
                && dot.cx - dot.r >= 0.0
                && dot.cy - dot.r >= 0.0
                && dot.cy + dot.r <= 48.0,
            "{label}: dot ({}, {}, r={}) must stay inside 250x48 viewbox",
            dot.cx,
            dot.cy,
            dot.r
        );
    }

    let mut m = StartModel::default();
    let mut g = Glance::new(Some(sample_kpis()), &[], &[]);
    g.history = vec![p(0, 62.5), p(86_400, 72.5)];
    bento::fill(
        &mut m,
        &StartModel::default(),
        &DsmMiniature::default(),
        &g,
        "demo",
        Locale::En,
    );
    assert!(
        !m.bento.trend_dot.is_empty(),
        "bento::fill must populate trend_dot"
    );

    let slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_bento.slint"))
        .expect("start_bento.slint");
    let trend = &slint[slint
        .find("component TrendBentoCard")
        .expect("TrendBentoCard")..];
    assert!(
        trend.contains("commands: b.trend-dot;"),
        "TrendBentoCard must draw endpoint dot as a viewbox SVG Path"
    );
    assert!(
        !trend.contains("b.trend-end-x / 250.0"),
        "TrendBentoCard must not position the dot with container percentages"
    );
    assert_eq!(
        trend.matches("viewbox-width: 250;").count(),
        3,
        "area, line, and dot must all share viewbox-width: 250"
    );
    assert_eq!(
        trend.matches("stroke-width: 2px;").count(),
        3,
        "area, line, and dot must share stroke-width: 2px for identical Slint inset"
    );
}

// SPEC: R3
#[test]
fn dsm_subtitle_uses_slint_singular_plural_forms_and_german_plurals() {
    let slint = std::fs::read_to_string(ui_path("../svelo-desktop-ui/ui/start_bento.slint"))
        .expect("start_bento.slint");
    assert!(
        !slint.contains("{} cycle groups · {} back-edges"),
        "DSM subtitle must not hardcode plural forms"
    );
    assert!(
        slint.contains("@tr(\"{0} cycle group\" | \"{0} cycle groups\" % b.dsm-cycle-groups"),
        "DSM subtitle must use Slint singular/plural for cycle groups"
    );
    assert!(
        slint.contains("@tr(\"{0} back-edge\" | \"{0} back-edges\" % b.dsm-back-edges"),
        "DSM subtitle must use Slint singular/plural for back-edges"
    );

    let start_po =
        std::fs::read_to_string(ui_path("../svelo-desktop-ui/lang/de/start.po")).expect("start.po");
    assert!(
        !start_po.contains("msgid \"{} cycle groups · {} back-edges\""),
        "stale combined plural msgid should be replaced"
    );
    assert!(
        !start_po.contains("msgid \"{0} cycle group\""),
        "cycle group plural lives in core.po; do not duplicate in start.po"
    );
    for expected in [
        "msgid \"{0} back-edge\"",
        "msgid_plural \"{0} back-edges\"",
        "msgstr[0] \"{0} Rückkante\"",
        "msgstr[1] \"{0} Rückkanten\"",
    ] {
        assert!(
            start_po.contains(expected),
            "start.po missing plural entry `{expected}`"
        );
    }
    let core_po =
        std::fs::read_to_string(ui_path("../svelo-desktop-ui/lang/de/core.po")).expect("core.po");
    for expected in [
        "msgid \"{0} cycle group\"",
        "msgid_plural \"{0} cycle groups\"",
        "msgstr[0] \"{0} Zyklusgruppe\"",
        "msgstr[1] \"{0} Zyklusgruppen\"",
    ] {
        assert!(
            core_po.contains(expected),
            "core.po missing plural entry `{expected}`"
        );
    }
}
