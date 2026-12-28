//! Matrix view state, one per Matrix tab (`instances`), and its data for
//! the pane that shows it.

#[cfg(test)]
mod decoupling_tests;
mod names;
mod state;
mod view;

use slint::{ComponentHandle, SharedString};

use crate::deferred::{Coalesce, TYPING};
use crate::follow;
use crate::follow_ui;
use crate::instances;
use crate::panes_ui;
use crate::ui::AppWindow;

pub use state::MatrixState;

#[cfg(test)]
use std::collections::BTreeSet;
#[cfg(test)]
use std::rc::Rc;

#[cfg(test)]
use slint::Model;
#[cfg(test)]
use svelo_engine::core::NodeId;

#[cfg(test)]
use crate::follow::Nav;
#[cfg(test)]
use crate::format::Locale;
#[cfg(test)]
use crate::matrix::Target;
#[cfg(test)]
use crate::tree::Tree;
#[cfg(test)]
use state::{PAGE, choose_cycle, count, cycle_path, marked_row};
#[cfg(test)]
use view::{column, evidence, row_items};

fn index(i: i32) -> Option<usize> {
    usize::try_from(i).ok()
}

/// Change Matrix `id` with `f` and show it; its tab follows its scope.
fn act(ui: &AppWindow, id: i32, f: impl FnOnce(&mut MatrixState)) {
    let Some(id) = index(id).and_then(|i| u32::try_from(i).ok()) else {
        return;
    };
    let layout = panes_ui::layout();
    let result = instances::update(ui, &layout, id, |m: &mut MatrixState| {
        let was = m.marks();
        f(m);
        let navs = follow::navs(&m.tree, &was, &m.marks());
        let changed = (m.scope != was.scope).then(|| m.scope.map(|n| m.tree.nodes[n].name.clone()));
        (changed, navs)
    });
    let Some((changed, navs)) = result else {
        return;
    };
    if let Some(node) = changed {
        panes_ui::describe(ui, id, node, 0);
    }
    follow_ui::navigated(ui, id, navs);
}

/// A Matrix callback with the instance id and one argument.
fn on<A: 'static>(
    ui: &AppWindow,
    f: impl Fn(&mut MatrixState, A) + 'static,
) -> impl Fn(i32, A) + 'static {
    let w = ui.as_weak();
    move |id, a| {
        if let Some(ui) = w.upgrade() {
            act(&ui, id, |m| f(m, a));
        }
    }
}

