//! Manual simulation in the Graph view: proposals from a Graph's
//! selection, the actions of simulation.slint and what a Graph shows of the
//! document's [`Simulation`] (`crate::tree::simulation`).

use std::path::Path;

use slint::{ModelRc, SharedString, VecModel};
use svelo_engine::analysis::{
    DEFAULT_MAX_EXAMINED, RefactoringBrief, SimNodeKind, SimOp, plan_cycle_repairs,
};
use svelo_engine::core::{Graph, SveloError};
use svelo_engine::{LoadedConfig, build_project_brief, render_brief_markdown};

use crate::documents::{self, with_store};
use crate::format::Locale;
use crate::model_sync::sync_rows;
use crate::panes_ui;
use crate::state::GraphState;
use crate::tree::Tree;
use crate::tree::scenario::{Ask, Scenarios, Status};
pub use crate::tree::simulation::{BriefStatus, Simulation};
use crate::ui::{AppWindow, CutItem, CyclePlans, PlanItem, ScenarioRow, SimData, SimOpRow};

/// Parse `from\nto\n…` cut pairs produced by [`cycle_plans`].
pub fn plan_ops_from_arg(arg: &str) -> Vec<SimOp> {
    let names: Vec<&str> = arg.lines().collect();
    names
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[from, to]| SimOp::CutEdge {
            from: (*from).into(),
            to: (*to).into(),
        })
        .collect()
}

/// What Graph `g` proposes for `action` (`cut-out`/`cut-in` with the
/// neighbour's row, `move` with the target module), from its selection;
/// empty for nothing.
pub fn proposal(g: &GraphState, action: &str, arg: &str) -> Vec<SimOp> {
    if action == "plan" {
        return plan_ops_from_arg(arg);
    }
    single(g, action, arg).into_iter().collect()
}

/// The repair plans for the cycle group `members` of `full`, as the
/// explorer shows them; a failure shows as their error.
pub fn cycle_plans(full: &Graph, members: &[String]) -> CyclePlans {
    let r = match plan_cycle_repairs(full, members, DEFAULT_MAX_EXAMINED) {
        Ok(r) => r,
        Err(e) => {
            return CyclePlans {
                error: e.to_string().into(),
                complete: true,
                ..Default::default()
            };
        }
    };
    let int = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    let plans = r.plans.iter().map(|p| {
        let pairs = p.ops.iter().filter_map(|op| match op {
            SimOp::CutEdge { from, to } => Some((from.as_str(), to.as_str())),
            _ => None,
        });
        let cuts = pairs
            .clone()
            .zip(&p.op_references)
            .map(|((from, to), &refs)| CutItem {
                from: from.into(),
                to: to.into(),
                refs: refs.min(i32::MAX as u64) as i32,
                ..Default::default()
            });
        let arg: Vec<&str> = pairs.flat_map(|(from, to)| [from, to]).collect();
        PlanItem {
            cuts: ModelRc::new(VecModel::from(cuts.collect::<Vec<_>>())),
            complete: p.complete,
            files: int(p.affected_files.len()),
            refs: p.reference_count.min(i32::MAX as u64) as i32,
            refs_lower_bound: p.reference_lower_bound,
            nodes_after: int(p.after.cyclic_nodes),
            edges_after: int(p.after.cyclic_edges),
            largest_after: int(p.after.largest_scc),
            arg: arg.join("\n").into(),
        }
    });
    CyclePlans {
        plans: ModelRc::new(VecModel::from(plans.collect::<Vec<_>>())),
        nodes_before: int(r.before.cyclic_nodes),
        edges_before: int(r.before.cyclic_edges),
        largest_before: int(r.before.largest_scc),
        complete: r.search.complete,
        examined: int(r.search.examined),
        lower_bound: r.ranking_lower_bound,
        error: SharedString::new(),
    }
}

