//! Matrix view state, filtering, projection helpers, and export input.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use svelo_engine::core::NodeId;

use super::names;
use crate::export::GraphInput;
use crate::follow::{self, Nav};
use crate::format::Locale;
use crate::instances;
use crate::matrix::{Column, Matrix, MatrixRow, Target};
use crate::tree::{Sort, Tree};
use crate::tree_nav;
use crate::view_export;

/// Rows per page, as the web viewer's matrix.
pub(super) const PAGE: usize = 120;
/// Evidence edges listed at most for one cell.
const EVIDENCE: usize = 40;

pub struct MatrixState {
    /// Shared with the other views of the same document.
    pub(super) tree: Rc<Tree>,
    pub(super) project: String,
    /// `None`: project overview; else a package node.
    pub(super) scope: Option<usize>,
    /// Package nodes offered as scopes, sorted by name.
    pub(super) scopes: Vec<usize>,
    pub(super) matrix: Matrix,
    /// Labels of the top rows (and their columns), see `names`.
    pub(super) labels: BTreeMap<usize, String>,
    /// Full-graph node id → node index, for the evidence of a cell.
    pub(super) index: BTreeMap<NodeId, usize>,
    pub(super) expanded: BTreeSet<usize>,
    pub(super) query: String,
    pub(super) cycle: Option<usize>,
    pub(super) only: bool,
    pub(super) page: usize,
    pub(super) evidence: Option<(usize, usize)>,
    /// The node revealed from the pane beside the matrix, highlighted.
    pub(super) marked: Option<usize>,
}

impl MatrixState {
    pub(super) fn new(tree: Rc<Tree>, project: String) -> Self {
        let mut scopes: Vec<usize> = (0..tree.nodes.len())
            .filter(|&n| !tree.nodes[n].file)
            .collect();
        scopes.sort_by(|&a, &b| tree.nodes[a].name.cmp(&tree.nodes[b].name));
        let matrix = Matrix::build(&tree, None, &project);
        MatrixState {
            labels: names::root_labels(&tree, &matrix.roots),
            index: (tree.full.nodes.iter().enumerate())
                .map(|(i, n)| (n.id, i))
                .collect(),
            tree,
            project,
            scope: None,
            scopes,
            matrix,
            expanded: BTreeSet::new(),
            query: String::new(),
            cycle: None,
            only: false,
            page: 0,
            evidence: None,
            marked: None,
        }
    }

    /// The rows the filters leave; keeps `page` within them, so paging
    /// back works after a toggle, search or scope shrank the list.
    pub(super) fn visible_rows(&mut self) -> Vec<MatrixRow> {
        let rows = self.matrix.rows(
            &self.tree,
            &self.expanded,
            &self.query,
            self.cycle,
            self.only,
        );
        self.page = self.page.min(rows.len().div_ceil(PAGE).max(1) - 1);
        rows
    }

    /// Show `node` (a tree node, as the Graph's): leave a scope that does
    /// not hold it, drop filters, open its packages, page to its row and
    /// mark it.
    pub fn reveal(&mut self, node: usize) {
        if node >= self.tree.nodes.len() {
            return;
        }
        if self.scope.is_some() && !self.matrix.included.contains(&node) {
            self.set_scope(None);
        }
        self.query.clear();
        self.only = false;
        let mut cur = self.tree.nodes[node].parent;
        while let Some(p) = cur {
            self.expanded.insert(p);
            cur = self.tree.nodes[p].parent;
        }
        self.marked = Some(node);
        let rows = self.visible_rows();
        if let Some(i) = rows.iter().position(|r| r.node == node) {
            self.page = i / PAGE;
        }
    }

    pub(super) fn set_scope(&mut self, scope: Option<usize>) {
        self.scope = scope;
        self.matrix = Matrix::build(&self.tree, scope, &self.project);
        self.labels = names::root_labels(&self.tree, &self.matrix.roots);
        self.expanded.clear();
        self.cycle = None;
        self.only = false;
        self.page = 0;
        self.evidence = None;
        self.marked = None;
    }

    /// Where the matrix stands, for "Follow left": scope, open packages,
    /// the row of the open cell.
    pub(super) fn marks(&self) -> follow::Marks {
        follow::Marks {
            scope: self.scope,
            open: self.expanded.clone(),
            selected: self.evidence.map(|(row, _)| row),
        }
    }

    /// The packages a following tree view opens on a new pair: also those
    /// the matrix skips, which `marks` leaves out so a scope change
    /// reports no closes.
    pub(super) fn shown_open(&self) -> BTreeSet<String> {
        let mut marks = self.marks();
        marks.open.extend(self.matrix.shown_open(&self.tree));
        follow::marks_open(&self.tree, &marks)
    }

    /// "Follow left": do what the left pane did. A scope the matrix does
    /// not offer (a file) is revealed instead.
    pub fn follow(&mut self, nav: &Nav) {
        let node = |name: &str| instances::node_named(&self.tree, name);
        match nav {
            Nav::Scope(None) => self.set_scope(None),
            Nav::Scope(Some(name)) => match node(name) {
                Some(n) if self.scopes.contains(&n) => self.set_scope(Some(n)),
                Some(n) => self.reveal(n),
                None => {}
            },
            Nav::Expand { open, close } => {
                let (open, close): (Vec<_>, Vec<_>) = (
                    open.iter().filter_map(|n| node(n)).collect(),
                    close.iter().filter_map(|n| node(n)).collect(),
                );
                self.expanded.extend(open);
                for n in close {
                    self.expanded.remove(&n);
                }
            }
            // The scope package itself is no row of its matrix: keep it.
            Nav::Select(name) => {
                if let Some(n) = node(name).filter(|&n| Some(n) != self.scope) {
                    self.reveal(n);
                }
            }
        }
    }