/// A Matrix callback with the instance id only.
fn on0(ui: &AppWindow, f: impl Fn(&mut MatrixState) + 'static) -> impl Fn(i32) + 'static {
    let g = on(ui, move |m, ()| f(m));
    move |id| g(id, ())
}

pub fn wire(ui: &AppWindow) {
    view::attach(ui);
    panes_ui::on_sync("dsm", view::sync);
    follow_ui::on_follow("dsm", |ui, id, nav| act(ui, id as i32, |m| m.follow(nav)));
    follow_ui::on_place("dsm", |id| {
        instances::with(id, |m: &mut MatrixState| {
            follow::marks_place(&m.tree, &m.marks())
        })
    });
    follow_ui::on_open("dsm", |id| {
        instances::with(id, |m: &mut MatrixState| m.shown_open())
    });
    // Linked selection from the pane beside.
    panes_ui::on_reveal("dsm", |ui, id, node| act(ui, id as i32, |m| m.reveal(node)));
    ui.on_m_toggle(on(ui, |m, n: i32| {
        let n = index(n).unwrap_or(0);
        if !m.expanded.remove(&n) {
            m.expanded.insert(n);
        }
    }));
    ui.on_m_expand_all(on0(ui, |m| {
        m.expanded = (0..m.tree.nodes.len())
            .filter(|&n| !m.tree.nodes[n].file)
            .collect();
        m.page = 0;
    }));
    ui.on_m_collapse_all(on0(ui, |m| {
        m.expanded.clear();
        m.page = 0;
    }));
    let search = on(ui, |m, q: SharedString| {
        m.query = q.to_string();
        m.page = 0;
    });
    let search = Coalesce::debounce(TYPING, move |(id, q)| search(id, q));
    ui.on_m_search(move |id, q| search.call((id, q)));
    ui.on_m_scope(on(ui, |m, i: i32| {
        // Entry 0 is the project overview.
        let scope = index(i - 1).and_then(|i| m.scopes.get(i).copied());
        m.set_scope(scope);
    }));
    // Entry 0 is "All dependencies".
    ui.on_m_cycle(on(ui, |m, i: i32| state::choose_cycle(m, index(i - 1))));
    ui.on_m_toggle_only(on0(ui, |m| {
        m.only = !m.only && m.cycle.is_some();
        m.page = 0;
    }));
    ui.on_m_page(on(ui, |m, d: i32| {
        m.page = (m.page as i64 + d as i64).max(0) as usize;
    }));
    ui.on_m_close_evidence(on0(ui, |m| m.evidence = None));
    wire_cell(ui);
}

/// A cell opens its evidence; its row's node is revealed beside.
fn wire_cell(ui: &AppWindow) {
    let cell = on(ui, |m, (row, col): (i32, i32)| {
        m.evidence = Some((index(row).unwrap_or(0), index(col).unwrap_or(0)));
    });
    let w = ui.as_weak();
    ui.on_m_cell(move |id, row, col| {
        cell(id, (row, col));
        let (Some(ui), Ok(tab), Some(node)) = (w.upgrade(), u32::try_from(id), index(row)) else {
            return;
        };
        panes_ui::link_from(&ui, tab, node);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{Graph, Node, NodeKind};

    fn state() -> MatrixState {
        MatrixState::new(Rc::new(crate::matrix::tests::tree()), "p".into())
    }

    /// A page beyond the rows (after collapsing or a search) is pulled
    /// back, so "Previous" moves from the page that is shown.
    #[test]
    fn the_page_stays_within_the_rows() {
        let mut m = state();
        m.page = 3;
        let rows = m.visible_rows();
        assert!(rows.len() <= PAGE);
        assert_eq!(m.page, 0);
    }

    fn named(m: &MatrixState, name: &str) -> usize {
        m.tree
            .nodes
            .iter()
            .position(|n| n.name == name)
            .expect("node in the test tree")
    }

    /// Following a Graph opened on a package (its scope and selection)
    /// keeps that scope and the packages opened in it: the selected
    /// package is the scope itself, not a node it hides.
    #[test]
    fn following_the_scope_package_keeps_the_scope() {
        let mut m = state();
        let (lib, src) = (named(&m, "lib"), named(&m, "lib/src"));
        m.follow(&Nav::Scope(Some("lib".into())));
        m.follow(&Nav::Expand {
            open: vec!["lib/src".into()],
            close: vec![],
        });
        m.follow(&Nav::Select("lib".into()));
        assert_eq!(m.scope, Some(lib));
        assert!(m.expanded.contains(&src), "{:?}", m.expanded);
    }

    /// `org/apache/{x/a.rs, y/b.rs}`: one root chain, as a Java project.
    fn single_chain() -> MatrixState {
        use NodeKind::{File, Module};
        let tree = graph_tree(&[
            ("org", Module, None),
            ("org/apache", Module, Some(0)),
            ("org/apache/x", Module, Some(1)),
            ("org/apache/x/a.rs", File, Some(2)),
            ("org/apache/y", Module, Some(1)),
            ("org/apache/y/b.rs", File, Some(4)),
        ]);
        MatrixState::new(Rc::new(tree), "p".into())
    }

    fn names(m: &MatrixState, nodes: impl IntoIterator<Item = usize>) -> BTreeSet<String> {
        nodes
            .into_iter()
            .map(|n| m.tree.nodes[n].name.clone())
            .collect()
    }

    /// A Graph following the Matrix overview keeps its start chain open:
    /// the Matrix shows it open by skipping it, not through `expanded`.
    #[test]
    fn a_graph_following_the_overview_keeps_the_start_chain() {
        let m = single_chain();
        let graph = names(&m, m.tree.start_open());
        assert_eq!(graph, names(&m, [0, 1]), "org, org/apache");
        let nav = follow::expand("dsm", "graph", &m.shown_open(), &graph);
        assert_eq!(nav, None, "nothing to open or close");
    }

    /// A Graph following a scoped Matrix keeps the scope and its
    /// ancestors open, which the Matrix shows as its top level.
    #[test]
    fn a_graph_following_a_scope_keeps_its_ancestors() {
        let mut m = single_chain();
        let x = named(&m, "org/apache/x");
        m.set_scope(Some(x));
        let graph = names(&m, [0, 1, x]);
        let nav = follow::expand("dsm", "graph", &m.shown_open(), &graph);
        assert_eq!(nav, None, "nothing to open or close");
    }

    /// Revealing a node from the pane beside it (linked selection) opens
    /// its packages, leaves a scope or search that hides it and marks it.
    #[test]
    fn reveal_shows_and_marks_a_hidden_node() {
        let mut m = state();
        let lib = named(&m, "lib");
        let app = named(&m, "app");
        let v = named(&m, "app/ui/v.rs");
        m.set_scope(Some(lib));
        m.query = "a.rs".into();
        m.reveal(v);
        let rows = m.visible_rows();
        assert!(rows.iter().any(|r| r.node == v), "v.rs is a row");
        assert_eq!(m.marked, Some(v));
        assert!(m.expanded.contains(&app));
        assert_eq!(m.scope, None);
        assert!(m.query.is_empty());
        m.reveal(usize::MAX);
        assert_eq!(m.marked, Some(v), "unknown nodes are ignored");
    }

    /// A graph shaped like a Cargo workspace (`crates/<name>/src`):
    /// analysis/src, cli/{src, build.rs}, engine/src/{semantic_calls, lib.rs}.
    fn workspace() -> Tree {
        use NodeKind::{File, Module};
        graph_tree(&[
            ("crates/svelo-analysis", Module, None),
            ("crates/svelo-analysis/src", Module, Some(0)),
            ("crates/svelo-analysis/src/lib.rs", File, Some(1)),
            ("crates/svelo-cli", Module, None),
            ("crates/svelo-cli/src", Module, Some(3)),
            ("crates/svelo-cli/src/main.rs", File, Some(4)),
            ("crates/svelo-cli/build.rs", File, Some(3)),
            ("crates/svelo-engine", Module, None),
            ("crates/svelo-engine/src", Module, Some(7)),
            ("crates/svelo-engine/src/semantic_calls", Module, Some(8)),
            (
                "crates/svelo-engine/src/semantic_calls/mod.rs",
                File,
                Some(9),
            ),
            ("crates/svelo-engine/src/lib.rs", File, Some(8)),
        ])
    }

    /// `examples/service-shop`: `services/<name>/server.js` beside `dev.js`.
    fn service_shop() -> Tree {
        use NodeKind::{File, Module};
        graph_tree(&[
            ("services", Module, None),
            ("services/catalog", Module, Some(0)),
            ("services/catalog/server.js", File, Some(1)),
            ("services/gateway", Module, Some(0)),
            ("services/gateway/server.js", File, Some(3)),
            ("dev.js", File, None),
        ])
    }

    fn graph_tree(nodes: &[(&str, NodeKind, Option<u32>)]) -> Tree {
        let nodes = nodes
            .iter()
            .enumerate()
            .map(|(i, &(name, kind, parent))| Node {
                id: NodeId(i as u32),
                name: name.into(),
                kind,
                parent: parent.map(NodeId),
                lang: None,
            })
            .collect();
        Tree::from_graph(&Graph {
            schema_version: 1,
            root: ".".into(),
            nodes,
            edges: Vec::new(),
            semantic: None,
            review_kpis: None,
        })
    }

    /// Top row labels and package column labels with their tooltips.
    fn labels(m: &mut MatrixState) -> (Vec<String>, Vec<(String, String)>) {
        let rows = m.visible_rows();
        let items = row_items(m, &rows, Locale::En, &slint::ModelRc::default());
        let rows = items
            .iter()
            .filter(|r| r.depth == 0)
            .map(|r| r.label.to_string())
            .collect();
        let columns = m
            .matrix
            .columns
            .iter()
            .filter(|c| matches!(c.target, Target::Package(_)))
            .map(|c| {
                let col = column(m, c);
                let label = match col.context.as_str() {
                    "" => col.label.to_string(),
                    ctx => format!("{ctx}/{}", col.label),
                };
                (label, col.path.to_string())
            })
            .collect();
        (rows, columns)
    }

    /// Rows named after their crate instead of "src, src, src"; columns
    /// use the same labels and keep the full path for the tooltip.
    #[test]
    fn workspace_rows_and_columns_are_named_after_their_crate() {
        let mut m = MatrixState::new(Rc::new(workspace()), "p".into());
        let (rows, columns) = labels(&mut m);
        assert_eq!(
            rows,
            [
                "svelo-analysis",
                "svelo-cli",
                "svelo-cli/build.rs",
                "svelo-engine/semantic_calls",
                "svelo-engine/lib.rs",
            ]
        );
        assert_eq!(
            columns,
            [
                ("svelo-analysis".into(), "crates/svelo-analysis/src".into()),
                ("svelo-cli".into(), "crates/svelo-cli/src".into()),
                (
                    "svelo-engine/semantic_calls".into(),
                    "crates/svelo-engine/src/semantic_calls".into()
                ),
            ]
        );
        // Inside a scope the labels are relative to it.
        let engine = named(&m, "crates/svelo-engine/src");
        m.set_scope(Some(engine));
        assert_eq!(labels(&mut m).0, ["semantic_calls", "lib.rs"]);
    }

    #[test]
    fn service_shop_rows_keep_their_folder() {
        let mut m = MatrixState::new(Rc::new(service_shop()), "p".into());
        let (rows, columns) = labels(&mut m);
        assert_eq!(rows, ["services/catalog", "services/gateway", "dev.js"]);
        assert_eq!(columns[0].0, "services/catalog");
        let services = named(&m, "services");
        m.set_scope(Some(services));
        assert_eq!(labels(&mut m).0, ["catalog", "gateway"]);
    }

    /// Rows below the top ones keep their own name; every row carries its
    /// full path for the tooltip.
    #[test]
    fn nested_rows_keep_their_segment_and_carry_the_path() {
        let mut m = MatrixState::new(Rc::new(workspace()), "p".into());
        m.expanded.insert(named(&m, "crates/svelo-analysis/src"));
        let rows = m.visible_rows();
        let items = row_items(&m, &rows, Locale::En, &slint::ModelRc::default());
        let lib = &items[1];
        assert_eq!((lib.depth, lib.label.as_str()), (1, "lib.rs"));
        assert_eq!(lib.path, "crates/svelo-analysis/src/lib.rs");
    }

    /// A cell without dependencies opens no evidence, not the last one's.
    #[test]
    fn an_empty_cell_has_no_evidence() {
        let mut m = state();
        let (&row, cols) = m.matrix.cells.iter().next().expect("a cell");
        let col = *cols.keys().next().expect("a column");
        m.evidence = Some((row, col));
        assert!(evidence(&m, Locale::En).is_some());
        m.evidence = Some((row, m.matrix.columns.len() + 1));
        assert_eq!(evidence(&m, Locale::En), None);
    }

    /// The evidence title writes the count as its cell does: grouped
    /// for the locale, `≥` for a count the analysis cut off.
    #[test]
    fn the_evidence_title_counts_as_its_cell() {
        let mut m = state();
        let (&row, cols) = m.matrix.cells.iter().next().expect("a cell");
        let col = *cols.keys().next().expect("a column");
        let cell = m.matrix.cells.get_mut(&row).unwrap().get_mut(&col).unwrap();
        (cell.count, cell.exact) = (1234, false);
        m.evidence = Some((row, col));
        let (title, _) = evidence(&m, Locale::De).expect("evidence");
        let shown = count(Locale::De, 1234, false);
        assert!(shown.contains("1.234"), "{shown}");
        assert_eq!(title, format!("{} · {shown}", m.tree.nodes[row].name));
    }

    /// The export holds every row of the scope (not one page) and the
    /// links between them, without the rows outside the scope.
    #[test]
    fn the_export_is_the_complete_scope() {
        let mut m = state();
        let all = m.export_input();
        assert!(all.matrix);
        assert!(
            all.nodes.iter().any(|n| n.name == "top.rs"),
            "{:?}",
            all.nodes
        );
        assert!(all.nodes.len() > 1, "{:?}", all.nodes);
        let lib = named(&m, "lib");
        m.set_scope(Some(lib));
        m.expanded.insert(named(&m, "lib/src"));
        let scoped = m.export_input();
        let names: Vec<&str> = scoped.nodes.iter().map(|n| n.name.as_str()).collect();
        assert!(names.contains(&"lib/src/a.rs"), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with("app")), "{names:?}");
        let pairs: Vec<_> = scoped
            .edges
            .iter()
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        assert!(
            pairs.contains(&("lib/src/a.rs", "lib/src/b.rs")),
            "{pairs:?}"
        );
        assert!(
            pairs
                .iter()
                .all(|(f, t)| f.starts_with("lib") && t.starts_with("lib"))
        );
    }

    /// Characterization of cycle selection, row/cell projection, and direct /
    /// outside column mapping so decoupling preserves matrix UI behavior.
    // SPEC: R6
    #[test]
    fn cycle_projection_populates_row_items_columns_and_path() {
        let mut m = state();
        let a = named(&m, "lib/src/a.rs");
        m.query = "stale".into();
        m.evidence = Some((a, 0));
        choose_cycle(&mut m, Some(0));
        assert!(m.query.is_empty());
        assert_eq!(m.evidence, None);
        assert_eq!(m.cycle, Some(0));
        assert!(m.expanded.contains(&named(&m, "lib/src")));

        m.only = true;
        m.marked = Some(a);
        let rows = m.visible_rows();
        let items = row_items(&m, &rows, Locale::En, &slint::ModelRc::default());
        let paths: Vec<&str> = items.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["lib/src", "lib/src/a.rs", "lib/src/b.rs"]);
        assert_eq!(marked_row(&m, &rows), 1);
        assert_eq!(cycle_path(&m), "C1 · 2 · a.rs → b.rs → a.rs");
        assert_eq!(items[0].badges.as_str(), "C1");
        assert!(!items[0].in_cycle_path && items[1].in_cycle_path && items[2].in_cycle_path);
        assert_eq!(
            (items[0].parent, items[1].parent, items[2].parent),
            (-1, 0, 0)
        );
        assert!(items.iter().all(|r| r.expanded && r.own_col == 1));
        assert!(!items[0].marked && items[1].marked && !items[2].marked);
        assert_eq!(items[0].cells.row_data(1).unwrap().as_str(), "3");
        assert_eq!(items[1].cells.row_data(1).unwrap().as_str(), "2");
        assert_eq!(items[2].cells.row_data(1).unwrap().as_str(), "1");

        let direct = m
            .matrix
            .columns
            .iter()
            .find(|c| c.target == Target::Direct)
            .expect("direct column");
        let direct_col = column(&m, direct);
        assert_eq!(
            (
                direct_col.kind,
                direct_col.label.as_str(),
                direct_col.context.as_str()
            ),
            (1, "p", "")
        );

        choose_cycle(&mut m, None);
        assert_eq!((m.cycle, m.only), (None, false));
        let app = named(&m, "app");
        m.set_scope(Some(app));
        let outside = m
            .matrix
            .columns
            .iter()
            .find(|c| c.target == Target::Outside)
            .expect("outside column");
        let outside_col = column(&m, outside);
        assert_eq!(
            (
                outside_col.kind,
                outside_col.label.as_str(),
                outside_col.context.as_str(),
                outside_col.path.as_str()
            ),
            (2, "", "", "")
        );
    }
}