fn single(g: &GraphState, action: &str, arg: &str) -> Option<SimOp> {
    let name = |n: usize| g.tree.nodes[n].name.clone();
    let selected = name(g.selected?);
    let other = || {
        let row = arg.parse::<usize>().ok()?;
        Some(name(g.view.rows.get(row)?.node))
    };
    match action {
        "cut-out" => Some(SimOp::CutEdge {
            from: selected,
            to: other()?,
        }),
        "cut-in" => Some(SimOp::CutEdge {
            from: other()?,
            to: selected,
        }),
        "move" if !arg.is_empty() => Some(SimOp::MoveNode {
            node: selected,
            new_parent: arg.to_string(),
        }),
        _ => None,
    }
}

/// Load a proposed op sequence into the simulation's pending buffer and turn
/// simulation mode on (used by Cycle Plans and Explorer → Clusters).
pub fn load_proposal(s: &mut Simulation, ops: Vec<SimOp>) {
    s.on = true;
    s.pending = ops;
}

/// Do `action` with `arg` (simulation.slint) on the active document's
/// simulation; `proposed` is the Graph's [`proposal`] for it. `true` when
/// the confirmed changes changed and the tree must be built again.
pub fn act(ui: &AppWindow, action: &str, arg: &str, proposed: Vec<SimOp>) -> bool {
    let Some(analysis) = with_store(|s| s.active()?.analysis.clone()) else {
        return false;
    };
    if action == "export" {
        export(ui);
        return false;
    }
    if try_brief_action(
        ui,
        action,
        arg,
        &analysis.root,
        &analysis.run.effective_config(),
        &analysis.run.graph,
    ) {
        return false;
    }
    let full = &analysis.run.graph;
    if action.starts_with("scenario") {
        let Some(root) = with_store(|s| s.active().map(|d| d.root.clone())) else {
            return false;
        };
        return scenario(action, arg, &root, full);
    }
    let changed = documents::with_active_state_or(Simulation::default, |s| {
        s.brief_status = None;
        match action {
            "toggle" => {
                s.on = !s.on;
                s.pending.clear();
                false
            }
            "cut-out" | "cut-in" | "move" => {
                s.pending = proposed;
                false
            }
            // The planner's "Preview" turns proposing on, as the web viewer's.
            "plan" => {
                load_proposal(s, proposed);
                false
            }
            "confirm" => s.confirm(full),
            "cancel" => {
                s.pending.clear();
                false
            }
            "undo" => s.ops.pop().is_some(),
            "clear" => !std::mem::take(&mut s.ops).is_empty(),
            _ => false,
        }
    });
    changed == Some(true)
}

/// A Scenarios panel action; `true` when a scenario was loaded.
fn scenario(action: &str, arg: &str, root: &Path, full: &Graph) -> bool {
    let current =
        documents::with_active_state_or(Simulation::default, |s| s.ops.clone()).unwrap_or_default();
    // Outside the panel's state: the dialog runs its own event loop.
    let import = (action == "scenario-import")
        .then(|| {
            rfd::FileDialog::new()
                .add_filter("JSON", &["json"])
                .set_directory(root)
                .pick_file()
        })
        .flatten();
    let index = arg.parse::<usize>().ok();
    let loaded = documents::with_active_state_or(Scenarios::default, |p| {
        match action {
            "scenarios" => {
                p.open = !p.open;
                if p.open {
                    p.refresh(root, full);
                }
            }
            "scenario-save" => p.save(root, arg, full, &current),
            "scenario-load" => {
                if let Some(path) = index.and_then(|i| p.saved.get(i)).map(|s| s.path.clone()) {
                    p.load(&path, full, current.len());
                }
            }
            "scenario-import" => {
                if let Some(path) = &import {
                    p.load(path, full, current.len());
                }
            }
            "scenario-delete" => {
                if let Some(i) = index {
                    p.delete(i);
                }
            }
            "scenario-confirm" => return p.confirm(root, full),
            "scenario-cancel" => p.ask = None,
            _ => {}
        }
        None
    })
    .flatten();
    let Some(ops) = loaded else {
        return false;
    };
    documents::with_active_state_or(Simulation::default, |s| {
        s.ops = ops;
        s.on = true;
        s.pending.clear();
    });
    true
}

