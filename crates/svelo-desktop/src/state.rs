//! Graph tab state, independent of Slint: expansion, selection, edge
//! mode, search and the lists derived from them.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use marks::Marks;

use svelo_engine::core::{Finding, FindingKind};

use svelo_engine::core::{ReviewPriority, ReviewReport, ReviewSources};

use crate::tree::{EdgeMode, Lane, Sort, Tree, TreeView};

pub mod marks;

/// Rows Explorer → Review shows at first and adds per "Show next".
pub const REVIEW_PAGE: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub node: usize,
    pub label: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleEntry {
    pub first_node: usize,
    /// Member names, as the group was given.
    pub members: Vec<String>,
    pub label: String,
    pub size: usize,
}

/// A neighbouring row of the selection with the reference count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    pub row: usize,
    pub weight: u64,
}

pub struct GraphState {
    /// Shared with the Matrix tab of the same document.
    pub tree: Rc<Tree>,
    pub expanded: BTreeSet<usize>,
    pub view: TreeView,
    /// Selected tree node (not row: rows move when branches open).
    pub selected: Option<usize>,
    pub mode: EdgeMode,
    /// Sibling order; the web viewer defaults to "By dependencies".
    pub sort: Sort,
    /// Review priority per visible row; `None` for low priority.
    pub priorities: Vec<Option<ReviewPriority>>,
    /// The review of the visible rows (`None` if it failed); its node ids
    /// are row indices.
    pub review: Option<ReviewReport>,
    /// Explorer → Review: only orphan candidates, and how many rows.
    pub review_orphans: bool,
    pub review_limit: usize,
    /// The package the Graph was last opened on (double-click, crumb);
    /// names its tab.
    pub scope: Option<usize>,
    /// 0 tree, 1 network, 2 dependencies.
    pub display: i32,
    /// The explorer's tab: 0 modules, 1 cycles, 2 review.
    pub explorer_tab: i32,
    /// The dependency card (from, to names) whose package-cycle
    /// explanation is open in the Dependencies display.
    pub dep: Option<(String, String)>,
    /// Evidence marked from Services → pattern candidates.
    pub marks: Marks,
    review_sources: ReviewSources,
    entry_points: Vec<String>,
}

impl GraphState {
    #[cfg(test)]
    pub fn new(tree: Tree) -> Self {
        Self::with_review(Rc::new(tree), ReviewSources::default(), Vec::new())
    }

    pub fn with_review(
        tree: Rc<Tree>,
        review_sources: ReviewSources,
        entry_points: Vec<String>,
    ) -> Self {
        let expanded = tree.start_open();
        let mut s = GraphState {
            view: tree.view_sorted(&expanded, Sort::Connections),
            tree,
            expanded,
            selected: None,
            mode: EdgeMode::All,
            sort: Sort::Connections,
            priorities: Vec::new(),
            review: None,
            review_orphans: false,
            review_limit: REVIEW_PAGE,
            scope: None,
            display: 0,
            explorer_tab: 0,
            // Snapshot runs: `SVELO_DESKTOP_DEP=<from>><to>` opens that
            // card's package-cycle explanation.
            dep: cfg!(feature = "snapshot")
                .then(|| std::env::var("SVELO_DESKTOP_DEP").ok())
                .flatten()
                .and_then(|v| v.split_once('>').map(|(a, b)| (a.into(), b.into()))),
            marks: Marks::default(),
            review_sources,
            entry_points,
        };
        s.update_review();
        s
    }

    /// Review the visible rows as the web viewer does (`analyze_review`,
    /// mirrored in `viewer_review.js`), and their priorities. Low
    /// priorities and errors show no badge.
    fn update_review(&mut self) {
        let view = self.view.as_graph(&self.tree);
        self.review = svelo_engine::analysis::analyze_review(
            &self.tree.full,
            &view,
            &self.review_sources,
            &self.entry_points,
        )
        .ok();
        let mut out = vec![None; self.view.rows.len()];
        for m in self.review.iter().flat_map(|r| &r.nodes) {
            if let Some(slot) = out.get_mut(m.node_id.0 as usize)
                && m.priority != ReviewPriority::Low
            {
                *slot = Some(m.priority);
            }
        }
        self.priorities = out;
    }

