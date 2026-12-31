//! Acceptance tests for Ticket 05 (`SPEC: R4`): World-Map Stage Visual
//! Upgrade — screen-space cockpit coordinate grid (`world_grid.rs`, ADR 0009),
//! refined `Pin` cards, Services & Arch edge focus hierarchy (`StartEdges`
//! dimming/opacity tiers and `FlowDot` focus contrast), and preservation of
//! existing Arch-World cycle-dimming and isometric `UnitPath` lattice.

use std::path::PathBuf;
use std::sync::Arc;

use slint::Model;
use svelo_engine::core::{
    CallAnalysis, Graph, Service, ServiceDependency, ServiceDependencyKind as Kind, ServiceProject,
    ServiceTopology,
};

use super::arrows::{
    self, DENSE_ARROW_THRESHOLD, OPACITY_DENSE_NEUTRAL, OPACITY_DIMMED, OPACITY_FOCUSED,
    OPACITY_STANDARD,
};
use super::evidence::Evidence;
use super::services::{ServicesWorld, draw};
use super::services_view;
use super::state::{self, StartState};
use super::world_grid::{self, DEFAULT_STEP, MAX_LINES_PER_AXIS};
use crate::ui::{StartEdges, StartModel};

fn ui_file(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Parse `M x1 y1 L x2 y2` line segments from a screen-space grid SVG path.
fn parse_grid_segments(path: &str) -> Vec<(f64, f64, f64, f64)> {
    let tokens: Vec<&str> = path.split_whitespace().collect();
    assert_eq!(
        tokens.len() % 6,
        0,
        "grid path must consist of `M x1 y1 L x2 y2` tuples, got `{path}`"
    );
    let mut segs = Vec::with_capacity(tokens.len() / 6);
    for chunk in tokens.as_chunks::<6>().0 {
        assert_eq!(
            (chunk[0], chunk[3]),
            ("M", "L"),
            "unexpected grid commands `{:?}` in `{path}`",
            chunk
        );
        let nums: Vec<f64> = [chunk[1], chunk[2], chunk[4], chunk[5]]
            .into_iter()
            .map(|t| {
                let v: f64 = t
                    .parse()
                    .unwrap_or_else(|_| panic!("bad coordinate `{t}` in `{path}`"));
                assert!(v.is_finite(), "non-finite coordinate in `{path}`");
                v
            })
            .collect();
        segs.push((nums[0], nums[1], nums[2], nums[3]));
    }
    segs
}

/// Build a real `ServicesWorld` with `count` application islands and `deps`.
fn make_services_world(count: usize, deps: &[(usize, usize, Kind)]) -> ServicesWorld {
    let projects: Vec<ServiceProject> = (0..count)
        .map(|i| ServiceProject {
            id: format!("project:svc-{i}/pom.xml"),
            name: format!("svc-{i}"),
            path: format!("svc-{i}"),
            manifest: format!("svc-{i}/pom.xml"),
            ecosystem: "maven".into(),
            kind: "application".into(),
            runtime: None,
            evidence: Vec::new(),
        })
        .collect();
    let services: Vec<Service> = (0..count)
        .map(|i| Service {
            id: format!("svc:{i}"),
            name: format!("svc-{i}"),
            compose_file: String::new(),
            build_context: None,
            networks: Vec::new(),
            profiles: Vec::new(),
            project: Some(format!("project:svc-{i}/pom.xml")),
        })
        .collect();
    let dependencies: Vec<ServiceDependency> = deps
        .iter()
        .map(|&(from, to, kind)| ServiceDependency {
            from: format!("svc:{from}"),
            to: format!("svc:{to}"),
            kind,
            evidence: Vec::new(),
        })
        .collect();
    let topology = ServiceTopology {
        schema_version: 1,
        root: "/repo".into(),
        monorepo: true,
        monorepo_reason: String::new(),
        compose_files: Vec::new(),
        services,
        projects,
        dependencies,
        cycles: Vec::new(),
        diagnostics: Vec::new(),
        complete: true,
        ..Default::default()
    };
    ServicesWorld::new(Arc::new(Ok(topology))).expect("services world with >= 2 islands")
}

/// Minimal `StartState` backed by a `ServicesWorld` for end-to-end `services_view::fill`.
fn services_state(w: ServicesWorld) -> StartState {
    let graph = Graph {
        schema_version: 1,
        root: ".".into(),
        nodes: Vec::new(),
        edges: Vec::new(),
        semantic: None,
        review_kpis: None,
    };
    let calls = CallAnalysis::default();
    let cov = svelo_engine::TestCoverageReport {
        schema_version: 1,
        status: "missing".into(),
        format: None,
        report_path: None,
        imported_at_unix: None,
        report_modified_unix: None,
        files: Vec::new(),
        unmatched_files: 0,
        diagnostics: Vec::new(),
    };
    let world = svelo_engine::architecture_world(&graph, &calls, &cov);
    let ev = Evidence::new(graph, Vec::new(), &calls, world);
    state::from_evidence(ev, Some(w))
}

// SPEC: R4
#[test]
fn world_grid_handles_zero_negative_tiny_and_non_finite_viewports() {
    assert!(
        DEFAULT_STEP.is_finite() && (24.0..=64.0).contains(&DEFAULT_STEP),
        "DEFAULT_STEP should be a sensible pixel spacing, got {DEFAULT_STEP}"
    );
    let empty_cases = [
        (0.0, 0.0, DEFAULT_STEP),
        (0.0, 600.0, DEFAULT_STEP),
        (800.0, 0.0, DEFAULT_STEP),
        (-100.0, 600.0, DEFAULT_STEP),
        (800.0, -50.0, DEFAULT_STEP),
        (800.0, 600.0, 0.0),
        (800.0, 600.0, -16.0),
        (f64::NAN, 600.0, DEFAULT_STEP),
        (800.0, f64::INFINITY, DEFAULT_STEP),
        (800.0, 600.0, f64::NAN),
        // Tiny viewport smaller than a single grid cell produces no interior lines.
        (20.0, 30.0, 48.0),
        (48.0, 48.0, 48.0),
    ];
    for (w, h, step) in empty_cases {
        let path = world_grid::grid_path(w, h, step);
        assert!(
            path.is_empty(),
            "grid_path({w}, {h}, {step}) must be empty, got `{path}`"
        );
    }
}

// SPEC: R4
#[test]
fn world_grid_generates_deterministic_crisp_bounded_svg_lines() {
    let p1 = world_grid::grid_path(800.0, 600.0, 40.0);
    let p2 = world_grid::grid_path(800.0, 600.0, 40.0);
    assert_eq!(p1, p2, "grid generation must be deterministic");

    let segs = parse_grid_segments(&p1);
    let mut xs: Vec<f64> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for (x1, y1, x2, y2) in segs {
        if (x1 - x2).abs() < 1e-6 {
            assert!((y1 - 0.0).abs() < 1e-6 && (y2 - 600.0).abs() < 1e-6);
            assert!(x1 > 0.0 && x1 < 800.0);
            xs.push(x1);
        } else {
            assert!((y1 - y2).abs() < 1e-6);
            assert!((x1 - 0.0).abs() < 1e-6 && (x2 - 800.0).abs() < 1e-6);
            assert!(y1 > 0.0 && y1 < 600.0);
            ys.push(y1);
        }
    }
    assert_eq!(
        xs.len(),
        19,
        "800px / 40px yields 19 interior vertical lines"
    );
    assert_eq!(
        ys.len(),
        14,
        "600px / 40px yields 14 interior horizontal lines"
    );
    assert!(xs.windows(2).all(|w| (w[1] - w[0] - 40.0).abs() < 1e-3));
    assert!(ys.windows(2).all(|w| (w[1] - w[0] - 40.0).abs() < 1e-3));

    // Bounded line count on huge viewports and tiny steps (no runaway SVG path).
    const { assert!(MAX_LINES_PER_AXIS >= 64 && MAX_LINES_PER_AXIS <= 256) };
    for (label, w, h, step) in [
        ("huge viewport", 100_000.0, 100_000.0, 40.0),
        ("tiny step", 800.0, 600.0, 0.1),
    ] {
        let huge = world_grid::grid_path(w, h, step);
        let bounded = parse_grid_segments(&huge);
        assert!(!bounded.is_empty(), "{label} should still draw a grid");
        assert!(
            bounded.len() <= MAX_LINES_PER_AXIS * 2,
            "{label}: {} segments exceed 2 * MAX_LINES_PER_AXIS ({})",
            bounded.len(),
            MAX_LINES_PER_AXIS * 2
        );
        assert!(
            huge.len() < 32_768,
            "{label}: SVG path length {} must stay bounded",
            huge.len()
        );
    }
}

// SPEC: R4
#[test]
fn edge_tier_contract_covers_selected_dense_and_small_worlds() {
    assert_eq!(DENSE_ARROW_THRESHOLD, 20);
    assert!((OPACITY_FOCUSED - 0.95).abs() < 1e-6);
    assert!((OPACITY_STANDARD - 0.85).abs() < 1e-6);
    assert!((OPACITY_DENSE_NEUTRAL - 0.42).abs() < 1e-6);
    assert!((OPACITY_DIMMED - 0.18).abs() < 1e-6);

    // Selected service: incident edges glow at 0.95, non-incident dim to 0.18.
    assert_eq!(arrows::edge_tier(true, true, false, 3), (false, 0.95));
    assert_eq!(arrows::edge_tier(true, true, true, 40), (false, 0.95));
    assert_eq!(arrows::edge_tier(true, false, false, 3), (true, 0.18));
    assert_eq!(arrows::edge_tier(true, false, true, 40), (true, 0.18));

    // Unselected dense world (> 20 arrows): neutral dims to 0.42, cycles stay bright.
    assert_eq!(arrows::edge_tier(false, false, false, 21), (true, 0.42));
    assert_eq!(arrows::edge_tier(false, false, true, 21), (false, 0.95));

    // Unselected small world (<= 20 arrows): standard legible prominence.
    assert_eq!(arrows::edge_tier(false, false, false, 20), (false, 0.85));
    assert_eq!(arrows::edge_tier(false, false, true, 20), (false, 0.85));
}

// SPEC: R4
#[test]
fn services_draw_focuses_incident_and_dims_background_when_selected() {
    let mut w = make_services_world(
        4,
        &[
            (0, 1, Kind::HttpCall),
            (1, 2, Kind::Event),
            (2, 3, Kind::HttpCall),
            (3, 2, Kind::HttpCall),
            (3, 0, Kind::HttpCall),
        ],
    );
    let centre = |a: usize| (a as f64 * 240.0 + 40.0, (a % 2) as f64 * 140.0 + 40.0);

    // Select island 1: 0->1 (incoming) & 1->2 (outgoing) are incident; 2<->3 & 3->0 dim to 0.18.
    w.select_area(Some(1));
    w.filter.flow = true;
    let d = draw(&w, &w.visible(), centre);
    assert!(
        d.strokes[0].curves.is_empty(),
        "no incident cycle on island 1"
    );
    assert_eq!(
        d.strokes[1].curves.matches('Q').count(),
        1,
        "incident incoming Q curve"
    );
    assert!(!d.strokes[1].dimmed && (d.strokes[1].opacity - OPACITY_FOCUSED).abs() < 1e-6);
    assert_eq!(
        d.strokes[2].heads.matches('Z').count(),
        1,
        "incident outgoing event"
    );
    assert!(!d.strokes[2].dimmed && (d.strokes[2].opacity - OPACITY_FOCUSED).abs() < 1e-6);

    assert_eq!(
        d.dimmed[0].curves.matches('Q').count(),
        2,
        "non-incident cycle 2<->3 dimmed"
    );
    assert!(d.dimmed[0].dimmed && (d.dimmed[0].opacity - OPACITY_DIMMED).abs() < 1e-6);
    assert_eq!(
        d.dimmed[2].curves.matches('Q').count(),
        1,
        "non-incident 3->0 dimmed"
    );
    assert!(d.dimmed[2].dimmed && (d.dimmed[2].opacity - OPACITY_DIMMED).abs() < 1e-6);
    assert_eq!(
        d.flows.len(),
        2,
        "FlowDots animate only focused incident carriers, not 0.18 background edges"
    );

    // Select island 2: incident cyclic 2<->3 glow at 0.95 while non-incident 0->1 & 3->0 dim.
    w.select_area(Some(2));
    let d2 = draw(&w, &w.visible(), centre);
    assert_eq!(d2.strokes[0].curves.matches('Q').count(), 2);
    assert!(!d2.strokes[0].dimmed && (d2.strokes[0].opacity - OPACITY_FOCUSED).abs() < 1e-6);
    assert_eq!(d2.dimmed[2].curves.matches('Q').count(), 2);
    assert!(d2.dimmed[2].dimmed && (d2.dimmed[2].opacity - OPACITY_DIMMED).abs() < 1e-6);
}

// SPEC: R4
#[test]
fn services_draw_attenuates_dense_unselected_neutral_arrows_only() {
    let centre = |a: usize| (a as f64 * 120.0, (a % 3) as f64 * 90.0);

    // Dense world (> 20 arrows): 2 cyclic (0<->1) + 20 non-cyclic DAG edges = 22 arrows.
    let mut dense_deps = vec![(0, 1, Kind::HttpCall), (1, 0, Kind::HttpCall)];
    for from in 0..7 {
        for to in (from + 1)..8 {
            if (from, to) != (0, 1) && dense_deps.len() < 22 {
                dense_deps.push((from, to, Kind::HttpCall));
            }
        }
    }
    let dense_w = make_services_world(8, &dense_deps);
    let dense = draw(&dense_w, &dense_w.visible(), centre);
    assert_eq!(dense.strokes[0].heads.matches('Z').count(), 2);
    assert!(
        !dense.strokes[0].dimmed && (dense.strokes[0].opacity - OPACITY_FOCUSED).abs() < 1e-6,
        "cyclic arrows stay bright in dense unselected worlds"
    );
    assert_eq!(dense.strokes[2].heads.matches('Z').count(), 20);
    assert!(
        dense.strokes[2].dimmed && (dense.strokes[2].opacity - OPACITY_DENSE_NEUTRAL).abs() < 1e-6,
        "neutral arrows attenuate to 0.42 when > 20 arrows are drawn"
    );
    assert!(dense.dimmed.iter().all(|s| s.curves.is_empty()));

    // Small world (== 20 arrows): all arrows stay legible at standard prominence (not dimmed).
    let small_w = make_services_world(8, &dense_deps[..20]);
    let small = draw(&small_w, &small_w.visible(), centre);
    assert!(!small.strokes[0].dimmed && (small.strokes[0].opacity - OPACITY_STANDARD).abs() < 1e-6);
    assert!(!small.strokes[2].dimmed && (small.strokes[2].opacity - OPACITY_STANDARD).abs() < 1e-6);
    assert!(small.dimmed.iter().all(|s| s.curves.is_empty()));
}

// SPEC: R4
#[test]
fn services_view_fills_tiered_edges_with_dimmed_under_focused() {
    let mut w = make_services_world(
        4,
        &[
            (0, 1, Kind::HttpCall),
            (1, 2, Kind::HttpCall),
            (2, 3, Kind::HttpCall),
        ],
    );
    w.select_area(Some(0));
    let state = services_state(w);
    let world = state.services.as_ref().expect("services world");
    let mut model = StartModel::default();
    services_view::fill(&mut model, &StartModel::default(), &state, world, "demo");

    let non_empty: Vec<StartEdges> = model
        .services
        .edges
        .iter()
        .filter(|e| !e.curves.is_empty() || !e.heads.is_empty())
        .collect();
    assert!(
        non_empty.len() >= 2,
        "selected view must emit dimmed background and focused foreground edge tiers"
    );
    let first_focused = non_empty
        .iter()
        .position(|e| !e.dimmed)
        .expect("focused edge tier");
    let last_dimmed = non_empty
        .iter()
        .rposition(|e| e.dimmed)
        .expect("dimmed background edge tier");
    assert!(
        last_dimmed < first_focused,
        "dimmed background edges must render beneath focused edges"
    );
    assert!((non_empty[last_dimmed].opacity - OPACITY_DIMMED).abs() < 1e-4);
    assert!((non_empty[first_focused].opacity - OPACITY_FOCUSED).abs() < 1e-4);
}

// SPEC: R4
#[test]
fn start_world_renders_layer0_grid_behind_untouched_unit_lattice() {
    let data = ui_file("../svelo-desktop-ui/ui/start_data.slint");
    let start_data_block = &data[data.find("export global StartData").expect("StartData")..];
    assert!(
        start_data_block.contains("property <string> grid;"),
        "StartData must expose `grid` path property for Layer 0"
    );
    let edges_start = data.find("export struct StartEdges").expect("StartEdges");
    let edges_end = edges_start + data[edges_start..].find('}').expect("closing brace");
    let edges_block = &data[edges_start..=edges_end];
    assert!(edges_block.contains("dimmed: bool") && edges_block.contains("opacity: float"));

    let world = ui_file("../svelo-desktop-ui/ui/start_world.slint");
    let stage = &world[world
        .find("export component StartStage")
        .expect("StartStage")..];
    let grid_pos = stage
        .find("StartData.grid")
        .expect("StartStage must render StartData.grid on Layer 0");
    let lattice_pos = stage
        .find("StartData.model.lattice")
        .expect("isometric UnitPath lattice must remain");
    let plates_pos = stage.find("StartData.model.plates").expect("plates");
    assert!(
        grid_pos < lattice_pos && lattice_pos < plates_pos,
        "cockpit grid must sit on Layer 0 behind UnitPath lattice and plates"
    );

    let grid_end = grid_pos + stage[grid_pos..].find('}').expect("grid block end");
    let grid_block = &stage[grid_pos.saturating_sub(80)..=grid_end];
    assert!(grid_block.contains("PixelPath"), "grid uses PixelPath");
    let op_pos = grid_block.find("opacity:").expect("grid opacity");
    let op_str = grid_block[op_pos + 8..]
        .split(';')
        .next()
        .expect("opacity value")
        .trim();
    let op: f32 = op_str.parse().expect("numeric subtle grid opacity");
    assert!(op > 0.0 && op <= 0.15, "grid opacity {op} must be subtle");

    let lat_start = stage[..lattice_pos]
        .rfind("UnitPath")
        .expect("UnitPath lattice");
    let lat_end = lattice_pos + stage[lattice_pos..].find('}').expect("lattice end");
    let lat_block = &stage[lat_start..=lat_end];
    assert!(
        lat_block.contains("stroke-width: 0.5px;") && lat_block.contains("opacity: 0.45;"),
        "existing isometric UnitPath lattice must stay untouched"
    );

    let start_ui = ui_file("src/start_ui.rs");
    assert!(start_ui.contains("mod world_grid;"));
    assert!(start_ui.contains("world_grid::grid_path(") && start_ui.contains(".set_grid("));
}

// SPEC: R4
#[test]
fn start_world_pin_has_cockpit_accent_elevation_and_theme_tokens() {
    let world = ui_file("../svelo-desktop-ui/ui/start_world.slint");
    let pin_start = world.find("component Pin inherits").expect("Pin component");
    let pin_end = world.find("component PinDot").expect("PinDot component");
    let pin = &world[pin_start..pin_end];

    assert!(pin.contains("in property <bool> selected"));
    assert!(pin.contains("pin.cyclic || pin.findings > 0"));
    assert!(pin.contains("Theme.cycle") && pin.contains("Theme.accent"));
    assert!(pin.contains("Theme.incoming") && pin.contains("Theme.border"));
    assert!(
        pin.matches("root.selected").count() >= 2,
        "Pin must apply active highlight styling via root.selected"
    );

    let blur_pos = pin.find("drop-shadow-blur:").expect("Pin drop-shadow-blur");
    let blur_expr = pin[blur_pos..].split(';').next().expect("blur expression");
    let px_vals: Vec<f32> = blur_expr
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
        .filter_map(|t| t.strip_suffix("px")?.parse::<f32>().ok())
        .collect();
    let max_blur = px_vals.iter().copied().fold(0.0_f32, f32::max);
    let min_blur = px_vals.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(
        max_blur >= 18.0 && min_blur <= 10.0,
        "Pin hover elevation must strengthen drop-shadow-blur (>=18px vs <=10px), got `{blur_expr}`"
    );

    let stage = &world[world
        .find("export component StartStage")
        .expect("StartStage")..];
    let pin_use = stage.find("if !p.collapsed: Pin {").expect("Pin instance");
    let pin_use_end = pin_use + stage[pin_use..].find('}').expect("Pin instance end");
    assert!(
        stage[pin_use..pin_use_end].contains("selected:"),
        "StartStage must pass active `selected` state to Pin"
    );

    // Zero literal font-size / font-weight in start_world.slint (mirrors platform.rs).
    for line in world.lines() {
        for rest in line
            .split("font-size:")
            .skip(1)
            .chain(line.split("font-weight:").skip(1))
        {
            let val = rest.split(';').next().unwrap_or(rest);
            let has_literal = val
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-')
                .any(|w| {
                    w.strip_suffix("px")
                        .is_some_and(|n| n.parse::<f32>().is_ok())
                        || w.parse::<u32>().is_ok_and(|n| n >= 100)
                });
            assert!(
                !has_literal,
                "literal font token in start_world.slint: {line}"
            );
        }
    }
}

// SPEC: R4
#[test]
fn start_world_edge_hierarchy_flow_contrast_and_arch_dimming_invariant() {
    let sample = StartEdges {
        curves: "M 0 0 Q 50 20 100 0".into(),
        heads: "M 72 10 L 64 6 L 64 14 Z".into(),
        tone: 1,
        dimmed: true,
        opacity: OPACITY_DIMMED,
    };
    assert!(sample.dimmed && (sample.opacity - 0.18).abs() < 1e-6);

    let world = ui_file("../svelo-desktop-ui/ui/start_world.slint");
    let flow_dot_start = world.find("component FlowDot inherits").expect("FlowDot");
    let flow_dots_start = world.find("component FlowDots inherits").expect("FlowDots");
    let hover_start = world.find("component HoverTip inherits").expect("HoverTip");
    let flow_dot = &world[flow_dot_start..flow_dots_start];
    let flow_dots = &world[flow_dots_start..hover_start];
    assert!(
        flow_dot.contains("in property <bool> focused") && flow_dot.matches("focused").count() >= 2,
        "FlowDot must support heightened contrast via `focused`"
    );
    assert!(
        flow_dots.contains("focused:") && flow_dots.contains("StartData.model.services.selected"),
        "FlowDots must forward service selection focus to FlowDot"
    );

    let stage = &world[world
        .find("export component StartStage")
        .expect("StartStage")..];
    let arch_start = stage
        .find("if StartData.model.arrows != \"\"")
        .expect("Arch arrows");
    let svc_start = stage
        .find("for e in StartData.model.services.edges:")
        .expect("Services edges");
    let flow_start = stage
        .find("if StartData.model.services.flow:")
        .expect("FlowDots mount");

    let arch_block = &stage[arch_start..svc_start];
    assert_eq!(
        arch_block
            .matches("opacity: StartData.model.arrows-hot != \"\" ? 0.18 : 0.4;")
            .count(),
        2,
        "Arch-World cycle arrow background dimming invariant must remain intact"
    );
    assert_eq!(
        arch_block.matches("opacity: 0.95;").count(),
        2,
        "Arch-World hot cycle arrows must stay at 0.95 opacity"
    );

    let svc_block = &stage[svc_start..flow_start];
    assert_eq!(
        svc_block
            .matches("for e in StartData.model.services.edges: PixelPath")
            .count(),
        2
    );
    assert!(svc_block.contains("e.opacity") && svc_block.contains("e.dimmed"));
    assert!(
        !svc_block.contains("opacity: 0.85;"),
        "Services edges must not hardcode flat 0.85 opacity"
    );

    let view = ui_file("src/start_ui/view.rs");
    assert!(
        view.contains("(m.arrows_hot, m.heads_hot) = (hot_curves.into(), hot_heads.into());"),
        "view.rs Arch-World cycle hot-edge partition must stay intact"
    );
}

/// Build a `ServicesWorld` with duplicate deployment labels (`dev::shop` and
/// `prod::shop`, both `"shop"`) and a project whose `title()` differs from its
/// pin `label()` (`"com.acme:checkout-service"` vs `"checkout"`).
fn make_ambiguous_pin_world() -> ServicesWorld {
    let project = |path: &str, name: &str| ServiceProject {
        id: format!("project:{path}/pom.xml"),
        name: name.into(),
        path: path.into(),
        manifest: format!("{path}/pom.xml"),
        ecosystem: "maven".into(),
        kind: "application".into(),
        runtime: None,
        evidence: Vec::new(),
    };
    let shop = project("services/shop", "shop");
    let checkout = project("services/checkout", "com.acme:checkout-service");
    let service = |id: &str, compose: &str| Service {
        id: id.into(),
        name: "shop".into(),
        compose_file: compose.into(),
        build_context: None,
        networks: Vec::new(),
        profiles: Vec::new(),
        project: Some(shop.id.clone()),
    };
    let topology = ServiceTopology {
        schema_version: 1,
        root: "/repo".into(),
        monorepo: true,
        services: vec![
            service("dev::shop", "dev/compose.yaml"),
            service("prod::shop", "prod/compose.yaml"),
        ],
        projects: vec![shop, checkout],
        complete: true,
        ..Default::default()
    };
    let mut w = ServicesWorld::new(Arc::new(Ok(topology))).expect("services world");
    w.set_islands(None, true);
    w
}

// SPEC: R4
#[test]
fn services_pin_selection_uses_selected_area_for_distinct_and_duplicate_labels() {
    let mut state = services_state(make_ambiguous_pin_world());
    let fill_for = |st: &mut StartState, area: Option<usize>| -> StartModel {
        st.services.as_mut().expect("world").select_area(area);
        let world = st.services.as_ref().expect("world");
        let mut m = StartModel::default();
        services_view::fill(&mut m, &StartModel::default(), st, world, "demo");
        m
    };
    let highlighted = |m: &StartModel| -> Vec<i32> {
        m.pins
            .iter()
            .filter(|p| m.services.selected_area == p.area + 1)
            .map(|p| p.area)
            .collect()
    };

    // Unselected: selected_area == 0 and no pin matches.
    let none = fill_for(&mut state, None);
    assert_eq!(none.services.selected.as_str(), "");
    assert_eq!(none.services.selected_area, 0);
    assert!(highlighted(&none).is_empty());

    // Island::title() != Island::label() ("com.acme:checkout-service" vs "checkout").
    let checkout_area = 2usize;
    let w = state.services.as_ref().expect("world");
    assert_ne!(
        w.island(checkout_area).title(),
        w.island(checkout_area).label()
    );
    let distinct = fill_for(&mut state, Some(checkout_area));
    let pin = distinct
        .pins
        .iter()
        .find(|p| p.area == checkout_area as i32)
        .expect("checkout pin");
    assert_ne!(distinct.services.selected.as_str(), pin.name.as_str());
    assert_eq!(distinct.services.selected_area, pin.area + 1);
    assert_eq!(highlighted(&distinct), vec![checkout_area as i32]);

    // Duplicate deployment labels ("shop" for dev::shop & prod::shop): only active area matches.
    let shops: Vec<i32> = distinct
        .pins
        .iter()
        .filter(|p| p.name.as_str() == "shop")
        .map(|p| p.area)
        .collect();
    assert_eq!(shops, vec![0, 1]);
    for active in [0usize, 1usize] {
        let m = fill_for(&mut state, Some(active));
        assert_eq!(m.services.selected_area, active as i32 + 1);
        assert_eq!(highlighted(&m), vec![active as i32]);
    }
}

// SPEC: R4
#[test]
fn start_world_binds_services_pin_selection_by_selected_area() {
    let data = ui_file("../svelo-desktop-ui/ui/start_data.slint");
    let sv_start = data
        .find("export struct StartServices")
        .expect("StartServices");
    let sv_end = sv_start + data[sv_start..].find('}').expect("StartServices end");
    assert!(
        data[sv_start..=sv_end].contains("selected-area: int"),
        "StartServices must expose 1-based `selected-area: int`"
    );

    let world = ui_file("../svelo-desktop-ui/ui/start_world.slint");
    let stage = &world[world
        .find("export component StartStage")
        .expect("StartStage")..];
    assert_eq!(
        stage
            .matches("StartData.model.services.selected-area == p.area + 1")
            .count(),
        2,
        "PinDot and Pin must both bind Services selection by 1-based selected-area"
    );
    assert!(
        !stage.contains("services.selected == p.name"),
        "Services pin selection must not compare title string against pin label"
    );
}