/// Build a [`RefactoringBrief`] for `ops` and serialize as Markdown (`.md`) or JSON.
pub fn brief_payload_for_path(brief: &RefactoringBrief, path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if matches!(ext.as_deref(), Some("md" | "markdown")) {
        render_brief_markdown(brief)
    } else {
        format!(
            "{}\n",
            serde_json::to_string_pretty(brief).expect("RefactoringBrief serializes")
        )
    }
}

/// Build a [`RefactoringBrief`] for `ops` on `full`.
pub fn build_brief_for_ops(
    root: &Path,
    loaded: &LoadedConfig,
    full: &Graph,
    ops: &[SimOp],
) -> Result<RefactoringBrief, SveloError> {
    build_project_brief(root, loaded, full, ops, None)
}

fn try_brief_action(
    ui: &AppWindow,
    action: &str,
    arg: &str,
    root: &Path,
    loaded: &LoadedConfig,
    full: &Graph,
) -> bool {
    match action {
        "copy-brief" => {
            let ops = documents::with_active_state(|s: &mut Simulation| s.ops.clone())
                .unwrap_or_default();
            copy_brief(ui, root, loaded, full, &ops);
            true
        }
        "copy-plan-brief" => {
            let ops = plan_ops_from_arg(arg);
            copy_brief(ui, root, loaded, full, &ops);
            true
        }
        "export-brief" => {
            export_brief(ui, root, loaded, full);
            true
        }
        _ => false,
    }
}

fn copy_brief(ui: &AppWindow, root: &Path, loaded: &LoadedConfig, full: &Graph, ops: &[SimOp]) {
    if ops.is_empty() {
        return;
    }
    let outcome = match build_brief_for_ops(root, loaded, full, ops) {
        Ok(brief) => {
            let md = render_brief_markdown(&brief);
            ui.invoke_copy_to_clipboard(md.into());
            BriefStatus::Copied
        }
        Err(err) => BriefStatus::Failed(err.to_string()),
    };
    documents::with_active_state_or(Simulation::default, |s| {
        s.brief_status = Some(outcome);
    });
}

fn export_brief(ui: &AppWindow, root: &Path, loaded: &LoadedConfig, full: &Graph) {
    let ops = documents::with_active_state(|s: &mut Simulation| s.ops.clone()).unwrap_or_default();
    if ops.is_empty() {
        return;
    }
    let brief = match build_brief_for_ops(root, loaded, full, &ops) {
        Ok(b) => b,
        Err(err) => {
            documents::with_active_state_or(Simulation::default, |s| {
                s.brief_status = Some(BriefStatus::Failed(err.to_string()));
            });
            panes_ui::sync(ui);
            return;
        }
    };
    let Some(path) = rfd::FileDialog::new()
        .add_filter("JSON", &["json"])
        .add_filter("Markdown", &["md"])
        .set_file_name("svelo-refactoring-brief.json")
        .set_directory(root)
        .save_file()
    else {
        return;
    };
    let content = brief_payload_for_path(&brief, &path);
    let outcome = match std::fs::write(&path, content) {
        Ok(()) => BriefStatus::Exported(path.display().to_string()),
        Err(err) => BriefStatus::Failed(format!("{}: {err}", path.display())),
    };
    documents::with_active_state_or(Simulation::default, |s| {
        s.brief_status = Some(outcome);
    });
    panes_ui::sync(ui);
}