    fn refresh(&mut self) {
        self.view = self.tree.view_sorted(&self.expanded, self.sort);
        self.update_review();
        if let Some(node) = self.selected
            && self.selected_row_of(node).is_none()
        {
            self.selected = None;
        }
    }

    /// The row standing for `node`, also inside a compressed chain.
    fn selected_row_of(&self, node: usize) -> Option<usize> {
        self.view.rows.iter().position(|r| r.chain.contains(&node))
    }

    pub fn selected_row(&self) -> Option<usize> {
        self.selected.and_then(|n| self.selected_row_of(n))
    }

    pub fn select_row(&mut self, row: Option<usize>) {
        self.selected = row.and_then(|r| self.view.rows.get(r)).map(|r| r.node);
        // A new selection shows both directions, as in the web viewer.
        self.mode = match (self.selected, self.mode) {
            (Some(_), EdgeMode::All) => EdgeMode::Both,
            (None, EdgeMode::Cycles) => EdgeMode::Cycles,
            (None, _) => EdgeMode::All,
            (Some(_), mode) => mode,
        };
    }

    pub fn toggle_row(&mut self, row: usize) {
        let Some(r) = self.view.rows.get(row) else {
            return;
        };
        if !r.expandable {
            return;
        }
        if !self.expanded.remove(&r.node) {
            self.expanded.insert(r.node);
        }
        self.refresh();
    }

    pub fn expand_all(&mut self) {
        self.expanded = (0..self.tree.nodes.len())
            .filter(|&n| !self.tree.nodes[n].children.is_empty())
            .collect();
        self.refresh();
    }

