//! Explorer panel actions for `graph_ui`: Review, Dependencies, Insights and
//! Clusters.

use std::rc::Rc;

use crate::documents::{self, with_store};
use crate::editor;
use crate::instances;
use crate::state::{self, GraphState};
use crate::tree::Tree;
use crate::ui::AppWindow;

use super::{clusters, deps, insights, nav};

pub(super) type StateAction = Box<dyn FnOnce(&mut GraphState)>;

/// Actions on the Graph's own state: Explorer → Review, a dependency card's explanation.
pub(super) fn state_action(action: &str, arg: &str) -> Option<StateAction> {
    match action {
        "review-orphans" => Some(Box::new(|g| {
            g.review_orphans = !g.review_orphans;
            g.review_limit = state::REVIEW_PAGE;
        })),
        "review-more" => Some(Box::new(|g| g.review_limit += state::REVIEW_PAGE)),
        "dep-explain" => {
            let arg = arg.to_string();
            Some(Box::new(move |g| deps::toggle(g, &arg)))
        }
        _ => None,
    }
}

/// Explorer → Review → "Change coupling & ownership" and Explorer → Clusters.
pub(super) fn insights_action(ui: &AppWindow, id: u32, action: &str, name: &str) -> bool {
    if clusters::handle_action(ui, action, name) {
        return true;
    }
    match action {
        "review-insights" => insights::toggle(ui),
        "review-reveal" | "clusters-reveal" => {
            let tree = documents::with_active_state(|t: &mut Rc<Tree>| t.clone());
            if let Some(n) = tree.and_then(|t| instances::node_named(&t, name)) {
                nav::act(ui, id as i32, |g| g.reveal(n));
            }
        }
        "review-open-file" => {
            if let Some(root) = with_store(|s| s.active().map(|d| d.root.clone()))
                && let Err(err) = editor::open(&root, name, 1)
            {
                ui.set_notice_kind(16);
                ui.set_notice(err.into());
            }
        }
        _ => return false,
    }
    true
}
