//! Start Bento Telemetry Cockpit geometry and data builders (`SPEC: R3`, ADR 0009):
//! - Multi-Ring Radial Gauge (Score /100, Decoupling 0–100%, System Propagation 0–100%);
//!   unmeasured or non-finite KPIs stay empty and are never zeroed (ADR 0003).
//! - DSM Coupling Density Heatmap Miniature built once via [`Matrix::build`], always
//!   reporting full-matrix totals and deterministically selecting Top 8 when `> 8`.
//! - Architecture Trend Area Chart (closed area + stroke + endpoint + delta) from
//!   `Glance::history`, falling back to the Git history CTA when `< 2` snapshots exist.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};

use slint::SharedString;
use svelo_engine::core::{Graph, ReviewKpis};

use super::kpis::Glance;
use super::kpis_profile::{Point, date, level, signed};
use crate::format::Locale;
use crate::matrix::{Matrix, Target};
use crate::model_sync::sync_rows;
use crate::tree::Tree;
use crate::ui::{StartBentoCell, StartBentoData, StartModel};

/// Maximum packages shown in the miniature DSM heatmap before Top-8 reduction.
pub const DSM_MAX_PACKAGES: usize = 8;

const OUTER_RADIUS: f64 = 46.0;
const MID_RADIUS: f64 = 37.0;
const INNER_RADIUS: f64 = 29.0;

const TREND_W: f64 = 250.0;
const TREND_H: f64 = 48.0;
const TREND_PAD_X: f64 = 6.0;
const TREND_TOP: f64 = 6.0;
const TREND_SPAN: f64 = 36.0;
const TREND_DOT_R: f64 = 3.6;

/// One concentric telemetry ring in a 100 × 100 SVG viewbox.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GaugeRing {
    pub measured: bool,
    pub value: String,
    pub path: String,
}

/// Three concentric telemetry rings (outer score, middle decoupling, inner propagation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MultiRingGauge {
    pub level: i32,
    pub score: GaugeRing,
    pub decoupling: GaugeRing,
    pub propagation: GaugeRing,
}

/// One cell of the miniature DSM heatmap (`row`, `col` in `0..packages.len()`).
#[derive(Debug, Clone, PartialEq)]
pub struct DsmCell {
    pub row: usize,
    pub col: usize,
    pub count: u64,
    pub intensity: f32,
    pub diagonal: bool,
    pub cyclic: bool,
}

/// Miniature DSM heatmap plus honest full-matrix totals.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DsmMiniature {
    pub total_packages: usize,
    pub back_edges: usize,
    pub cycle_groups: usize,
    pub truncated: bool,
    pub packages: Vec<String>,
    pub cells: Vec<DsmCell>,
}

/// Architecture score trend geometry in a 250 × 48 SVG viewbox.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrendArea {
    pub has_trend: bool,
    pub show_git_cta: bool,
    pub area_path: String,
    pub line_path: String,
    pub dot_path: String,
    pub end_x: f32,
    pub end_y: f32,
    pub delta: String,
    pub rising: bool,
    pub from_date: String,
    pub to_date: String,
    pub snapshot_count: usize,
}

/// Clockwise SVG arc in a 100 × 100 viewbox centered at `(50, 50)` with radius `r`.
fn arc(r: f64, share: f64) -> String {
    let share = share.clamp(0.0, 1.0);
    if share <= 0.0 {
        return String::new();
    }
    let top = 50.0 - r;
    if share >= 1.0 {
        let bot = 50.0 + r;
        return format!("M 50 {top} A {r} {r} 0 1 1 50 {bot} A {r} {r} 0 1 1 50 {top}");
    }
    let angle = share * std::f64::consts::TAU;
    let x = 50.0 + r * angle.sin();
    let y = 50.0 - r * angle.cos();
    let large = u8::from(share > 0.5);
    format!("M 50 {top} A {r} {r} 0 {large} 1 {x:.2} {y:.2}")
}

