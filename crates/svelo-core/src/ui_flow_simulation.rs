//! Role simulation shared by CLI and MCP: what a chosen assignment resolves to
//! and what it reaches, computed once.
use crate::ui_flow::{
    Assignment, Outcome, ScreenReach, UiFlow, evaluate_access, resolve_assignment, screen_reaches,
};
use std::collections::BTreeMap;

pub struct RoleSimulation {
    /// The chosen assignment after hierarchy, policies and conventions.
    pub resolved: Assignment,
    /// Roles the resolution added to the chosen ones.
    pub implied_roles: Vec<String>,
    /// Reach of every screen, by screen id.
    pub reaches: BTreeMap<String, ScreenReach>,
    /// One outcome per `flow.endpoints` entry, in that order.
    pub outcomes: Vec<Outcome>,
}

pub fn simulate_roles(flow: &UiFlow, chosen: &Assignment) -> RoleSimulation {
    let resolved = resolve_assignment(flow, chosen);
    let implied_roles = resolved.roles.difference(&chosen.roles).cloned().collect();
    let outcomes = (flow.endpoints.iter())
        .map(|e| evaluate_access(&e.access, resolved.in_app(e.application.as_deref())))
        .collect();
    RoleSimulation {
        reaches: screen_reaches(flow, chosen),
        resolved,
        implied_roles,
        outcomes,
    }
}
