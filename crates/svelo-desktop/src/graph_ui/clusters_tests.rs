use std::fs;
use std::path::Path;

use slint::Model;

use crate::context::Analysis;
use crate::graph_ui::clusters::{ClustersState, build_data};
use crate::graph_ui::simulation::{Simulation, load_proposal};
use crate::ui::ClustersData;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn analyze_dir(root: &Path) -> Analysis {
    let loaded = svelo_engine::load_config(None, root).expect("config");
    let run = svelo_engine::analyze_run_quiet(root, &loaded, svelo_engine::Level::Module)
        .expect("analysis");
    let named = (&run.graph, &run.source_names);
    let sources = svelo_engine::collect_review_sources(
        root,
        &run.config,
        named,
        &run.config.review.git_since,
    )
    .expect("sources");
    Analysis {
        root: root.to_path_buf(),
        run,
        sources,
    }
}

fn two_context_project(with_extras: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "svelo.toml", "[modules]\ndepth = 1\n");
    if with_extras {
        write(
            root,
            "package.json",
            r#"{"name":"shop","version":"1.0.0","scripts":{"start":"node dist/index.js"},"dependencies":{"pg":"^8.0.0"}}"#,
        );
        write(
            root,
            ".github/CODEOWNERS",
            "/src/billing/ @team-billing\n/src/shipping/ @team-shipping\n",
        );
        write(
            root,
            "src/billing/a/invoice.ts",
            "import { Client } from 'pg';\n\
             import { ledger } from '../b/ledger';\n\
             import { pack } from '../../shipping/a/pack';\n\
             export async function bill(c: Client) {\n\
               await c.query('INSERT INTO orders (id) VALUES (1)');\n\
               return ledger() + pack();\n\
             }\n",
        );
        write(
            root,
            "src/shipping/a/pack.ts",
            "import { Client } from 'pg';\n\
             import { track } from '../b/track';\n\
             export async function load(c: Client) {\n\
               return c.query('SELECT id FROM orders');\n\
             }\n\
             export function pack() { return track(); }\n",
        );
    } else {
        write(
            root,
            "src/billing/a/invoice.ts",
            "import { ledger } from '../b/ledger';\n\
             import { pack } from '../../shipping/a/pack';\n\
             export const bill = () => ledger() + pack();\n",
        );
        write(
            root,
            "src/shipping/a/pack.ts",
            "import { track } from '../b/track';\n\
             export const pack = () => track();\n",
        );
    }
    write(
        root,
        "src/billing/b/ledger.ts",
        "import { bill } from '../a/invoice';\n\
         export const ledger = () => (bill ? 1 : 0);\n",
    );
    write(
        root,
        "src/shipping/b/track.ts",
        "import { pack } from '../a/pack';\n\
         export const track = () => (pack ? 1 : 0);\n",
    );
    dir
}

#[test]
fn lazy_state_starts_uncomputed_and_populates_selection_and_details() {
    let mut state = ClustersState::default();
    let empty = build_data(&state, &ClustersData::default());
    assert!(!empty.ready);
    assert!(!empty.loading);
    assert_eq!(empty.selected, -1);

    let dir = two_context_project(true);
    let analysis = analyze_dir(dir.path());
    // Fine preset keeps billing and shipping separated even with shared `orders` table.
    state.resolution_preset = 2;
    state.compute_sync(&analysis.loaded());

    let ui = build_data(&state, &empty);
    assert!(ui.ready);
    assert!(!ui.loading);
    assert!(ui.error.is_empty());
    assert_eq!(ui.clusters.row_count(), 2);
    assert_eq!(ui.selected, 0);
    assert_eq!(ui.selected_id, "bc-1");
    assert!(ui.members.row_count() >= 2);
    assert!(ui.cut_edges.row_count() >= 1);
    assert!(ui.tables.row_count() >= 1);
    assert!(ui.owners.row_count() >= 1);

    // Selecting cluster 1 switches detail view to bc-2.
    state.select(1);
    let ui2 = build_data(&state, &ui);
    assert_eq!(ui2.selected, 1);
    assert_eq!(ui2.selected_id, "bc-2");
    assert_ne!(ui2.selected_label, ui.selected_label);
}

#[test]
fn missing_optional_signals_render_as_honest_excluded_pills() {
    let dir = two_context_project(false);
    let analysis = analyze_dir(dir.path());
    let mut state = ClustersState::default();
    state.compute_sync(&analysis.loaded());
    let ui = build_data(&state, &ClustersData::default());

    assert_eq!(ui.signals.row_count(), 4);
    let static_pill = ui.signals.row_data(0).unwrap();
    assert_eq!(static_pill.label, "Static");
    assert!(static_pill.active);
    assert_eq!(static_pill.weight, "100%");
    for idx in 1..4 {
        let pill = ui.signals.row_data(idx).unwrap();
        assert!(!pill.active, "pill {} should be inactive", pill.label);
        assert_eq!(pill.status, "unavailable");
        assert_eq!(pill.weight, "0%");
    }
}

#[test]
fn simulation_bridge_loads_proposal_into_simulation_pending_and_confirms() {
    let dir = two_context_project(false);
    let analysis = analyze_dir(dir.path());
    let mut state = ClustersState::default();
    state.compute_sync(&analysis.loaded());

    let boundary_ops = state.ops_for("clusters-sim-boundary", "bc-1");
    assert!(!boundary_ops.is_empty());
    let full_ops = state.ops_for("clusters-sim-full", "");
    assert!(!full_ops.is_empty());

    let mut sim = Simulation::default();
    load_proposal(&mut sim, boundary_ops.clone());
    assert!(sim.on);
    assert_eq!(sim.pending, boundary_ops);
    assert!(sim.confirm(&analysis.run.graph));
    assert_eq!(sim.ops, boundary_ops);
    assert!(sim.pending.is_empty());
    assert!(sim.error.is_none());
}

#[test]
fn narrow_explorer_supports_four_tabs_without_adding_top_level_tab() {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../svelo-desktop-ui/ui");
    let graph_view = fs::read_to_string(ui_dir.join("graph_view.slint")).unwrap();
    let app = fs::read_to_string(ui_dir.join("app.slint")).unwrap();
    let clusters = fs::read_to_string(ui_dir.join("clusters.slint")).unwrap();

    // 4th Explorer sub-tab present with responsive narrow padding.
    assert!(graph_view.contains("explorer-tab == 3"));
    assert!(graph_view.contains("@tr(\"Clusters\")"));
    assert!(graph_view.contains("GraphPanels.explorer-w < 240px"));
    // No new top-level tab added to app.slint.
    assert!(!app.contains("ClustersPanel"));
    assert!(!app.contains("Decompose"));
    // Hypothesis banner & simulation buttons exist in clusters.slint.
    assert!(clusters.contains("Structural hypotheses — verify with domain experts."));
    assert!(clusters.contains("Simulate boundary"));
    assert!(clusters.contains("Simulate full split"));
    assert!(clusters.contains("Simulate re-homing"));
}
