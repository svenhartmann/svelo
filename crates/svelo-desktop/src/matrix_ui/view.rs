//! Slint bindings, pane synchronization, and model projection for the Matrix view.

use std::collections::BTreeSet;
use std::rc::Rc;

use slint::{Model, SharedString, VecModel};

use super::state::{
    MatrixState, PAGE, badges, column_parts, count, cycle_path, evidence_entries, label,
    marked_row, row_parents,
};
use crate::documents::with_store;
use crate::format::Locale;
use crate::instances::{self, Instance};
use crate::kpi::{self, Value};
use crate::matrix::{Column, Matrix, MatrixRow, Target};
use crate::model_sync::sync_rows;
use crate::panes::Layout;
use crate::tab_support::{self, Texts, model};
use crate::ui::{AppWindow, MatrixColumn, MatrixData, MatrixRowItem};

thread_local! {
    /// Per pane: the data of the Matrix it shows.
    static PANES: Rc<VecModel<MatrixData>> = Rc::new(VecModel::default());
}

impl Instance for MatrixState {
    fn show(&mut self, ui: &AppWindow, pane: usize, id: u32) {
        let rows = self.visible_rows();
        let old = PANES.with(|m| m.row_data(pane)).unwrap_or_default();
        let row = data(ui, self, &rows, id, &old);
        PANES.with(|m| instances::set_row(m, pane, row));
    }
}

/// Bind the per-pane Matrix models to the window.
pub(super) fn attach(ui: &AppWindow) {
    ui.set_matrix_panes(PANES.with(|m| m.clone()).into());
}

/// Build, drop and show the active document's Matrices for `layout`; a
/// tab's node is its scope.
pub(super) fn sync(ui: &AppWindow, layout: &Layout) -> Vec<u32> {
    let Some(analysis) = with_store(|s| s.active()?.analysis.clone()) else {
        return Vec::new();
    };
    let tree = tab_support::tree(&analysis.loaded());
    let project = ui.get_project().to_string();
    instances::sync(ui, layout, "dsm", &tree, |_, node| {
        let mut m = MatrixState::new(tree.clone(), project.clone());
        if let Some(n) = node.filter(|n| m.scopes.contains(n)) {
            m.set_scope(Some(n));
        }
        Some(m)
    })
}

fn max_off_diagonal_count(mx: &Matrix, shown: &[&MatrixRow]) -> u64 {
    let mut best = 0u64;
    for r in shown {
        let own = mx.owner.get(&r.node).copied();
        let Some(row) = mx.cells.get(&r.node) else {
            continue;
        };
        for (&col, cell) in row {
            if Some(col) != own {
                best = best.max(cell.count);
            }
        }
    }
    best
}

fn heatmap_intensity(count: u64, own: bool, denom: f64) -> f32 {
    if own || count == 0 || denom <= 0.0 {
        return 0.0;
    }
    (((count as f64).ln_1p() / denom) as f32).clamp(0.22, 1.0)
}

fn is_cyclic_cell(mx: &Matrix, node: usize, own: Option<usize>, col: usize, count: u64) -> bool {
    if count == 0 || Some(col) == own {
        return false;
    }
    let Target::Package(col_node) = mx.columns[col].target else {
        return false;
    };
    let shared_cycle = mx
        .badges
        .get(&node)
        .zip(mx.badges.get(&col_node))
        .is_some_and(|(row_cycles, col_cycles)| row_cycles.iter().any(|c| col_cycles.contains(c)));
    let reverse_edge = own.is_some_and(|own_col| {
        mx.cells
            .get(&col_node)
            .and_then(|rev| rev.get(&own_col))
            .is_some_and(|cell| cell.count > 0)
    });
    shared_cycle || reverse_edge
}

pub(super) fn row_items(
    m: &MatrixState,
    rows: &[MatrixRow],
    locale: Locale,
    old_rows: &slint::ModelRc<MatrixRowItem>,
) -> Vec<MatrixRowItem> {
    let mx = &m.matrix;
    let path: BTreeSet<usize> = m
        .cycle
        .map(|c| mx.cycles[c].path.iter().copied().collect())
        .unwrap_or_default();
    let shown: Vec<_> = rows.iter().skip(m.page * PAGE).take(PAGE).collect();
    let parents = row_parents(&shown);
    let denom = (max_off_diagonal_count(mx, &shown) as f64).ln_1p();
    shown
        .into_iter()
        .zip(parents)
        .enumerate()
        .map(|(i, (r, parent))| {
            let n = &m.tree.nodes[r.node];
            let own = mx.owner.get(&r.node).copied();
            let cells = mx.cells.get(&r.node);
            let cell_values = (0..mx.columns.len()).map(|c| {
                cells
                    .and_then(|row| row.get(&c))
                    .map(|cell| count(locale, cell.count as usize, cell.exact))
                    .unwrap_or_default()
                    .into()
            });
            let cell_intensities = (0..mx.columns.len()).map(|c| {
                let cnt = cells.and_then(|row| row.get(&c)).map_or(0, |x| x.count);
                heatmap_intensity(cnt, Some(c) == own, denom)
            });
            let cell_cyclics = (0..mx.columns.len()).map(|c| {
                let cnt = cells.and_then(|row| row.get(&c)).map_or(0, |x| x.count);
                is_cyclic_cell(mx, r.node, own, c, cnt)
            });
            let prev = old_rows.row_data(i);
            let (cells_model, intensity_model, cyclic_model) = match prev {
                Some(p) => (
                    sync_rows(&p.cells, cell_values),
                    sync_rows(&p.cell_intensity, cell_intensities),
                    sync_rows(&p.cell_cyclic, cell_cyclics),
                ),
                None => (
                    model(cell_values),
                    model(cell_intensities),
                    model(cell_cyclics),
                ),
            };
            MatrixRowItem {
                node: r.node as i32,
                label: label(m, r).into(),
                path: n.name.clone().into(),
                depth: r.depth as i32,
                package: !n.file,
                expanded: m.expanded.contains(&r.node) || !m.query.trim().is_empty() || m.only,
                in_cycle_path: path.contains(&r.node),
                marked: m.marked == Some(r.node),
                badges: badges(mx, r.node).into(),
                own_col: own.map_or(-1, |c| c as i32),
                parent,
                cells: cells_model,
                cell_intensity: intensity_model,
                cell_cyclic: cyclic_model,
            }
        })
        .collect()
}