/// Build the 3-ring telemetry gauge; unmeasured or non-finite values stay empty.
pub fn build_gauge(kpis: Option<&ReviewKpis>, locale: Locale) -> MultiRingGauge {
    let Some(k) = kpis else {
        return MultiRingGauge::default();
    };
    let (score, health_level) = match k.health.as_ref() {
        Some(h) => match h.score.filter(|s| s.is_finite()) {
            Some(s) => (
                GaugeRing {
                    measured: true,
                    value: locale.dec(s, 1),
                    path: arc(OUTER_RADIUS, s / 100.0),
                },
                level(h.level),
            ),
            None => (GaugeRing::default(), 0),
        },
        None => (GaugeRing::default(), 0),
    };
    let decoupling = k
        .decoupling_level
        .as_ref()
        .map(|d| d.dl)
        .filter(|v| v.is_finite())
        .map_or_else(GaugeRing::default, |dl| GaugeRing {
            measured: true,
            value: locale.pct(dl * 100.0, 1),
            path: arc(MID_RADIUS, dl),
        });
    let propagation = k
        .system_propagation_cost
        .as_ref()
        .map(|p| p.pc)
        .filter(|v| v.is_finite())
        .map_or_else(GaugeRing::default, |pc| GaugeRing {
            measured: true,
            value: locale.pct(pc * 100.0, 1),
            path: arc(INNER_RADIUS, pc),
        });
    MultiRingGauge {
        level: health_level,
        score,
        decoupling,
        propagation,
    }
}

/// Source of a [`DsmMiniature`] for [`fill`]: either a precomputed cache
/// (zero-cost on every 60fps `view::push` frame) or a [`Graph`] (built on
/// demand in unit tests).
pub trait BentoDsm {
    fn as_dsm(&self, project: &str) -> Cow<'_, DsmMiniature>;
}

impl BentoDsm for DsmMiniature {
    fn as_dsm(&self, _project: &str) -> Cow<'_, DsmMiniature> {
        Cow::Borrowed(self)
    }
}

impl BentoDsm for Graph {
    fn as_dsm(&self, project: &str) -> Cow<'_, DsmMiniature> {
        let tree = Tree::from_graph(self);
        Cow::Owned(build_dsm(&tree, None, project))
    }
}

struct PackageGraph {
    incoming: Vec<usize>,
    outgoing: Vec<usize>,
    edges: Vec<(usize, usize)>,
}

/// Full-matrix package degrees and distinct directed cross-package edges `(from, to)`.
fn package_graph(matrix: &Matrix, pkg_cols: &[(usize, usize, &str)]) -> PackageGraph {
    let n = pkg_cols.len();
    let mut pkg_pos = vec![None; matrix.columns.len()];
    for (pos, &(col_idx, _, _)) in pkg_cols.iter().enumerate() {
        pkg_pos[col_idx] = Some(pos);
    }
    let (mut incoming, mut outgoing) = (vec![0usize; n], vec![0usize; n]);
    let mut edges = Vec::new();
    for (r, &(_, node_idx, _)) in pkg_cols.iter().enumerate() {
        let Some(row) = matrix.cells.get(&node_idx) else {
            continue;
        };
        for (&col_idx, cell) in row {
            if cell.count == 0 {
                continue;
            }
            if let Some(c) = pkg_pos[col_idx]
                && r != c
            {
                outgoing[r] += 1;
                incoming[c] += 1;
                edges.push((r, c));
            }
        }
    }
    PackageGraph {
        incoming,
        outgoing,
        edges,
    }
}

/// Partition packages into strongly connected components (members sorted by
/// name ascending) and map each package index to its SCC id.
fn package_sccs(
    pkg_cols: &[(usize, usize, &str)],
    edges: &[(usize, usize)],
) -> (Vec<Vec<usize>>, Vec<usize>) {
    let n = pkg_cols.len();
    let groups: Vec<Vec<usize>> = crate::tree_order::scc(n, edges.iter().copied())
        .into_iter()
        .map(|mut members| {
            members.sort_by(|&a, &b| pkg_cols[a].2.cmp(pkg_cols[b].2).then(a.cmp(&b)));
            members
        })
        .collect();
    let mut comp = vec![0usize; n];
    for (cid, members) in groups.iter().enumerate() {
        for &m in members {
            comp[m] = cid;
        }
    }
    (groups, comp)
}