/// Save the ops where the user chooses; a failure shows as the error.
fn export(ui: &AppWindow) {
    let Some(json) = documents::with_active_state(|s: &mut Simulation| s.export()) else {
        return;
    };
    let mut dialog = rfd::FileDialog::new().set_file_name("svelo-simops.json");
    if let Some(dir) = with_store(|s| s.active().map(|d| d.root.clone())) {
        dialog = dialog.set_directory(dir);
    }
    let Some(path) = dialog.save_file() else {
        return;
    };
    if let Err(e) = std::fs::write(&path, json) {
        documents::with_active_state(|s: &mut Simulation| {
            s.error = Some(format!("{}: {e}", path.display()));
        });
        panes_ui::sync(ui);
    }
}

/// Modules `node` can move under: not itself, not inside it, not its
/// current parent; by name.
fn targets(tree: &Tree, node: usize) -> Vec<String> {
    let inside = |mut n: usize| loop {
        if n == node {
            return true;
        }
        match tree.nodes[n].parent {
            Some(p) => n = p,
            None => return false,
        }
    };
    let parent = tree.nodes[node].parent;
    let mut out: Vec<String> = (0..tree.nodes.len())
        .filter(|&n| !tree.nodes[n].file && Some(n) != parent && !inside(n))
        .map(|n| tree.nodes[n].name.clone())
        .collect();
    out.sort();
    out
}

fn op_row(op: &SimOp) -> SimOpRow {
    let (kind, a, b) = match op {
        SimOp::CutEdge { from, to } => (0, from.as_str(), to.as_str()),
        SimOp::MoveNode { node, new_parent } => (1, node.as_str(), new_parent.as_str()),
        SimOp::Merge { survivor, absorbed } => (2, survivor.as_str(), absorbed.as_str()),
        SimOp::AddNode { node, kind } => (3, node.as_str(), kind.map_or("", SimNodeKind::as_str)),
        SimOp::AddEdge { from, to } => (4, from.as_str(), to.as_str()),
    };
    SimOpRow {
        kind,
        a: a.into(),
        b: b.into(),
    }
}

/// The active document's simulation as Graph `g` shows it.
pub fn data(g: &GraphState, locale: Locale, old: &SimData) -> SimData {
    documents::with_active_state(|s: &mut Simulation| {
        let targets = match (s.on, g.selected) {
            (true, Some(n)) => targets(&g.tree, n),
            _ => Vec::new(),
        };
        let d = s.delta.as_ref();
        let (brief_status_kind, brief_status_text) = match &s.brief_status {
            None => (0, ""),
            Some(BriefStatus::Copied) => (1, ""),
            Some(BriefStatus::Exported(p)) => (2, p.as_str()),
            Some(BriefStatus::Failed(e)) => (3, e.as_str()),
        };
        SimData {
            on: s.on,
            ops: sync_rows(&old.ops, s.ops.iter().map(op_row)),
            pending: sync_rows(&old.pending, s.pending.iter().map(op_row)),
            error: s.error.clone().unwrap_or_default().into(),
            has_delta: d.is_some(),
            cycles_before: d.map_or(0, |d| d.scc_count_before as i32),
            cycles_after: d.map_or(0, |d| d.scc_count_after as i32),
            acd_before: d
                .map_or(String::new(), |d| locale.dec(d.acd_before, 2))
                .into(),
            acd_after: d
                .map_or(String::new(), |d| locale.dec(d.acd_after, 2))
                .into(),
            targets: sync_rows(&old.targets, targets.into_iter().map(SharedString::from)),
            brief_status_kind,
            brief_status_text: brief_status_text.into(),
            ..scenario_data(old)
        }
    })
    .unwrap_or_default()
}