/// Everything the Matrix view of tab `id` shows of `m`, in the models of
/// `old` (what its pane showed before), changed in place.
fn data(
    ui: &AppWindow,
    m: &MatrixState,
    rows: &[MatrixRow],
    id: u32,
    old: &MatrixData,
) -> MatrixData {
    let texts = Texts::of(ui);
    let mx = &m.matrix;
    let records = if mx.total_exact {
        Value::Count(mx.total as usize)
    } else {
        Value::AtLeast(mx.total as usize)
    };
    let mut scopes = vec![SharedString::from(texts.t("Project overview"))];
    scopes.extend(
        m.scopes
            .iter()
            .map(|&s| m.tree.nodes[s].name.as_str().into()),
    );
    let mut cycles = vec![SharedString::from(texts.t("All dependencies"))];
    cycles.extend(
        mx.cycles
            .iter()
            .map(|c| SharedString::from(format!("{} · {}", c.id, c.members.len()))),
    );
    // Position 0 of both lists is "Project overview" / "All dependencies".
    let scope = m
        .scope
        .and_then(|s| m.scopes.iter().position(|&n| n == s))
        .map_or(0, |i| i + 1);
    let (title, lines) = evidence(m, texts.locale()).unwrap_or_default();
    MatrixData {
        id: id as i32,
        columns: sync_rows(&old.columns, mx.columns.iter().map(|c| column(m, c))),
        rows: sync_rows(&old.rows, row_items(m, rows, texts.locale(), &old.rows)),
        kpis: sync_rows(
            &old.kpis,
            [
                kpi::MATRIX_FILES.item(&texts, mx.files),
                kpi::DEPENDENCY_EVIDENCE.item(&texts, records),
                kpi::FILE_CYCLE_GROUPS.item(&texts, mx.cycles.len()),
            ],
        ),
        row_start: (m.page * PAGE) as i32,
        row_total: rows.len() as i32,
        scopes: sync_rows(&old.scopes, scopes),
        cycle_options: sync_rows(&old.cycle_options, cycles),
        scope_index: scope as i32,
        cycle_index: m.cycle.map_or(0, |c| c + 1) as i32,
        query: m.query.as_str().into(),
        only: m.only,
        evidence: sync_rows(&old.evidence, lines),
        evidence_title: title.into(),
        cycle_path: cycle_path(m).into(),
        marked_row: marked_row(m, rows),
    }
}

/// A column: a package labelled as its top row, the label's last segment
/// over the rest (the context); the full path for the tooltip.
pub(super) fn column(m: &MatrixState, c: &Column) -> MatrixColumn {
    let (label, context, kind) = column_parts(m, c);
    MatrixColumn {
        label: label.into(),
        context: context.into(),
        path: c.name.as_str().into(),
        kind,
    }
}

/// Title and list of the open cell; `None` when no cell with
/// dependencies is open.
pub(super) fn evidence(m: &MatrixState, locale: Locale) -> Option<(String, Vec<SharedString>)> {
    let (title, lines) = evidence_entries(m, locale)?;
    Some((title, lines.into_iter().map(SharedString::from).collect()))
}

#[cfg(test)]
mod heatmap_tests {
    use super::*;

    #[test]
    fn row_items_populate_normalized_heatmap_intensity_and_cyclic_flags() {
        let mut m = MatrixState::new(Rc::new(crate::matrix::tests::tree()), "p".into());
        let rows = m.visible_rows();
        let items = row_items(&m, &rows, Locale::En, &slint::ModelRc::default());
        assert!(!items.is_empty(), "matrix rows must be populated");
        let mut saw_positive = false;
        for row in &items {
            assert_eq!(row.cell_intensity.row_count(), row.cells.row_count());
            assert_eq!(row.cell_cyclic.row_count(), row.cells.row_count());
            for col in 0..row.cells.row_count() {
                let text = row.cells.row_data(col).unwrap_or_default();
                let intensity = row.cell_intensity.row_data(col).unwrap_or_default();
                let cyclic = row.cell_cyclic.row_data(col).unwrap_or_default();
                let own = col as i32 == row.own_col;
                if text.is_empty() || own {
                    assert_eq!(intensity, 0.0, "empty/diagonal cells stay intensity 0");
                    assert!(!cyclic, "empty/diagonal cells are not cyclic");
                } else {
                    assert!(
                        (0.22..=1.0).contains(&intensity),
                        "off-diagonal intensity out of range: {intensity}"
                    );
                    saw_positive = true;
                }
            }
        }
        assert!(saw_positive, "expected at least one off-diagonal coupling");
    }
}