    /// Open the packages `open`, close `close` (the left pane's
    /// expansion, for "Follow left").
    pub fn set_open(&mut self, open: &[usize], close: &[usize]) {
        self.expanded.extend(open.iter().copied());
        for n in close {
            self.expanded.remove(n);
        }
        self.refresh();
    }

    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        self.refresh();
    }

    /// Open every ancestor of `node` and select it.
    pub fn reveal(&mut self, node: usize) {
        let mut p = self.tree.nodes.get(node).and_then(|n| n.parent);
        while let Some(a) = p {
            self.expanded.insert(a);
            p = self.tree.nodes[a].parent;
        }
        self.refresh();
        let row = self.selected_row_of(node);
        self.select_row(row);
    }

    /// Double-click or breadcrumb on a package, as the web viewer's
    /// `navigateExplorerNode`: open its path and itself, select it.
    pub fn open(&mut self, node: usize) {
        if self
            .tree
            .nodes
            .get(node)
            .is_some_and(|n| !n.children.is_empty())
        {
            self.expanded.insert(node);
            self.scope = Some(node);
        }
        self.reveal(node);
    }

    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
        self.refresh();
    }

    /// The project crumb: back to the start level and clear the selection
    /// and the scope.
    pub fn reset(&mut self) {
        self.selected = None;
        self.scope = None;
        self.mode = EdgeMode::All;
        self.expanded = self.tree.start_open();
        self.refresh();
    }

    /// The selection's ancestors and itself, outermost first.
    pub fn crumbs(&self) -> Vec<usize> {
        let mut path = Vec::new();
        let mut cur = self.selected;
        while let Some(n) = cur {
            path.push(n);
            cur = self.tree.nodes[n].parent;
        }
        path.reverse();
        path
    }

    /// Nodes whose name contains `query`, ignoring case; at most `limit`.
    #[cfg(test)]
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        search(&self.tree, query, limit)
    }

    /// `(incoming, outgoing)` neighbours of the selection, heaviest first.
    pub fn neighbors(&self) -> (Vec<Neighbor>, Vec<Neighbor>) {
        let Some(s) = self.selected_row() else {
            return (Vec::new(), Vec::new());
        };
        // One entry per row on the other end, weights summed.
        let (mut inc, mut out) = (BTreeMap::new(), BTreeMap::new());
        for (i, lane) in self.view.shown(Some(s), EdgeMode::Both) {
            let l = &self.view.links[i];
            match lane {
                Lane::Incoming => *inc.entry(l.from).or_insert(0) += l.weight,
                Lane::Outgoing => *out.entry(l.to).or_insert(0) += l.weight,
                Lane::Other => {}
            }
        }
        let list = |m: BTreeMap<usize, u64>| -> Vec<Neighbor> {
            m.into_iter()
                .map(|(row, weight)| Neighbor { row, weight })
                .collect()
        };
        let (mut inc, mut out) = (list(inc), list(out));
        let by_weight =
            |a: &Neighbor, b: &Neighbor| b.weight.cmp(&a.weight).then(a.row.cmp(&b.row));
        inc.sort_by(by_weight);
        out.sort_by(by_weight);
        (inc, out)
    }

    /// `(incoming, outgoing, both, all)` link counts for the filter
    /// buttons; "both" includes links inside the selection.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let all = self.view.links.len();
        let Some(s) = self.selected_row() else {
            return (0, 0, 0, all);
        };
        let n = |mode| self.view.shown(Some(s), mode).len();
        (
            n(EdgeMode::Incoming),
            n(EdgeMode::Outgoing),
            n(EdgeMode::Both),
            all,
        )
    }

    /// Cycle groups (member names), mapped onto tree nodes by name.
    pub fn cycles(&self, groups: &[Vec<String>]) -> Vec<CycleEntry> {
        groups
            .iter()
            .filter_map(|nodes| {
                let first = nodes.first()?;
                let node = self.tree.nodes.iter().position(|n| &n.name == first)?;
                let shown: Vec<&str> = nodes
                    .iter()
                    .take(3)
                    .map(|n| n.rsplit('/').next().unwrap_or(n))
                    .collect();
                let more = if nodes.len() > 3 { " …" } else { "" };
                Some(CycleEntry {
                    first_node: node,
                    members: nodes.clone(),
                    label: format!("{}{more}", shown.join(" ↔ ")),
                    size: nodes.len(),
                })
            })
            .collect()
    }

    /// Show `tree` instead (a simulation changed it), keeping open
    /// packages, selection and scope by name where `tree` has them.
    pub fn retree(&mut self, tree: Rc<Tree>) {
        let name = |n: usize| self.tree.nodes[n].name.clone();
        let find = |name: String| tree.nodes.iter().position(|t| t.name == name);
        let open: Vec<String> = self.expanded.iter().map(|&n| name(n)).collect();
        self.expanded = open.into_iter().filter_map(find).collect();
        self.selected = self.selected.map(name).and_then(find);
        self.scope = self.scope.map(name).and_then(find);
        // Marks show original evidence; a simulated tree has none.
        self.marks = Marks::default();
        self.tree = tree;
        self.refresh();
    }
}

/// The member names of the report's cycle findings.
pub fn cycle_groups(findings: &[Finding]) -> Vec<Vec<String>> {
    findings
        .iter()
        .filter(|f| f.kind == FindingKind::Cycle)
        .map(|f| f.nodes.clone())
        .collect()
}

