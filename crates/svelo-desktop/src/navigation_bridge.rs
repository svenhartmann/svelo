//! Cross-tab navigation and graph-marking bridge.
//!
//! Leaf module: depends only on [`crate::ui::AppWindow`], never on any tab
//! module. Views register their handlers during `wire`, and sibling tabs invoke
//! them through this bridge so tab submodules remain acyclic.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ui::AppWindow;

type ShowCallsFn<W> = Rc<dyn Fn(&W, &str)>;
type MarkGraphFn<W> = Rc<dyn Fn(&W, &[String], &[(String, String)])>;
type NodeNamedFn = Rc<dyn Fn(&str) -> Option<usize>>;

/// Registered cross-tab handlers for a window type `W`.
pub struct Handlers<W = AppWindow> {
    show_calls: Option<ShowCallsFn<W>>,
    mark_graph: Option<MarkGraphFn<W>>,
    node_named: Option<NodeNamedFn>,
}

impl<W> Default for Handlers<W> {
    fn default() -> Self {
        Self {
            show_calls: None,
            mark_graph: None,
            node_named: None,
        }
    }
}

impl<W> Handlers<W> {
    /// Register the handler that switches to Calls and focuses or searches `name`.
    pub fn register_show_calls(&mut self, f: impl Fn(&W, &str) + 'static) {
        self.show_calls = Some(Rc::new(f));
    }

    /// Register the Graph handlers for marking nodes/edges and resolving a node name.
    pub fn register_graph(
        &mut self,
        mark: impl Fn(&W, &[String], &[(String, String)]) + 'static,
        node_named: impl Fn(&str) -> Option<usize> + 'static,
    ) {
        self.mark_graph = Some(Rc::new(mark));
        self.node_named = Some(Rc::new(node_named));
    }
}

/// Invoke the Calls handler without holding a `RefCell` borrow across the callback.
pub fn dispatch_show_calls<W>(bridge: &RefCell<Handlers<W>>, ui: &W, name: &str) -> bool {
    let handler = bridge.borrow().show_calls.clone();
    match handler {
        Some(f) => {
            f(ui, name);
            true
        }
        None => false,
    }
}

/// Invoke the Graph mark handler without holding a `RefCell` borrow across the callback.
pub fn dispatch_mark_graph<W>(
    bridge: &RefCell<Handlers<W>>,
    ui: &W,
    files: &[String],
    pairs: &[(String, String)],
) -> bool {
    let handler = bridge.borrow().mark_graph.clone();
    match handler {
        Some(f) => {
            f(ui, files, pairs);
            true
        }
        None => false,
    }
}

/// Invoke the Graph node-lookup handler without holding a `RefCell` borrow across the callback.
pub fn dispatch_graph_node_named<W>(bridge: &RefCell<Handlers<W>>, name: &str) -> Option<usize> {
    let handler = bridge.borrow().node_named.clone()?;
    handler(name)
}

thread_local! {
    static BRIDGE: RefCell<Handlers<AppWindow>> = RefCell::new(Handlers::default());
}

/// Register the Calls tab handler that focuses or searches `name`.
pub fn on_show_calls(f: impl Fn(&AppWindow, &str) + 'static) {
    BRIDGE.with_borrow_mut(|h| h.register_show_calls(f));
}

/// Switch to the Calls view for `name` through the registered handler.
pub fn show_calls(ui: &AppWindow, name: &str) -> bool {
    BRIDGE.with(|b| dispatch_show_calls(b, ui, name))
}

/// Register the Graph tab handlers for marking and node lookup.
pub fn on_graph(
    mark: impl Fn(&AppWindow, &[String], &[(String, String)]) + 'static,
    node_named: impl Fn(&str) -> Option<usize> + 'static,
) {
    BRIDGE.with_borrow_mut(|h| h.register_graph(mark, node_named));
}

/// Mark `files` and `pairs` in the active document's Graph views.
pub fn mark_graph(ui: &AppWindow, files: &[String], pairs: &[(String, String)]) -> bool {
    BRIDGE.with(|b| dispatch_mark_graph(b, ui, files, pairs))
}

/// Look up a Graph tree node id by `name` in the active document.
pub fn graph_node_named(name: &str) -> Option<usize> {
    BRIDGE.with(|b| dispatch_graph_node_named(b, name))
}