/// Deterministic reverse-topological SCC order (dependencies before dependents,
/// alphabetical tie-break) so every clean acyclic dependency lands in the lower
/// triangle (`r > c`) and only intra-cycle feedback edges land above (`r < c`).
fn topo_order(
    pkg_cols: &[(usize, usize, &str)],
    groups: &[Vec<usize>],
    comp: &[usize],
    edges: &[(usize, usize)],
) -> Vec<usize> {
    let g_count = groups.len();
    let mut out_deps = vec![0usize; g_count];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); g_count];
    let mut seen = HashSet::with_capacity(edges.len());
    for &(u, v) in edges {
        let (gu, gv) = (comp[u], comp[v]);
        if gu != gv && seen.insert((gv, gu)) {
            out_deps[gu] += 1;
            dependents[gv].push(gu);
        }
    }
    let key = |g: usize| (pkg_cols[groups[g][0]].2, groups[g][0], g);
    let mut ready: BTreeSet<(&str, usize, usize)> = (0..g_count)
        .filter(|&g| out_deps[g] == 0)
        .map(key)
        .collect();
    let mut order = Vec::with_capacity(pkg_cols.len());
    while let Some((_, _, g)) = ready.pop_first() {
        order.extend_from_slice(&groups[g]);
        for &dep in &dependents[g] {
            out_deps[dep] -= 1;
            if out_deps[dep] == 0 {
                ready.insert(key(dep));
            }
        }
    }
    order
}

/// Choose all packages if `<= 8`, else Top 8 by `(incident desc, outgoing desc, name asc)`
/// while keeping their full-matrix topological SCC ordering (`pos_of`).
fn select_packages(
    pkg_cols: &[(usize, usize, &str)],
    order: &[usize],
    pos_of: &[usize],
    incoming: &[usize],
    outgoing: &[usize],
) -> Vec<usize> {
    if order.len() <= DSM_MAX_PACKAGES {
        return order.to_vec();
    }
    let mut indices: Vec<usize> = (0..pkg_cols.len()).collect();
    indices.sort_by(|&a, &b| {
        let inc_a = incoming[a] + outgoing[a];
        let inc_b = incoming[b] + outgoing[b];
        inc_b
            .cmp(&inc_a)
            .then_with(|| outgoing[b].cmp(&outgoing[a]))
            .then_with(|| pkg_cols[a].2.cmp(pkg_cols[b].2))
    });
    indices.truncate(DSM_MAX_PACKAGES);
    indices.sort_by_key(|&i| pos_of[i]);
    indices
}

/// Build the `K × K` miniature cells with normalized intensity and cycle markers.
fn build_cells(
    matrix: &Matrix,
    pkg_cols: &[(usize, usize, &str)],
    selected: &[usize],
    scc: &[usize],
) -> Vec<DsmCell> {
    let k = selected.len();
    let count_at = |r: usize, c: usize| -> u64 {
        matrix
            .cells
            .get(&pkg_cols[selected[r]].1)
            .and_then(|row| row.get(&pkg_cols[selected[c]].0))
            .map_or(0, |cell| cell.count)
    };
    let mut max_count = 0u64;
    for r in 0..k {
        for c in 0..k {
            if r != c {
                max_count = max_count.max(count_at(r, c));
            }
        }
    }
    let denom = (max_count as f64).ln_1p();
    let mut cells = Vec::with_capacity(k * k);
    for r in 0..k {
        for c in 0..k {
            let diagonal = r == c;
            let count = count_at(r, c);
            let intensity = if diagonal || count == 0 || denom <= 0.0 {
                0.0
            } else {
                (((count as f64).ln_1p() / denom) as f32).clamp(0.22, 1.0)
            };
            let cyclic = !diagonal && count > 0 && scc[selected[r]] == scc[selected[c]];
            cells.push(DsmCell {
                row: r,
                col: c,
                count,
                intensity,
                diagonal,
                cyclic,
            });
        }
    }
    cells
}

