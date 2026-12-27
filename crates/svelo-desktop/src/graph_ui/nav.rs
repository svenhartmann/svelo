//! Graph navigation, follow-left integration, linked pane selection, and
//! tree/display callback wiring for `graph_ui`.

use slint::ComponentHandle;

use crate::follow::{self, Nav};
use crate::follow_ui;
use crate::instances;
use crate::panes_ui;
use crate::state::GraphState;
use crate::tab_support::index;
use crate::tree::{EdgeMode, Sort};
use crate::ui::AppWindow;

use super::instance::Graph;

pub(super) fn node_of_row(g: &GraphState, r: i32) -> Option<usize> {
    index(r).and_then(|r| g.view.rows.get(r)).map(|r| r.node)
}

/// Change Graph `id` with `f` and show it; its tab follows a new scope or
/// display.
pub(super) fn act(ui: &AppWindow, id: i32, f: impl FnOnce(&mut GraphState)) {
    let Some(id) = index(id).and_then(|i| u32::try_from(i).ok()) else {
        return;
    };
    let layout = panes_ui::layout();
    let result = instances::update(ui, &layout, id, |s: &mut Graph| {
        let before = (s.g.scope, s.g.display);
        let was = marks(&s.g);
        f(&mut s.g);
        let navs = follow::navs(&s.g.tree, &was, &marks(&s.g));
        let name = |n: usize| s.g.tree.nodes[n].name.clone();
        let changed =
            ((s.g.scope, s.g.display) != before).then(|| (s.g.scope.map(name), s.g.display));
        (changed, navs)
    });
    let Some((changed, navs)) = result else {
        return;
    };
    if let Some((node, display)) = changed {
        panes_ui::describe(ui, id, node, display);
    }
    follow_ui::navigated(ui, id, navs);
}

pub(super) fn marks(g: &GraphState) -> follow::Marks {
    follow::Marks {
        scope: g.scope,
        open: g.expanded.clone(),
        selected: g.selected,
    }
}

/// "Follow left": do in Graph `id` what the left pane did.
fn follow_nav(ui: &AppWindow, id: u32, nav: &Nav) {
    act(ui, id as i32, |g| {
        let tree = g.tree.clone();
        let node = |name: &str| instances::node_named(&tree, name);
        let nodes = |names: &[String]| names.iter().filter_map(|n| node(n)).collect::<Vec<_>>();
        match nav {
            Nav::Scope(None) => g.reset(),
            Nav::Scope(Some(name)) => {
                if let Some(n) = node(name) {
                    g.open(n);
                }
            }
            Nav::Expand { open, close } => g.set_open(&nodes(open), &nodes(close)),
            Nav::Select(name) => {
                if let Some(n) = node(name) {
                    g.reveal(n);
                }
            }
        }
    });
}

/// A Graph callback with the instance id and one argument.
fn on<A: 'static>(
    ui: &AppWindow,
    f: impl Fn(&mut GraphState, A) + 'static,
) -> impl Fn(i32, A) + 'static {
    let w = ui.as_weak();
    move |id, a| {
        if let Some(ui) = w.upgrade() {
            act(&ui, id, |g| f(g, a));
        }
    }
}

/// A selection callback: after `f`, the Graph's selected node is revealed
/// in the pane beside it.
fn link(ui: &AppWindow, f: impl Fn(i32, i32) + 'static) -> impl Fn(i32, i32) + 'static {
    let w = ui.as_weak();
    move |id, arg| {
        f(id, arg);
        let Some(ui) = w.upgrade() else { return };
        let Ok(tab) = u32::try_from(id) else { return };
        if let Some(node) = instances::with(tab, |s: &mut Graph| s.g.selected).flatten() {
            panes_ui::link_from(&ui, tab, node);
        }
    }
}

pub(super) fn edge_mode(m: i32) -> EdgeMode {
    match m {
        0 => EdgeMode::Incoming,
        1 => EdgeMode::Outgoing,
        2 => EdgeMode::Both,
        4 => EdgeMode::Cycles,
        _ => EdgeMode::All,
    }
}

/// Register the Graph navigation, follow, tree and display callbacks.
pub(super) fn wire(ui: &AppWindow) {
    panes_ui::on_reveal("graph", |ui, id, node| {
        act(ui, id as i32, |g| g.reveal(node));
    });
    follow_ui::on_follow("graph", follow_nav);
    follow_ui::on_place("graph", |id| {
        instances::with(id, |s: &mut Graph| {
            follow::marks_place(&s.g.tree, &marks(&s.g))
        })
    });
    follow_ui::on_open("graph", |id| {
        instances::with(id, |s: &mut Graph| {
            follow::marks_open(&s.g.tree, &marks(&s.g))
        })
    });
    ui.on_select_row(link(ui, on(ui, |g, r: i32| g.select_row(index(r)))));
    let reveal = on(ui, |g, n: i32| g.reveal(index(n).unwrap_or(0)));
    ui.on_reveal(link(ui, reveal));
    ui.on_toggle_row(on(ui, |g, r: i32| g.toggle_row(index(r).unwrap_or(0))));
    let f = on(ui, |g, ()| g.expand_all());
    ui.on_expand_all(move |id| f(id, ()));
    let f = on(ui, |g, ()| g.collapse_all());
    ui.on_collapse_all(move |id| f(id, ()));
    let f = on(ui, |g, ()| g.reset());
    ui.on_reset_tree(move |id| f(id, ()));
    ui.on_open_node(on(ui, |g, n: i32| g.open(index(n).unwrap_or(0))));
    ui.on_open_row(on(ui, |g, r: i32| {
        if let Some(node) = node_of_row(g, r) {
            g.open(node);
        }
    }));
    ui.on_set_edge_mode(on(ui, |g, m: i32| g.mode = edge_mode(m)));
    ui.on_set_sort(on(ui, |g, by_deps: bool| {
        g.set_sort(if by_deps {
            Sort::Connections
        } else {
            Sort::Alphabetical
        });
    }));
    ui.on_set_display(on(ui, |g, d: i32| g.display = d));
    ui.on_set_explorer_tab(on(ui, |g, t: i32| g.explorer_tab = t));
}