/// The Scenarios panel's part of [`SimData`].
fn scenario_data(old: &SimData) -> SimData {
    documents::with_active_state(|p: &mut Scenarios| {
        let rows = p.saved.iter().map(|s| ScenarioRow {
            name: s.name.as_str().into(),
            ops: s.ops as i32,
            stale: s.stale,
        });
        let (ask_kind, ask_name, ask_count, ask_current, ask_stale) = match &p.ask {
            None => (0, String::new(), 0, 0, false),
            Some(Ask::Load {
                scenario,
                current,
                stale,
            }) => (
                1,
                scenario.name.clone(),
                scenario.ops.len(),
                *current,
                *stale,
            ),
            Some(Ask::Delete(s)) => (2, s.name.clone(), s.ops, 0, false),
            Some(Ask::Replace(s)) => (3, s.name.clone(), s.ops.len(), 0, false),
        };
        let (status_kind, status_text) = match &p.status {
            None => (0, ""),
            Some(Status::Saved(t)) => (1, t.as_str()),
            Some(Status::Loaded(t)) => (2, t.as_str()),
            Some(Status::Deleted(t)) => (3, t.as_str()),
            Some(Status::Failed(t)) => (4, t.as_str()),
        };
        SimData {
            scenarios_open: p.open,
            scenarios: sync_rows(&old.scenarios, rows),
            ask_kind,
            ask_name: ask_name.into(),
            ask_count: ask_count as i32,
            ask_current: ask_current as i32,
            ask_stale,
            status_kind,
            status_text: status_text.into(),
            ..Default::default()
        }
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::simulation::tests::{cut, graph};

    /// Cuts name the selection and the neighbour in the arrow's direction;
    /// a move names the selection and the chosen module.
    #[test]
    fn proposals_come_from_the_selection() {
        let mut g = GraphState::new(Tree::from_graph(&graph()));
        assert_eq!(proposal(&g, "cut-out", "1"), [], "nothing selected");
        assert_eq!(
            proposal(&g, "plan", "core\napp"),
            [cut("core", "app")],
            "the planner needs no selection"
        );
        assert_eq!(
            proposal(&g, "plan", "core\napp\napp\ncore"),
            [cut("core", "app"), cut("app", "core")],
            "a repair plan proposes all its cuts"
        );
        g.select_row(Some(0));
        let names: Vec<&str> = g
            .view
            .rows
            .iter()
            .map(|r| g.tree.nodes[r.node].name.as_str())
            .collect();
        assert_eq!(names, ["app", "core"]);
        assert_eq!(proposal(&g, "cut-out", "1"), [cut("app", "core")]);
        assert_eq!(proposal(&g, "cut-in", "1"), [cut("core", "app")]);
        assert_eq!(proposal(&g, "cut-in", "9"), [], "no such row");
        assert_eq!(
            proposal(&g, "move", "core"),
            [SimOp::MoveNode {
                node: "app".into(),
                new_parent: "core".into()
            }]
        );
        assert_eq!(proposal(&g, "move", ""), []);
    }

    /// Each plan's "Preview" argument is what [`proposal`] reads back.
    #[test]
    fn cycle_plans_preview_their_cuts() {
        use slint::Model;
        let g = GraphState::new(Tree::from_graph(&graph()));
        let p = cycle_plans(&graph(), &["core".into(), "app".into()]);
        assert!(p.complete && p.error.is_empty());
        assert_eq!((p.nodes_before, p.edges_before), (2, 2));
        assert_eq!(p.plans.row_count(), 2);
        let first = p.plans.row_data(0).expect("a plan");
        assert!(first.complete);
        assert_eq!((first.files, first.refs, first.nodes_after), (1, 1, 0));
        assert_eq!(first.cuts.row_count(), 1);
        assert_eq!(proposal(&g, "plan", &first.arg), [cut("app", "core")]);
        let unknown = cycle_plans(&graph(), &["nowhere".into()]);
        assert!(unknown.error.contains("nowhere"));
    }

    #[test]
    fn targets_exclude_the_node_its_subtree_and_its_parent() {
        let t = Tree::from_graph(&graph());
        let at = |name: &str| t.nodes.iter().position(|n| n.name == name).expect("node");
        assert_eq!(targets(&t, at("app/a.rs")), ["core"], "not its parent app");
        assert_eq!(targets(&t, at("app")), ["core"], "not itself");
    }

    #[test]
    fn brief_from_confirmed_simulation_ops_renders_markdown_and_valid_v1_json() {
        let g = graph();
        let mut s = Simulation {
            pending: vec![cut("core", "app")],
            ..Default::default()
        };
        assert!(s.confirm(&g));
        let mut loaded = LoadedConfig {
            config: svelo_engine::core::Config::default(),
            sources: Default::default(),
        };
        loaded.config.modules.depth = 0;
        let brief = build_brief_for_ops(Path::new("."), &loaded, &g, &s.ops).unwrap();
        let md = brief_payload_for_path(&brief, Path::new("brief.md"));
        assert!(md.contains("# Refactoring Brief:"), "{md}");
        assert!(md.contains("Cut dependency core -> app"), "{md}");
        assert!(md.contains("f:1"), "{md}");
        assert!(md.contains("svelo verify-brief"), "{md}");
        let json = brief_payload_for_path(&brief, Path::new("brief.json"));
        let parsed: RefactoringBrief = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.schema_version, 1);
        assert_eq!(parsed, brief);
    }

    #[test]
    fn brief_from_cycle_plan_arg_builds_without_modifying_simulation() {
        use slint::Model;
        let g = graph();
        let sim = Simulation::default();
        let plans = cycle_plans(&g, &["core".into(), "app".into()]);
        let first = plans.plans.row_data(0).expect("plan");
        let ops = plan_ops_from_arg(&first.arg);
        assert_eq!(ops, [cut("app", "core")]);
        let mut loaded = LoadedConfig {
            config: svelo_engine::core::Config::default(),
            sources: Default::default(),
        };
        loaded.config.modules.depth = 0;
        let brief = build_brief_for_ops(Path::new("."), &loaded, &g, &ops).unwrap();
        assert_eq!(brief.schema_version, 1);
        assert_eq!(brief.target_invariants.resolved_cycles.len(), 1);
        assert!(sim.ops.is_empty(), "plan brief must not mutate simulation");
    }

    #[test]
    fn op_row_maps_add_node_and_add_edge() {
        let add_inferred = op_row(&SimOp::AddNode {
            node: "app/new.rs".into(),
            kind: None,
        });
        assert_eq!(add_inferred.kind, 3);
        assert_eq!(add_inferred.a.as_str(), "app/new.rs");
        assert_eq!(add_inferred.b.as_str(), "");

        let add_module = op_row(&SimOp::AddNode {
            node: "infra/db".into(),
            kind: Some(SimNodeKind::Module),
        });
        assert_eq!(add_module.kind, 3);
        assert_eq!(add_module.a.as_str(), "infra/db");
        assert_eq!(add_module.b.as_str(), "module");

        let add_edge = op_row(&SimOp::AddEdge {
            from: "app/a.rs".into(),
            to: "core/b.rs".into(),
        });
        assert_eq!(add_edge.kind, 4);
        assert_eq!(add_edge.a.as_str(), "app/a.rs");
        assert_eq!(add_edge.b.as_str(), "core/b.rs");
    }

    #[test]
    fn brief_builds_for_additive_ops() {
        let g = graph();
        let loaded = LoadedConfig {
            config: svelo_engine::core::Config::default(),
            sources: Default::default(),
        };
        let brief = build_brief_for_ops(
            Path::new("."),
            &loaded,
            &g,
            &[SimOp::AddNode {
                node: "app/new.rs".into(),
                kind: None,
            }],
        )
        .expect("additive brief builds cleanly");
        assert_eq!(brief.operations.len(), 1);
        assert_eq!(brief.operations[0].summary, "Add file app/new.rs");
        assert_eq!(
            brief.target_invariants.added_nodes,
            vec![svelo_engine::analysis::AddedNodeInvariant {
                node: "app/new.rs".into(),
                kind: SimNodeKind::File,
            }]
        );
    }
}