/// Nodes of `tree` whose name contains `query`, ignoring case; at most
/// `limit`. The header search runs it once for every Graph of a document.
pub fn search(tree: &Tree, query: &str, limit: usize) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    tree.nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.name.to_lowercase().contains(&q))
        .take(limit)
        .map(|(i, n)| Hit {
            node: i,
            label: n.label.clone(),
            scope: n
                .parent
                .map(|p| tree.nodes[p].name.clone())
                .unwrap_or_default(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{Edge, Graph, Node, NodeId, NodeKind, Ref, Severity};

    fn tree() -> Tree {
        let node = |id: u32, name: &str, kind, parent: Option<u32>| Node {
            id: NodeId(id),
            name: name.into(),
            kind,
            parent: parent.map(NodeId),
            lang: None,
        };
        let edge = |from: u32, to: u32, count: u64| Edge {
            from: NodeId(from),
            to: NodeId(to),
            refs: vec![Ref {
                file: "f".into(),
                line: 1,
                raw: "use".into(),
            }],
            count: Some(count),
        };
        Tree::from_graph(&Graph {
            schema_version: 1,
            root: ".".into(),
            nodes: vec![
                node(0, "app", NodeKind::Module, None),
                node(1, "app/ui", NodeKind::Module, Some(0)),
                node(2, "app/ui/view.rs", NodeKind::File, Some(1)),
                node(3, "core", NodeKind::Module, None),
                node(4, "core/lib.rs", NodeKind::File, Some(3)),
            ],
            edges: vec![edge(2, 4, 5), edge(4, 2, 1)],
            semantic: None,
            review_kpis: None,
        })
    }

    #[test]
    fn review_priorities_follow_the_visible_rows() {
        // app ↔ core: cyclic group of 2 (+32), 2 direct links (+4),
        // 1 transitive dependent (+1) = 37 → medium (P2) for both.
        let s = GraphState::new(tree());
        assert_eq!(
            s.priorities,
            [Some(ReviewPriority::Medium), Some(ReviewPriority::Medium)]
        );
        // Expanded, the links run between the files: view.rs ↔ lib.rs
        // carry the cycle and the badge, the package rows hold no link
        // of their own and show none.
        let mut s = s;
        s.expand_all();
        let rows: Vec<(&str, Option<ReviewPriority>)> = s
            .view
            .rows
            .iter()
            .zip(&s.priorities)
            .map(|(r, p)| (s.tree.nodes[r.node].name.as_str(), *p))
            .collect();
        let medium = Some(ReviewPriority::Medium);
        assert_eq!(
            rows,
            [
                ("app/ui", None),
                ("app/ui/view.rs", medium),
                ("core", None),
                ("core/lib.rs", medium)
            ]
        );
        s.collapse_all();
        assert_eq!(s.priorities, [medium, medium], "back on the packages");
    }

    #[test]
    fn reveal_opens_ancestors_and_selects() {
        let mut s = GraphState::new(tree());
        s.reveal(2);
        assert!(s.expanded.contains(&0) && s.expanded.contains(&1));
        assert_eq!(s.selected, Some(2));
        assert_eq!(s.view.rows[s.selected_row().unwrap()].node, 2);
        assert_eq!(s.crumbs(), [0, 1, 2]);
        assert_eq!(s.view.rows.len(), 3, "app and app/ui share one row");
        assert_eq!(s.mode, EdgeMode::Both);
    }

    #[test]
    fn opening_a_package_expands_its_path_and_itself() {
        let mut s = GraphState::new(tree());
        s.open(1);
        assert!(s.expanded.contains(&0) && s.expanded.contains(&1));
        assert_eq!(s.selected, Some(1));
        let names: Vec<&str> = s
            .view
            .rows
            .iter()
            .map(|r| s.tree.nodes[r.node].name.as_str())
            .collect();
        // `app` has the single child `app/ui`, both open: one context row,
        // as the web viewer compresses unary chains.
        assert_eq!(names, ["app/ui", "app/ui/view.rs", "core"], "siblings stay");
        assert_eq!(s.view.rows[0].chain, [0, 1]);
        assert_eq!(s.view.rows[1].depth, 1);
    }

    #[test]
    fn reset_collapses_and_clears_the_selection() {
        let mut s = GraphState::new(tree());
        s.open(1);
        s.reset();
        assert!(s.expanded.is_empty());
        assert_eq!(s.selected, None);
        assert_eq!(s.mode, EdgeMode::All);
    }

    /// The package a Graph was opened on is its scope (the tab title);
    /// selecting keeps it, the project crumb clears it.
    #[test]
    fn opening_a_package_sets_the_scope_until_reset() {
        let mut s = GraphState::new(tree());
        assert_eq!(s.scope, None);
        s.open(3);
        assert_eq!(s.scope, Some(3));
        s.select_row(Some(0));
        assert_eq!(s.scope, Some(3));
        s.reset();
        assert_eq!(s.scope, None);
    }

    #[test]
    fn collapsing_hides_and_drops_a_selection_inside() {
        let mut s = GraphState::new(tree());
        s.reveal(2);
        s.collapse_all();
        assert_eq!(s.view.rows.len(), 2);
        assert_eq!(s.selected, None);
    }

    /// A simulated tree keeps what was open and selected, by name; a node
    /// the new tree lacks is dropped.
    #[test]
    fn retree_keeps_open_packages_and_selection_by_name() {
        let mut s = GraphState::new(tree());
        s.open(1);
        s.reveal(2);
        // The same names, other order: indices change, names stay.
        let mut g = s.tree.full.clone();
        g.nodes.reverse();
        s.retree(Rc::new(Tree::from_graph(&g)));
        let name = |n: usize| s.tree.nodes[n].name.as_str();
        let open: BTreeSet<&str> = s.expanded.iter().map(|&n| name(n)).collect();
        assert_eq!(open, BTreeSet::from(["app", "app/ui"]));
        assert_eq!(s.selected.map(name), Some("app/ui/view.rs"));
        assert_eq!(s.scope.map(name), Some("app/ui"));
        g.nodes.retain(|n| n.name != "app/ui/view.rs");
        g.edges.clear();
        s.retree(Rc::new(Tree::from_graph(&g)));
        assert_eq!(s.selected, None);
    }

    #[test]
    fn search_finds_by_path_and_names_the_parent() {
        let s = GraphState::new(tree());
        let hits = s.search("VIEW", 10);
        assert_eq!(
            hits,
            [Hit {
                node: 2,
                label: "view.rs".into(),
                scope: "app/ui".into()
            }]
        );
        assert!(s.search("  ", 10).is_empty());
    }

    #[test]
    fn neighbors_and_counts_follow_the_selection() {
        let mut s = GraphState::new(tree());
        assert_eq!(s.counts(), (0, 0, 0, 2));
        s.select_row(Some(0));
        let (inc, out) = s.neighbors();
        assert_eq!(out, [Neighbor { row: 1, weight: 5 }]);
        assert_eq!(inc, [Neighbor { row: 1, weight: 1 }]);
        assert_eq!(s.counts(), (1, 1, 2, 2));
    }

    #[test]
    fn neighbors_merge_per_other_row() {
        // app/{a.rs, b.rs} both use core: two links, one neighbour.
        let node = |id: u32, name: &str, kind, parent: Option<u32>| Node {
            id: NodeId(id),
            name: name.into(),
            kind,
            parent: parent.map(NodeId),
            lang: None,
        };
        let edge = |from: u32, to: u32, count: u64| Edge {
            from: NodeId(from),
            to: NodeId(to),
            refs: Vec::new(),
            count: Some(count),
        };
        let mut s = GraphState::new(Tree::from_graph(&Graph {
            schema_version: 1,
            root: ".".into(),
            nodes: vec![
                node(0, "app", NodeKind::Module, None),
                node(1, "app/a.rs", NodeKind::File, Some(0)),
                node(2, "app/b.rs", NodeKind::File, Some(0)),
                node(3, "core", NodeKind::Module, None),
                node(4, "core/lib.rs", NodeKind::File, Some(3)),
            ],
            edges: vec![edge(1, 4, 2), edge(2, 4, 3)],
            semantic: None,
            review_kpis: None,
        }));
        s.open(0);
        let (inc, out) = s.neighbors();
        assert!(inc.is_empty());
        assert_eq!(out, [Neighbor { row: 3, weight: 5 }]);
    }

    #[test]
    fn cycle_findings_map_onto_tree_nodes() {
        let s = GraphState::new(tree());
        let finding = Finding {
            kind: FindingKind::Cycle,
            id: "scc-1".into(),
            severity: Severity::Error,
            message: None,
            evidence: Vec::new(),
            nodes: vec!["app".into(), "core".into()],
            edge_count: 2,
            cycles_sampled: 1,
            sampling: None,
            suggested_cuts: Vec::new(),
        };
        let c = s.cycles(&cycle_groups(&[finding]));
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].first_node, c[0].size), (0, 2));
        assert!(c[0].label.contains("app") && c[0].label.contains("core"));
    }
}