/// Build the DSM coupling heatmap miniature from one [`Matrix::build`] pass.
pub fn build_dsm(tree: &Tree, scope: Option<usize>, project: &str) -> DsmMiniature {
    let matrix = Matrix::build(tree, scope, project);
    let pkg_cols: Vec<(usize, usize, &str)> = matrix
        .columns
        .iter()
        .enumerate()
        .filter_map(|(col_idx, col)| match col.target {
            Target::Package(node_idx) => Some((col_idx, node_idx, col.name.as_str())),
            Target::Direct | Target::Outside => None,
        })
        .collect();
    let total_packages = pkg_cols.len();
    let cycle_groups = matrix.cycles.len();
    if total_packages == 0 {
        return DsmMiniature {
            total_packages: 0,
            back_edges: 0,
            cycle_groups,
            truncated: false,
            packages: Vec::new(),
            cells: Vec::new(),
        };
    }
    let graph = package_graph(&matrix, &pkg_cols);
    let (groups, scc) = package_sccs(&pkg_cols, &graph.edges);
    let order = topo_order(&pkg_cols, &groups, &scc, &graph.edges);
    let mut pos_of = vec![0usize; total_packages];
    for (pos, &orig) in order.iter().enumerate() {
        pos_of[orig] = pos;
    }
    let back_edges = graph
        .edges
        .iter()
        .filter(|&&(u, v)| pos_of[u] < pos_of[v])
        .count();
    let selected = select_packages(&pkg_cols, &order, &pos_of, &graph.incoming, &graph.outgoing);
    let packages = selected
        .iter()
        .map(|&i| pkg_cols[i].2.to_string())
        .collect();
    let cells = build_cells(&matrix, &pkg_cols, &selected, &scc);
    DsmMiniature {
        total_packages,
        back_edges,
        cycle_groups,
        truncated: total_packages > DSM_MAX_PACKAGES,
        packages,
        cells,
    }
}

/// Build the overview [`DsmMiniature`] once from a [`Graph`] (worker-thread cache path).
pub fn build_dsm_for_graph(graph: &Graph) -> DsmMiniature {
    let tree = Tree::from_graph(graph);
    build_dsm(&tree, None, "")
}

/// Closed SVG circle path centered at `(cx, cy)` with radius `r`.
fn dot_path(cx: f64, cy: f64, r: f64) -> String {
    let (top, bot) = (cy - r, cy + r);
    format!(
        "M {cx:.1} {top:.1} A {r:.1} {r:.1} 0 1 1 {cx:.1} {bot:.1} A {r:.1} {r:.1} 0 1 1 {cx:.1} {top:.1} Z"
    )
}

/// Build the closed area path, stroke path, endpoint dot, and delta from score snapshots.
pub fn build_trend(points: &[Point], locale: Locale) -> TrendArea {
    let valid: Vec<Point> = points
        .iter()
        .copied()
        .filter(|p| p.score.is_finite())
        .collect();
    if valid.len() < 2 {
        return TrendArea {
            has_trend: false,
            show_git_cta: true,
            snapshot_count: valid.len(),
            ..Default::default()
        };
    }
    let (first, last) = (valid[0], valid[valid.len() - 1]);
    let (min, max) = valid.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
        (lo.min(p.score), hi.max(p.score))
    });
    let step = (TREND_W - 2.0 * TREND_PAD_X) / (valid.len() - 1) as f64;
    let map_y = |score: f64| {
        if max > min {
            TREND_TOP + (1.0 - (score - min) / (max - min)) * TREND_SPAN
        } else {
            TREND_H / 2.0
        }
    };
    let coords: Vec<(f64, f64)> = valid
        .iter()
        .enumerate()
        .map(|(i, p)| (TREND_PAD_X + i as f64 * step, map_y(p.score)))
        .collect();
    let line_path = coords
        .iter()
        .enumerate()
        .map(|(i, (x, y))| {
            let cmd = if i == 0 { 'M' } else { 'L' };
            format!("{cmd} {x:.1} {y:.1}")
        })
        .collect::<Vec<_>>()
        .join(" ");
    let (start_x, _) = coords[0];
    let (end_x, end_y) = coords[coords.len() - 1];
    let area_path = format!("{line_path} L {end_x:.1} {TREND_H:.1} L {start_x:.1} {TREND_H:.1} Z");
    let diff = last.score - first.score;
    TrendArea {
        has_trend: true,
        show_git_cta: false,
        area_path,
        line_path,
        dot_path: dot_path(end_x, end_y, TREND_DOT_R),
        end_x: end_x as f32,
        end_y: end_y as f32,
        delta: signed(locale, diff, 1),
        rising: diff >= 0.0,
        from_date: date(first.timestamp),
        to_date: date(last.timestamp),
        snapshot_count: valid.len(),
    }
}

