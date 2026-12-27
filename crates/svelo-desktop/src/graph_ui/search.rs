//! Header search bar state, debounced query wiring, and hit list updates for
//! `graph_ui`.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{Model, SharedString};

use crate::deferred::{Coalesce, TYPING};
use crate::documents;
use crate::instances;
use crate::panes_ui;
use crate::state;
use crate::tab_support::{self, index, with_ui};
use crate::tree::Tree;
use crate::ui::{AppWindow, Hit};

use super::instance::Graph;

thread_local! {
    /// The header search field's text. The field belongs to the window, not
    /// to a document; a switch searches the new document for it.
    static SEARCH: RefCell<SharedString> = RefCell::default();
}

pub(super) fn query() -> String {
    SEARCH.with_borrow(|s| s.to_string())
}

pub(super) fn wire(ui: &AppWindow) {
    let search = with_ui(ui, |ui, q: SharedString| {
        SEARCH.set(q);
        // Every Graph shows the hits in its explorer's first tab.
        instances::each(|s: &mut Graph| s.g.explorer_tab = 0);
        panes_ui::sync(ui);
        push_hits(ui);
    });
    let search = Coalesce::debounce(TYPING, search);
    ui.on_search(search.callback());
    ui.on_reveal_hit(with_ui(ui, move |ui, n: i32| {
        // Enter right after typing: the first hit of the text as typed,
        // not of the search before the pause.
        let n = if search.flush() {
            ui.get_hits().row_data(0).map(|h| h.node)
        } else {
            Some(n)
        };
        if let Some(n) = n.and_then(index) {
            panes_ui::reveal(ui, n);
        }
    }));
}

/// Hits of the header search in the active document.
pub(super) fn push_hits(ui: &AppWindow) {
    let q = SEARCH.with_borrow(Clone::clone);
    let hits = documents::with_active_state(|t: &mut Rc<Tree>| {
        state::search(t, &q, 300)
            .into_iter()
            .map(|h| Hit {
                node: h.node as i32,
                label: h.label.into(),
                scope: h.scope.into(),
            })
            .collect::<Vec<_>>()
    });
    ui.set_searching(!q.trim().is_empty());
    ui.set_hits(tab_support::model(hits.unwrap_or_default()));
}
