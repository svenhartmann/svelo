//! `svelo-flow-web` — the browser-frontend readers: Angular, React, Vue and Svelte UI-flow (ADR 0021).

mod scan;
#[cfg(test)]
mod scan_tests;
pub mod ui_flow_angular;
pub mod ui_flow_react;
pub mod ui_flow_svelte;
pub mod ui_flow_vue;