/// Populate `m.bento` for both `Mode::Services` and `Mode::Architecture`
/// using a precomputed [`DsmMiniature`] (zero per-frame matrix rebuilds).
pub fn fill_with_dsm(
    m: &mut StartModel,
    old: &StartModel,
    dsm: &DsmMiniature,
    glance: &Glance,
    locale: Locale,
) {
    let gauge = build_gauge(glance.kpis.as_ref(), locale);
    let trend = build_trend(&glance.history, locale);
    m.bento = StartBentoData {
        shown: true,
        score_measured: gauge.score.measured,
        score_value: gauge.score.value.into(),
        score_ring: gauge.score.path.into(),
        score_level: gauge.level,
        decoupling_measured: gauge.decoupling.measured,
        decoupling_value: gauge.decoupling.value.into(),
        decoupling_ring: gauge.decoupling.path.into(),
        propagation_measured: gauge.propagation.measured,
        propagation_value: gauge.propagation.value.into(),
        propagation_ring: gauge.propagation.path.into(),
        dsm_size: dsm.packages.len() as i32,
        dsm_total_packages: dsm.total_packages as i32,
        dsm_back_edges: dsm.back_edges as i32,
        dsm_cycle_groups: dsm.cycle_groups as i32,
        dsm_truncated: dsm.truncated,
        dsm_labels: sync_rows(
            &old.bento.dsm_labels,
            dsm.packages.iter().map(|s| SharedString::from(s.as_str())),
        ),
        dsm_cells: sync_rows(
            &old.bento.dsm_cells,
            dsm.cells.iter().map(|c| StartBentoCell {
                row: c.row as i32,
                col: c.col as i32,
                count: i32::try_from(c.count).unwrap_or(i32::MAX),
                intensity: c.intensity,
                diagonal: c.diagonal,
                cyclic: c.cyclic,
            }),
        ),
        trend_has_data: trend.has_trend,
        trend_show_cta: trend.show_git_cta,
        trend_area: trend.area_path.into(),
        trend_line: trend.line_path.into(),
        trend_dot: trend.dot_path.into(),
        trend_end_x: trend.end_x,
        trend_end_y: trend.end_y,
        trend_delta: trend.delta.into(),
        trend_rising: trend.rising,
        trend_from: trend.from_date.into(),
        trend_to: trend.to_date.into(),
        trend_snapshots: trend.snapshot_count as i32,
        history_running: glance.history_running,
        history_status: glance.history_status.as_str().into(),
    };
}

/// Populate `m.bento` for both `Mode::Services` and `Mode::Architecture`.
/// Accepts a cached [`DsmMiniature`] (used by `view::push`) or a [`Graph`] (tests).
pub fn fill(
    m: &mut StartModel,
    old: &StartModel,
    dsm: &impl BentoDsm,
    glance: &Glance,
    project: &str,
    locale: Locale,
) {
    let dsm = dsm.as_dsm(project);
    fill_with_dsm(m, old, &dsm, glance, locale);
}