    /// The export's input: every row of the scope at the open packages
    /// (all pages, no search) and every link between them, as the web
    /// exports the complete matrix scope.
    pub fn export_input(&self) -> GraphInput {
        let rows: BTreeSet<usize> = self
            .matrix
            .rows(&self.tree, &self.expanded, "", None, false)
            .iter()
            .map(|r| r.node)
            .collect();
        // The tree view shows a matrix row once its ancestors are open.
        let mut open = self.expanded.clone();
        for &row in &rows {
            let mut cur = self.tree.nodes[row].parent;
            while let Some(n) = cur {
                open.insert(n);
                cur = self.tree.nodes[n].parent;
            }
        }
        let view = self.tree.view_sorted(&open, Sort::Alphabetical);
        let links: Vec<usize> = (0..view.links.len()).collect();
        let keep = |r: usize| rows.contains(&view.rows[r].node);
        let mut input = view_export::tree_input(&self.tree, &view, &links, keep);
        input.project = self.project.clone();
        input.matrix = true;
        input.filters.reference = self.marked.map(|n| self.tree.nodes[n].name.clone());
        input
    }
}

/// Choosing a cycle opens its members' ancestors, as the web viewer does.
pub(super) fn choose_cycle(m: &mut MatrixState, cycle: Option<usize>) {
    m.query.clear();
    m.cycle = cycle.filter(|&c| c < m.matrix.cycles.len());
    if m.cycle.is_none() {
        m.only = false;
    }
    m.evidence = None;
    if let Some(c) = m.cycle {
        for &member in &m.matrix.cycles[c].members {
            let mut cur = m.tree.nodes[member].parent;
            while let Some(p) = cur {
                m.expanded.insert(p);
                cur = m.tree.nodes[p].parent;
            }
        }
    }
}

/// A matrix count; `≥` marks one the analysis cut off.
pub(super) fn count(locale: Locale, n: usize, exact: bool) -> String {
    let n = i64::try_from(n).unwrap_or(i64::MAX);
    if exact {
        locale.int(n)
    } else {
        locale.lower_bound(n)
    }
}

/// A top row's label (unique among them), else the node's own segment.
pub(super) fn label(m: &MatrixState, r: &MatrixRow) -> String {
    let own = || m.tree.nodes[r.node].label.clone();
    if r.depth > 0 {
        return own();
    }
    m.labels.get(&r.node).cloned().unwrap_or_else(own)
}

/// Label, context, and kind for a matrix column.
pub(super) fn column_parts(m: &MatrixState, c: &Column) -> (String, String, i32) {
    let name = c.name.as_str();
    match c.target {
        Target::Package(p) => {
            let label = label(m, &MatrixRow { node: p, depth: 0 });
            match label.rsplit_once('/') {
                Some((ctx, last)) => (last.to_string(), ctx.to_string(), 0),
                None => (label, String::new(), 0),
            }
        }
        Target::Direct => (name.to_string(), String::new(), 1),
        Target::Outside => (String::new(), String::new(), 2),
    }
}

pub(super) fn badges(mx: &Matrix, node: usize) -> String {
    let Some(set) = mx.badges.get(&node) else {
        return String::new();
    };
    let ids: Vec<&str> = set
        .iter()
        .take(3)
        .map(|&c| mx.cycles[c].id.as_str())
        .collect();
    let more = if set.len() > 3 {
        format!(" +{}", set.len() - 3)
    } else {
        String::new()
    };
    format!("{}{more}", ids.join(" "))
}

pub(super) fn cycle_path(m: &MatrixState) -> String {
    let Some(c) = m.cycle.map(|c| &m.matrix.cycles[c]) else {
        return String::new();
    };
    let steps: Vec<&str> = c
        .path
        .iter()
        .map(|&n| m.tree.nodes[n].label.as_str())
        .collect();
    format!("{} · {} · {}", c.id, c.path.len() - 1, steps.join(" → "))
}

/// The marked row's index on the shown page, for the view to scroll to.
pub(super) fn marked_row(m: &MatrixState, rows: &[MatrixRow]) -> i32 {
    let shown = rows.iter().skip(m.page * PAGE).take(PAGE);
    let marked = shown.into_iter().position(|r| m.marked == Some(r.node));
    marked.map_or(-1, |i| i as i32)
}

/// Parent row indices for the visible matrix rows.
pub(super) fn row_parents(rows: &[&MatrixRow]) -> Vec<i32> {
    let depths: Vec<i32> = rows.iter().map(|r| r.depth as i32).collect();
    tree_nav::parents(&depths)
}

/// Title and lines of the open cell; `None` when no cell with dependencies is open.
pub(super) fn evidence_entries(m: &MatrixState, locale: Locale) -> Option<(String, Vec<String>)> {
    let (row, col) = m.evidence?;
    let cell = m.matrix.cells.get(&row)?.get(&col)?;
    let name = |n: usize| m.tree.nodes[n].name.as_str();
    let full = &m.tree.full;
    let mut lines = Vec::new();
    for &e in cell.edges.iter().take(EVIDENCE) {
        let edge = &full.edges[e];
        let (a, b) = (m.index[&edge.from], m.index[&edge.to]);
        lines.push(format!("{} → {}", name(a), name(b)));
        for r in &edge.refs {
            lines.push(format!("    {}:{}  {}", r.file, r.line, r.raw.trim()));
        }
    }
    let more = cell.edges.len().saturating_sub(EVIDENCE);
    if more > 0 {
        lines.push(format!("… +{more}"));
    }
    let shown = count(locale, cell.count as usize, cell.exact);
    Some((format!("{} · {shown}", name(row)), lines))
}
