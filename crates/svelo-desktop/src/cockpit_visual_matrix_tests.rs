//! Cross-platform 4-theme visual regression matrix for the Mission Control
//! Visual Cockpit (`SPEC: R7`): exercises `AppWindow` on `MinimalSoftwareWindow`
//! with `ElementHandle` geometry/text checks and pixel buffer inspection across
//! macOS (0), Windows (1), and Linux (2) × `Cockpit Dark` & `Cockpit Light`
//! (plus `Graphite`, `Standard`, and `Solarized` samples) for:
//! (a) Left Icon-Rail + Telemetry Header (loaded project & `EmptyStart`),
//! (b) `⌘K` / `Ctrl+K` Command Palette Overlay,
//! (c) Start Bento Telemetry + World-Map (wide & 500 px narrow),
//! (d) Quality Goals Cockpit Scorecards (wide 2-col & 500 px narrow),
//! (e) Testability Split Analytics (wide & 500 px narrow).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::{ComponentHandle, ModelRc, PhysicalSize, SharedString, VecModel};
use svelo_engine::analysis::{
    RULE_HIGH_CONCRETE_FAN_OUT, RULE_UNTESTED_MODULE, TESTABILITY_LIMITATION,
};

use crate::ui::{
    AppWindow, ArcGoal, ArcGoalBreach, ArcGoalFinding, ArcGoalKpi, ArcGoalMetric, ArcGoalSource,
    ArcGoals, ArchitectureData, ArchitectureModel, CommandPaletteData, DocItem, HeaderTelemetry,
    KpiItem, PaletteItem, PaneItem, QualityData, QualityModel, RecentItem, StartBentoCell,
    StartBentoData, StartCrumb, StartData, StartEdges, StartModel, StartPin, StartServices,
    SubProjectItem, TestabilityBucketItem, TestabilityCockpitData, TestabilityRowItem, Theme,
};

type Rgb = (u8, u8, u8);

const PLATFORMS: [(i32, &str); 3] = [(0, "macos"), (1, "windows"), (2, "linux")];

const COCKPIT_LOOKS: [(i32, bool, &str); 2] =
    [(3, true, "cockpit-dark"), (3, false, "cockpit-light")];

const MATRIX_LOOKS: [(i32, bool, &str); 5] = [
    (3, true, "cockpit-dark"),
    (3, false, "cockpit-light"),
    (2, true, "graphite-dark"),
    (0, false, "standard-light"),
    (1, true, "solarized-dark"),
];

const RAIL_LABELS: [&str; 13] = [
    "Start",
    "Architecture",
    "Graph",
    "Matrix",
    "Calls",
    "Services",
    "Data",
    "Runtime",
    "Screens",
    "Access layers",
    "Domain",
    "Quality",
    "Security",
];

thread_local! {
    static ACTIVE_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct Pixels;

impl slint::platform::Platform for Pixels {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        ACTIVE_WINDOW.with(|slot| {
            let win = slot
                .borrow()
                .clone()
                .unwrap_or_else(|| MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer));
            Ok(win as Rc<dyn slint::platform::WindowAdapter>)
        })
    }
}

struct MatrixHarness {
    window: Rc<MinimalSoftwareWindow>,
    ui: AppWindow,
    platform: i32,
    family: i32,
    dark: bool,
}

impl MatrixHarness {
    fn new(w: usize, h: usize) -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(PhysicalSize::new(w as u32, h as u32));
        ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
        let _ = slint::platform::set_platform(Box::new(Pixels));
        let _ = slint::select_bundled_translation("en");
        let ui = AppWindow::new().expect("AppWindow");
        crate::format::wire(&ui);
        let theme = ui.global::<Theme>();
        let (platform, family, dark) = (theme.get_platform(), theme.get_family(), theme.get_dark());
        ui.show().expect("shown");
        Self {
            window,
            ui,
            platform,
            family,
            dark,
        }
    }

    fn resize(&self, w: usize, h: usize) {
        self.window.set_size(PhysicalSize::new(w as u32, h as u32));
    }

    fn set_look(&self, platform: i32, family: i32, dark: bool) {
        self.ui.global::<Theme>().set_platform(platform);
        self.ui.invoke_set_look(family, dark);
    }

    fn frame(&self, w: usize, h: usize) -> Vec<PremultipliedRgbaColor> {
        let mut buf = vec![PremultipliedRgbaColor::default(); w * h];
        self.window.request_redraw();
        self.window.draw_if_needed(|r| {
            r.render(&mut buf, w);
        });
        buf
    }

    fn visible(&self, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(&self.ui, label).find(|e| e.size().width > 0.0)
    }

    fn texts_in(&self, min_x: f32, min_y: f32, max_y: f32) -> Vec<(String, ElementHandle)> {
        ElementHandle::find_by_element_type_name(&self.ui, "Text")
            .filter(|e| {
                let p = e.absolute_position();
                e.size().width > 0.0 && p.x >= min_x && p.y >= min_y && p.y < max_y
            })
            .filter_map(|e| e.accessible_label().map(|l| (l.to_string(), e)))
            .collect()
    }

    /// Window-coordinate Y of the body top (accounting for Slint's drawn MenuBar).
    fn abs_body_top(&self, vp_h: usize) -> f32 {
        let menubar_h = (vp_h as f32 - self.ui.get_content_height()).max(0.0);
        menubar_h + self.ui.get_body_top()
    }

    fn load_project(&self, view: &str, telemetry: HeaderTelemetry) {
        self.ui.set_docs(rows(vec![DocItem {
            name: "svelo-cockpit".into(),
            path: "/tmp/svelo-cockpit".into(),
            ..Default::default()
        }]));
        self.ui.set_active_doc(0);
        self.ui.set_has_doc(true);
        self.ui.set_loading(false);
        self.ui.set_error(SharedString::new());
        self.ui.set_project("svelo-cockpit".into());
        self.ui.set_tab(view.into());
        self.ui.set_panes(rows(vec![PaneItem {
            id: 1,
            view: view.into(),
            ..Default::default()
        }]));
        self.ui.set_telemetry(telemetry);
    }

    fn show_empty_start(&self) {
        self.ui.set_docs(rows(Vec::<DocItem>::new()));
        self.ui.set_active_doc(-1);
        self.ui.set_has_doc(false);
        self.ui.set_loading(false);
        self.ui.set_project(SharedString::new());
        self.ui.set_sub_projects(rows(Vec::<SubProjectItem>::new()));
        self.ui.set_telemetry(HeaderTelemetry::default());
        self.ui.set_recent(rows(vec![RecentItem {
            name: "service-shop".into(),
            path: "/tmp/service-shop".into(),
        }]));
    }
}

impl Drop for MatrixHarness {
    fn drop(&mut self) {
        let theme = self.ui.global::<Theme>();
        theme.set_platform(self.platform);
        theme.set_family(self.family);
        theme.set_dark(self.dark);
    }
}

struct Fixtures;

impl Fixtures {
    fn telemetry() -> HeaderTelemetry {
        HeaderTelemetry {
            measured: true,
            score: "74.5".into(),
            decoupling: "81.2%".into(),
            cycles: 2,
            cycles_known: true,
            loc: "24.6k".into(),
        }
    }

    fn sub_projects() -> ModelRc<SubProjectItem> {
        rows(vec![
            SubProjectItem {
                name: "svelo-core".into(),
                kind: "crate".into(),
                path: "crates/svelo-core".into(),
            },
            SubProjectItem {
                name: "svelo-desktop".into(),
                kind: "crate".into(),
                path: "crates/svelo-desktop".into(),
            },
        ])
    }

    fn palette_items() -> ModelRc<PaletteItem> {
        rows(vec![
            PaletteItem {
                label: "Start".into(),
                detail: SharedString::new(),
                kind: "view".into(),
                badge: "View".into(),
            },
            PaletteItem {
                label: "crates/svelo-desktop".into(),
                detail: "crates/svelo-desktop/src".into(),
                kind: "module".into(),
                badge: "Module".into(),
            },
            PaletteItem {
                label: "Toggle dark/light".into(),
                detail: SharedString::new(),
                kind: "action".into(),
                badge: "Action".into(),
            },
        ])
    }

    fn bento_cells() -> ModelRc<StartBentoCell> {
        let cells: Vec<StartBentoCell> = (0..64)
            .map(|i| {
                let (row, col) = (i / 8, i % 8);
                let cyclic = (row == 0 && col == 1) || (row == 1 && col == 0);
                let count = i32::from(row != col && (row > col || cyclic)) * 3;
                StartBentoCell {
                    row,
                    col,
                    count,
                    intensity: if count > 0 { 0.65 } else { 0.0 },
                    diagonal: row == col,
                    cyclic,
                }
            })
            .collect();
        rows(cells)
    }

    fn bento() -> StartBentoData {
        StartBentoData {
            shown: true,
            score_measured: true,
            score_value: "74.5".into(),
            score_ring: "M 50 4 A 46 46 0 1 1 4.00 50.00".into(),
            score_level: 1,
            decoupling_measured: true,
            decoupling_value: "81.2%".into(),
            decoupling_ring: "M 50 13 A 37 37 0 1 1 15.80 35.80".into(),
            propagation_measured: true,
            propagation_value: "28.4%".into(),
            propagation_ring: "M 50 21 A 29 29 0 0 1 78.30 56.10".into(),
            dsm_size: 8,
            dsm_total_packages: 14,
            dsm_back_edges: 3,
            dsm_cycle_groups: 2,
            dsm_truncated: true,
            dsm_cells: Self::bento_cells(),
            trend_has_data: true,
            trend_area: "M 6 38 L 125 14 L 244 20 L 244 42 L 6 42 Z".into(),
            trend_line: "M 6 38 L 125 14 L 244 20".into(),
            trend_dot: "M 244 16.4 A 3.6 3.6 0 1 1 244 23.6 A 3.6 3.6 0 1 1 244 16.4".into(),
            trend_delta: "+6.2".into(),
            trend_rising: true,
            trend_from: "2026-01-01".into(),
            trend_to: "2026-12-30".into(),
            trend_snapshots: 12,
            ..Default::default()
        }
    }

    fn start_pins() -> ModelRc<StartPin> {
        let pin = |area, name: &str, cyclic, x: f32, w: f32| StartPin {
            area,
            name: name.into(),
            module: true,
            entries: 1,
            cyclic,
            svc: 1,
            path: "rust".into(),
            x,
            y: 68.0,
            w,
            ..Default::default()
        };
        rows(vec![
            pin(0, "api", false, 44.0, 132.0),
            pin(1, "billing", true, 204.0, 136.0),
        ])
    }

    fn start_model() -> StartModel {
        let edge = |curves: &str, heads: &str, tone, dimmed, opacity| StartEdges {
            curves: curves.into(),
            heads: heads.into(),
            tone,
            dimmed,
            opacity,
        };
        StartModel {
            ready: true,
            bento: Self::bento(),
            crumbs: rows(vec![StartCrumb {
                label: "Your services".into(),
                last: true,
                services: true,
            }]),
            cycle_groups: KpiItem {
                label: "area cycle groups".into(),
                value: "0".into(),
                ..Default::default()
            },
            areas: rows(vec![
                SharedString::from("Choose a service…"),
                SharedString::from("api"),
            ]),
            services: StartServices {
                available: true,
                shown: true,
                deployments: rows(vec![SharedString::from("All")]),
                complete: true,
                communicates: true,
                selected: "api".into(),
                selected_area: 1,
                islands: 3,
                local: 3,
                connections: 2,
                edges: rows(vec![
                    edge(
                        "M 90 150 Q 200 120 310 150",
                        "M 250 138 L 242 134 L 242 142 Z",
                        2,
                        true,
                        0.18,
                    ),
                    edge(
                        "M 90 100 Q 200 70 310 100",
                        "M 250 88 L 242 84 L 242 92 Z",
                        1,
                        false,
                        0.95,
                    ),
                ]),
                ..Default::default()
            },
            pins: Self::start_pins(),
            ..Default::default()
        }
    }

    fn compact_goal() -> ArcGoal {
        let met = |l: &str, v: &str, bar_fill| ArcGoalMetric {
            label: l.into(),
            value: v.into(),
            bar_fill,
        };
        let kpi = |l: &str| ArcGoalKpi {
            label: l.into(),
            value: "0".into(),
        };
        let src = |l: &str, present| ArcGoalSource {
            label: l.into(),
            present,
        };
        ArcGoal {
            name: "Modular core".into(),
            priority: "P1".into(),
            attribute: "Maintainability".into(),
            sub_attribute: "Modularity".into(),
            status: "no_findings".into(),
            ring_path: "M 50 10 A 40 40 0 1 1 11.96 37.64".into(),
            ring_tone: "no_findings".into(),
            evidence_present: 4,
            evidence_total: 5,
            active_kpis: rows(vec![
                met("Propagation cost max", "0.25", 0.25),
                met("Production modules", "42", -1.0),
            ]),
            zero_kpis: rows(vec![
                kpi("Tangledness"),
                kpi("Sdp violations"),
                kpi("Cycle groups"),
            ]),
            source_items: rows(vec![
                src("Static analysis", true),
                src("Runtime profile", false),
            ]),
            gaps: rows(vec![SharedString::from("Compact goal gap")]),
            ..Default::default()
        }
    }

    fn goals_model() -> ArchitectureModel {
        let findings: Vec<ArcGoalFinding> = (0..6)
            .map(|i| ArcGoalFinding {
                id: format!("tall-finding-{i}").into(),
                severity: "error".into(),
                message: "Domain layer imports infrastructure adapter".into(),
                file: "crates/svelo-core/src/lib.rs".into(),
                line: 42 + i,
                location: format!("crates/svelo-core/src/lib.rs:{}", 42 + i).into(),
            })
            .collect();
        let tall = ArcGoal {
            name: "Low latency".into(),
            priority: "P0".into(),
            attribute: "Performance efficiency".into(),
            enforce: true,
            status: "findings".into(),
            ring_path: "M 50 10 A 40 40 0 0 1 73.51 82.36".into(),
            ring_tone: "findings".into(),
            evidence_present: 2,
            evidence_total: 5,
            threshold_breaches: rows(vec![ArcGoalBreach {
                metric: "p95_latency_ms".into(),
                actual: "420.5".into(),
                limit: "250".into(),
                message: "p95 latency above threshold".into(),
            }]),
            source_items: rows(vec![ArcGoalSource {
                label: "Runtime profile".into(),
                present: true,
            }]),
            findings: rows(findings),
            ..Default::default()
        };
        ArchitectureModel {
            state: 1,
            goals_view: true,
            goals: ArcGoals {
                configured: true,
                goals_count: 2,
                no_findings_count: 1,
                findings_count: 1,
                unassessed_count: 0,
                goals: rows(vec![Self::compact_goal(), tall]),
            },
            ..Default::default()
        }
    }

    fn testability_buckets() -> ModelRc<TestabilityBucketItem> {
        rows(
            [
                ("0-3", 410, 1.0_f32, false),
                ("4-7", 320, 320.0 / 410.0, false),
                ("8-11", 196, 196.0 / 410.0, false),
                ("12-15", 61, 61.0 / 410.0, true),
                ("16+", 34, 34.0 / 410.0, true),
            ]
            .into_iter()
            .map(|(l, count, bar_fill, exceeds)| TestabilityBucketItem {
                label: l.into(),
                count,
                bar_fill,
                exceeds_threshold: exceeds,
            })
            .collect(),
        )
    }

    fn testability_model(first_rule: &str) -> QualityModel {
        let row = |id: &str, rule: &str, node: &str, ratio: &str| TestabilityRowItem {
            id: id.into(),
            rule: rule.into(),
            node: node.into(),
            raw_node: node.into(),
            message: format!("{node}: {ratio}").into(),
            severity: "warning".into(),
            severity_variant: "warning".into(),
            ratio_label: ratio.into(),
            ratio_fill: 1.0,
            ratio_exceeds: true,
            can_locate: true,
        };
        let coupled = "crates/app/src/coupled_module.rs";
        let untested = "crates/core/src/untested.rs";
        QualityModel {
            loading: false,
            section: 11,
            scope_summary: "All packages".into(),
            status: "Analysis: ready".into(),
            status_slot: 0,
            status_detail: "2 / 2 matching records".into(),
            testability: TestabilityCockpitData {
                shown: true,
                production_modules: 1021,
                modules_with_tests: 689,
                untested_high_fan_in: 55,
                high_concrete_fan_out: 95,
                association_label: "689 / 1021".into(),
                ring_path: "M 50 10 A 40 40 0 1 1 14.43 31.70".into(),
                limitation: TESTABILITY_LIMITATION.into(),
                buckets: Self::testability_buckets(),
                rows: rows(vec![
                    row("r1", first_rule, coupled, "fan-out 15 / 12"),
                    row("r2", RULE_UNTESTED_MODULE, untested, "fan-in 6 / 4"),
                ]),
                total_findings: 2,
                filtered: false,
            },
            ..Default::default()
        }
    }
}

struct Checks;

impl Checks {
    fn loaded_rail(
        h: &MatrixHarness,
        buf: &[PremultipliedRgbaColor],
        w: usize,
        vp_h: usize,
        ctx: &str,
    ) {
        let rail_w = if h.ui.get_rail_expanded() && w >= 760 {
            224.0
        } else {
            66.0
        };
        assert_eq!(h.ui.get_body_left(), rail_w, "{ctx}: body-left mismatch");
        let body_top = h.abs_body_top(vp_h);
        let mut prev_y = body_top;
        for label in RAIL_LABELS {
            let item = h
                .visible(label)
                .unwrap_or_else(|| panic!("{ctx}: missing rail item {label:?}"));
            let (p, s) = (item.absolute_position(), item.size());
            assert!(
                p.x >= 0.0
                    && p.x + s.width <= rail_w + 0.5
                    && p.y >= prev_y - 0.5
                    && p.y + s.height <= vp_h as f32,
                "{ctx}: rail item {label:?} out of bounds: {p:?} {s:?}"
            );
            prev_y = p.y + s.height;
        }
        let cmd = ElementHandle::find_by_accessible_label(&h.ui, "Command palette")
            .find(|e| e.size().width > 0.0 && e.size().width <= rail_w + 0.5)
            .unwrap_or_else(|| panic!("{ctx}: missing rail Command palette trigger"));
        let (cp, cs) = (cmd.absolute_position(), cmd.size());
        assert!(
            cp.x >= 0.0
                && cp.x + cs.width <= rail_w + 0.5
                && cp.y >= prev_y - 0.5
                && cp.y + cs.height <= vp_h as f32,
            "{ctx}: rail Command palette button out of bounds: {cp:?} {cs:?}"
        );
        let panel_bg = rgb(buf[(body_top as usize + 2) * w + 2]);
        let rail_ink = ink_in_rect(
            buf,
            w,
            8..(rail_w as usize - 8),
            body_top as usize + 6..460,
            panel_bg,
        );
        assert!(
            rail_ink > 150,
            "{ctx}: rail drew too little ink ({rail_ink})"
        );
    }

    fn header_buttons_fit(h: &MatrixHarness, w: usize, header_top: f32, body_top: f32, ctx: &str) {
        let mut count = 0usize;
        for btn in ElementHandle::find_by_element_type_name(&h.ui, "Button") {
            let (p, s) = (btn.absolute_position(), btn.size());
            if s.width > 0.0 && p.y >= header_top - 1.0 && p.y < body_top {
                assert!(
                    p.x >= 0.0
                        && p.x + s.width <= w as f32 + 0.5
                        && p.y >= header_top - 0.5
                        && p.y + s.height <= body_top + 0.5,
                    "{ctx}: header button clipped/overflowed: {p:?} {s:?} (w={w})"
                );
                count += 1;
            }
        }
        assert!(
            count >= 3,
            "{ctx}: expected header action buttons ({count})"
        );
    }

    fn loaded_header(
        h: &MatrixHarness,
        buf: &[PremultipliedRgbaColor],
        w: usize,
        vp_h: usize,
        platform: i32,
        ctx: &str,
    ) -> (Rgb, Rgb) {
        let body_top = h.abs_body_top(vp_h);
        let header_top = body_top - 48.0;
        assert!(header_top >= 0.0, "{ctx}: header height < 48px");
        let expected_pill_h = if platform == 0 { 28.0 } else { 30.0 };
        let mut prev_right = 0.0_f32;
        for pill in [
            "Score: 74.5",
            "Decoupling: 81.2%",
            "Cycles: 2",
            "LOC: 24.6k",
        ] {
            let el = h
                .visible(pill)
                .unwrap_or_else(|| panic!("{ctx}: missing telemetry pill {pill:?}"));
            let (p, s) = (el.absolute_position(), el.size());
            assert!(
                p.x >= prev_right - 0.5
                    && p.x + s.width <= w as f32
                    && p.y >= header_top - 0.5
                    && p.y + s.height <= body_top + 0.5,
                "{ctx}: pill {pill:?} overflowed header [{header_top}..{body_top}]: {p:?} {s:?}"
            );
            assert!(
                (s.height - expected_pill_h).abs() < 1.0,
                "{ctx}: pill {pill:?} h={:.1} != {expected_pill_h}",
                s.height
            );
            prev_right = p.x + s.width;
        }
        Self::header_buttons_fit(h, w, header_top, body_top, ctx);
        for (txt, el) in h.texts_in(0.0, header_top, body_top) {
            let (p, s) = (el.absolute_position(), el.size());
            assert!(
                p.x + s.width <= w as f32 && p.y + s.height <= body_top + 1.0,
                "{ctx}: header text {txt:?} overflowed: {p:?} {s:?}"
            );
        }
        if platform == 0 {
            assert!(
                h.visible("K").is_some() && h.visible("Ctrl+K").is_none(),
                "{ctx}: macOS header must show command-K, not Ctrl+K"
            );
        } else {
            assert!(
                h.visible("Ctrl+K").is_some(),
                "{ctx}: platform {platform} header must show Ctrl+K"
            );
        }
        let panel_bg = rgb(buf[(header_top as usize + 4) * w + (w - 4)]);
        let border_bg = rgb(buf[(body_top as usize - 1) * w + (w - 4)]);
        (panel_bg, border_bg)
    }

    fn compact_header_no_overflow(h: &MatrixHarness, w: usize, vp_h: usize, ctx: &str) {
        let body_top = h.abs_body_top(vp_h);
        let header_top = body_top - 48.0;
        let mut prev_right = 0.0_f32;
        for pill in [
            "Score: 74.5",
            "Decoupling: 81.2%",
            "Cycles: 2",
            "LOC: 24.6k",
        ] {
            if let Some(el) = h.visible(pill) {
                let (p, s) = (el.absolute_position(), el.size());
                assert!(
                    p.x >= prev_right - 0.5
                        && p.x + s.width <= w as f32
                        && p.y >= header_top - 0.5
                        && p.y + s.height <= body_top + 0.5,
                    "{ctx}: pill {pill:?} overflowed header: {p:?} {s:?}"
                );
                prev_right = p.x + s.width;
            }
        }
        Self::header_buttons_fit(h, w, header_top, body_top, ctx);
        for (txt, el) in h.texts_in(0.0, header_top, body_top) {
            let (p, s) = (el.absolute_position(), el.size());
            assert!(
                p.x + s.width <= w as f32 && p.y + s.height <= body_top + 1.0,
                "{ctx}: header text {txt:?} overflowed: {p:?} {s:?}"
            );
        }
    }

    fn empty_start(
        h: &MatrixHarness,
        buf: &[PremultipliedRgbaColor],
        w: usize,
        vp_h: usize,
        ctx: &str,
    ) -> Rgb {
        assert_eq!(h.ui.get_body_left(), 0.0, "{ctx}: EmptyStart hides rail");
        for hidden in ["Graph", "Matrix", "Quality", "Security"] {
            assert!(
                h.visible(hidden).is_none(),
                "{ctx}: EmptyStart must hide rail item {hidden:?}"
            );
        }
        for shown in ["Recent projects", "service-shop"] {
            let el = h
                .visible(shown)
                .unwrap_or_else(|| panic!("{ctx}: missing {shown:?}"));
            assert!(
                el.absolute_position().x + el.size().width <= w as f32,
                "{ctx}: {shown:?} overflowed"
            );
        }
        rgb(buf[(vp_h - 4) * w + (w - 4)])
    }

    fn palette_card(
        h: &MatrixHarness,
        buf: &[PremultipliedRgbaColor],
        w: usize,
        vp_h: usize,
        ctx: &str,
    ) -> (Rgb, Rgb) {
        let card = ElementHandle::find_by_accessible_label(&h.ui, "Command palette")
            .find(|e| e.size().width > 260.0)
            .unwrap_or_else(|| panic!("{ctx}: missing CommandPalette modal card"));
        let (cp, cs) = (card.absolute_position(), card.size());
        let right_margin = w as f32 - (cp.x + cs.width);
        assert!(
            (cp.x - right_margin).abs() <= 2.0,
            "{ctx}: modal card not horizontally centered: left={} right={right_margin}",
            cp.x
        );
        assert!(
            cp.x >= 15.0
                && cp.x + cs.width <= w as f32 - 15.0
                && cp.y >= 15.0
                && cp.y + cs.height <= vp_h as f32 - 15.0,
            "{ctx}: modal card outside viewport {w}x{vp_h}: {cp:?} {cs:?}"
        );
        for label in [
            "Start",
            "crates/svelo-desktop",
            "Toggle dark/light",
            "↑↓ navigate · Enter open · Esc close",
        ] {
            let el = ElementHandle::find_by_accessible_label(&h.ui, label)
                .find(|e| e.size().width > 0.0 && e.absolute_position().x >= cp.x)
                .unwrap_or_else(|| panic!("{ctx}: missing palette item {label:?}"));
            let (ep, es) = (el.absolute_position(), el.size());
            assert!(
                ep.x >= cp.x
                    && ep.x + es.width <= cp.x + cs.width + 0.5
                    && ep.y >= cp.y
                    && ep.y + es.height <= cp.y + cs.height + 0.5,
                "{ctx}: palette element {label:?} outside card"
            );
        }
        let x0 = (cp.x as usize) + 12;
        let x1 = ((cp.x + cs.width) as usize).saturating_sub(12);
        let y0 = (cp.y as usize) + 56;
        let y1 = ((cp.y + cs.height) as usize).saturating_sub(36);
        let panel_bg = rgb(buf[(y1 - 4) * w + (x1 - 4)]);
        let footer_bg = rgb(buf[((cp.y + cs.height) as usize - 14) * w + (x1 - 4)]);
        let ink = ink_in_rect(buf, w, x0..x1, y0..y1, panel_bg);
        assert!(
            ink > 200,
            "{ctx}: palette results list drew too little ink ({ink})"
        );
        (panel_bg, footer_bg)
    }

    fn start_frame(h: &MatrixHarness, w: usize, vp_h: usize, wide: bool, ctx: &str) {
        let g = h.visible("Core telemetry").expect("gauge");
        let d = h.visible("Coupling matrix (DSM)").expect("dsm");
        let t = h.visible("Score trend").expect("trend");
        let wtitle = h.visible("Your services").expect("world title");
        if wide {
            assert!(
                g.absolute_position().x < d.absolute_position().x
                    && d.absolute_position().x < t.absolute_position().x
                    && (g.absolute_position().y - t.absolute_position().y).abs() < 20.0
                    && wtitle.absolute_position().y > g.absolute_position().y + 120.0,
                "{ctx}: 3 bento cards must sit horizontally above World-Map"
            );
        } else {
            assert!(
                d.absolute_position().y > g.absolute_position().y + 100.0
                    && t.absolute_position().y > d.absolute_position().y + 100.0
                    && wtitle.absolute_position().y > t.absolute_position().y + 100.0,
                "{ctx}: 500px pane must stack bento cards above World-Map"
            );
        }
        for req in [
            "74.5",
            "81.2%",
            "28.4%",
            "14 packages total",
            "Top 8 of 14 packages",
            "▲ +6.2",
            "api",
            "billing",
        ] {
            assert!(h.visible(req).is_some(), "{ctx}: missing {req:?}");
        }
        let body_top = h.abs_body_top(vp_h);
        for (txt, el) in h.texts_in(h.ui.get_body_left(), body_top, vp_h as f32) {
            let right = el.absolute_position().x + el.size().width;
            assert!(
                right <= w as f32 - 8.0,
                "{ctx}: right-edge clipping on {txt:?} (right={right:.1})"
            );
        }
    }

    fn goals_layout(h: &MatrixHarness, w: usize, vp_h: usize, wide: bool, ctx: &str) {
        let g0 = h.visible("Modular core").expect("goal 0");
        let g1 = h.visible("Low latency").expect("goal 1");
        if wide {
            assert!(
                g1.absolute_position().x > g0.absolute_position().x + 200.0
                    && (g1.absolute_position().y - g0.absolute_position().y).abs() < 40.0,
                "{ctx}: wide must lay out 2 columns"
            );
        } else {
            assert!(
                (g1.absolute_position().x - g0.absolute_position().x).abs() < 20.0
                    && g1.absolute_position().y > g0.absolute_position().y + 80.0,
                "{ctx}: 500px must stack 1 column"
            );
        }
        for req in ["4/5", "2/5", "3 defect KPIs at 0", "●", "○"] {
            assert!(h.visible(req).is_some(), "{ctx}: missing {req:?}");
        }
        assert!(h.visible("Tangledness").is_none(), "{ctx}: folded KPI");
        let bounded = h.visible("Propagation cost max").expect("bounded KPI");
        let unbounded = h.visible("Production modules").expect("unbounded KPI");
        let has_bar_under = |lbl: &ElementHandle| {
            let lp = lbl.absolute_position();
            ElementHandle::find_by_element_type_name(&h.ui, "Rectangle").any(|e| {
                let (p, s) = (e.absolute_position(), e.size());
                (s.height - 4.0).abs() < 0.5
                    && s.width > 30.0
                    && (p.x - lp.x).abs() < 6.0
                    && p.y > lp.y
                    && p.y < lp.y + 34.0
            })
        };
        assert!(has_bar_under(&bounded), "{ctx}: bounded KPI needs 4px bar");
        assert!(
            !has_bar_under(&unbounded),
            "{ctx}: unbounded raw count must NOT render a bar"
        );
        let limit = w as f32 - 12.0;
        for (txt, el) in h.texts_in(h.ui.get_body_left(), h.abs_body_top(vp_h), vp_h as f32) {
            let right = el.absolute_position().x + el.size().width;
            assert!(right <= limit, "{ctx}: overflow {txt:?} right={right:.1}");
        }
    }

    fn goals_sibling_height(
        h: &MatrixHarness,
        buf: &[PremultipliedRgbaColor],
        w: usize,
        vp_h: usize,
        ctx: &str,
    ) {
        let g0 = h.visible("Modular core").expect("goal 0");
        let footer = h.visible("• Compact goal gap").expect("compact footer");
        let tall = h.visible("tall-finding-5").expect("tall finding");
        let footer_bot = (footer.absolute_position().y + footer.size().height) as usize;
        let tall_bot = (tall.absolute_position().y + tall.size().height) as usize;
        assert!(tall_bot > footer_bot + 160, "{ctx}: tall sibling height");
        let accent = h.ui.global::<Theme>().get_accent();
        let want = (accent.red(), accent.green(), accent.blue());
        let (py, x0) = (
            (g0.absolute_position().y + 16.0) as usize,
            g0.absolute_position().x as usize,
        );
        let bar_x = (x0.saturating_sub(110)..x0.saturating_sub(60))
            .find(|&x| rgb(buf[py * w + x]) == want)
            .unwrap_or_else(|| panic!("{ctx}: missing left accent bar on compact goal"));
        let bar_end = (py..vp_h)
            .rev()
            .find(|&y| rgb(buf[y * w + bar_x]) == want)
            .unwrap_or(0);
        assert!(
            bar_end <= footer_bot + 35,
            "{ctx}: short sibling stretched (bar_end={bar_end}, footer={footer_bot})"
        );
    }

    fn histogram_symmetry(h: &MatrixHarness, ctx: &str) {
        let card = ElementHandle::find_by_element_type_name(&h.ui, "HistogramCard")
            .find(|e| e.size().width > 0.0)
            .unwrap_or_else(|| panic!("{ctx}: missing HistogramCard"));
        let (cx, cw) = (card.absolute_position().x, card.size().width);
        let (pl, pr) = (cx + 12.0, cx + cw - 12.0);
        let mid = |e: &ElementHandle| e.absolute_position().x + e.size().width / 2.0;
        let (b0, b2, b3, b4) = (
            h.visible("0-3").expect("0-3"),
            h.visible("8-11").expect("8-11"),
            h.visible("12-15").expect("12-15"),
            h.visible("16+").expect("16+"),
        );
        let ly = b0.absolute_position().y;
        let rects: Vec<_> = ElementHandle::find_by_element_type_name(&h.ui, "Rectangle")
            .filter(|e| {
                let (p, s) = (e.absolute_position(), e.size());
                p.x >= cx && p.x <= cx + cw + 40.0 && p.y >= ly - 75.0 && p.y < ly && s.height > 0.0
            })
            .collect();
        let mut bars: Vec<(f32, f32)> = rects
            .iter()
            .filter(|e| {
                (15.0..=45.0).contains(&e.size().width) && (3.0..=47.0).contains(&e.size().height)
            })
            .map(|e| {
                (
                    e.absolute_position().x,
                    e.absolute_position().x + e.size().width,
                )
            })
            .collect();
        bars.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(bars.len(), 5, "{ctx}: expected 5 histogram bars: {bars:?}");
        let (lpad, rpad) = (bars[0].0 - cx, cx + cw - bars[4].1);
        assert!(
            bars[0].0 >= pl && bars[4].1 <= pr && (lpad - rpad).abs() <= 1.0,
            "{ctx}: asymmetric/overflowing bars pads=({lpad:.1},{rpad:.1})"
        );
        let div = rects
            .iter()
            .find(|e| (e.size().width - 1.0).abs() < 0.5 && e.size().height > 50.0)
            .unwrap_or_else(|| panic!("{ctx}: missing >= 12 divider"));
        let (dcx, exp) = (mid(div), pl + (pr - pl) * 0.6);
        let mid_23 = (mid(&b2) + mid(&b3)) / 2.0;
        assert!(
            (dcx - exp).abs() <= 1.0 && (dcx - mid_23).abs() <= 1.0,
            "{ctx}: >= 12 divider shifted (dcx={dcx:.1}, exp={exp:.1}, mid23={mid_23:.1})"
        );
        assert!(
            b4.absolute_position().x + b4.size().width <= pr + 0.5,
            "{ctx}: 16+ label overflowed plot right {pr:.1}"
        );
    }

    fn testability_texts(h: &MatrixHarness, w: usize, vp_h: usize, wide: bool, ctx: &str) {
        let hist = h.visible("0-3").expect("0-3");
        let ring = h.visible("689 / 1021").expect("ring");
        if wide {
            assert!(
                ring.absolute_position().x > hist.absolute_position().x + 200.0,
                "{ctx}: wide must show histogram & association ring side by side"
            );
        } else {
            assert!(
                ring.absolute_position().y > hist.absolute_position().y + 40.0,
                "{ctx}: 500px must stack histogram above ring"
            );
        }
        Self::histogram_symmetry(h, ctx);
        let top = hist.absolute_position().y.min(ring.absolute_position().y) - 60.0;
        let margin = if wide { 12.0 } else { 8.0 };
        for (txt, el) in h.texts_in(h.ui.get_body_left(), top, vp_h as f32) {
            let low = txt.to_ascii_lowercase();
            assert!(
                !txt.contains('%') && !low.contains("score") && low != "pass",
                "{ctx}: ADR 0003 forbids %/score/pass in testability: {txt:?}"
            );
            assert!(
                el.absolute_position().x + el.size().width <= w as f32 - margin,
                "{ctx}: overflow on {txt:?}"
            );
        }
    }

    fn triage_rule_unelided(
        h: &MatrixHarness,
        base: &QualityModel,
        alt: &QualityModel,
        w: usize,
        vp_h: usize,
        ctx: &str,
    ) {
        let buf_a = h.frame(w, vp_h);
        let cell = h
            .visible(RULE_HIGH_CONCRETE_FAN_OUT)
            .unwrap_or_else(|| panic!("{ctx}: missing rule cell"));
        let (cp, cs) = (cell.absolute_position(), cell.size());
        let (x0, y0, rw, rh) = (
            cp.x.floor() as usize,
            cp.y.floor() as usize,
            cs.width.floor() as usize,
            cs.height.floor() as usize,
        );
        h.ui.global::<QualityData>().set_model(alt.clone());
        let buf_b = h.frame(w, vp_h);
        h.ui.global::<QualityData>().set_model(base.clone());
        let _ = h.frame(w, vp_h);
        let differs = (0..rh).any(|dy| {
            let start = (y0 + dy) * w + x0;
            buf_a[start..start + rw]
                .iter()
                .zip(&buf_b[start..start + rw])
                .any(|(a, b)| rgb(*a) != rgb(*b))
        });
        assert!(
            differs,
            "{ctx}: rule `{RULE_HIGH_CONCRETE_FAN_OUT}` truncated in {rw}px cell"
        );
    }
}

fn rows<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn rgb(p: PremultipliedRgbaColor) -> Rgb {
    (p.red, p.green, p.blue)
}

fn ink_in_rect(
    buf: &[PremultipliedRgbaColor],
    w: usize,
    xs: std::ops::Range<usize>,
    ys: std::ops::Range<usize>,
    bg: Rgb,
) -> usize {
    ys.map(|y| {
        buf[y * w + xs.start..y * w + xs.end]
            .iter()
            .filter(|p| rgb(**p) != bg)
            .count()
    })
    .sum()
}

// SPEC: R7
#[test]
fn shell_rail_and_telemetry_header_matrix_loaded_and_empty_start() {
    let (w, vp_h) = (1480usize, 920usize);
    let h = MatrixHarness::new(w, vp_h);
    h.load_project("graph", Fixtures::telemetry());
    h.ui.set_sub_projects(Fixtures::sub_projects());

    for (platform, pname) in PLATFORMS {
        h.resize(w, vp_h);
        let mut surfaces = BTreeSet::new();
        for (family, dark, lname) in MATRIX_LOOKS {
            h.set_look(platform, family, dark);
            let ctx = format!("{pname} {lname} loaded");
            let buf = h.frame(w, vp_h);
            Checks::loaded_rail(&h, &buf, w, vp_h, &ctx);
            surfaces.insert(Checks::loaded_header(&h, &buf, w, vp_h, platform, &ctx));
        }
        assert_eq!(
            surfaces.len(),
            MATRIX_LOOKS.len(),
            "{pname}: shell surfaces must differ across 5 looks: {surfaces:?}"
        );
        for (cw, ch) in [(1280usize, 920usize), (1180, 920), (700, 720)] {
            h.resize(cw, ch);
            for (family, dark, lname) in COCKPIT_LOOKS {
                h.set_look(platform, family, dark);
                let buf = h.frame(cw, ch);
                let ctx = format!("{pname} {lname} {cw}px shell");
                Checks::loaded_rail(&h, &buf, cw, ch, &ctx);
                Checks::compact_header_no_overflow(&h, cw, ch, &ctx);
            }
        }
    }

    h.resize(w, vp_h);
    h.show_empty_start();
    for (platform, pname) in PLATFORMS {
        let mut empty_bgs = BTreeSet::new();
        for (family, dark, lname) in COCKPIT_LOOKS {
            h.set_look(platform, family, dark);
            let buf = h.frame(w, vp_h);
            let ctx = format!("{pname} {lname} empty-start");
            empty_bgs.insert(Checks::empty_start(&h, &buf, w, vp_h, &ctx));
        }
        assert_eq!(empty_bgs.len(), 2, "{pname}: EmptyStart Dark vs Light");
    }
}

// SPEC: R7
#[test]
fn command_palette_overlay_matrix_across_platforms_and_cockpit_themes() {
    let (wide_w, wide_h) = (1480usize, 920usize);
    let h = MatrixHarness::new(wide_w, wide_h);
    h.load_project("graph", Fixtures::telemetry());
    let pal = h.ui.global::<CommandPaletteData>();
    pal.set_items(Fixtures::palette_items());
    pal.set_selected(0);

    for (platform, pname) in PLATFORMS {
        h.resize(wide_w, wide_h);
        let mut footers = BTreeSet::new();
        for (family, dark, lname) in MATRIX_LOOKS {
            h.set_look(platform, family, dark);
            pal.set_open(false);
            let closed = h.frame(wide_w, wide_h);
            pal.set_open(true);
            let open = h.frame(wide_w, wide_h);
            let ctx = format!("{pname} {lname} wide palette");
            if platform == 0 {
                assert!(
                    h.visible("K").is_some() && h.visible("Ctrl+K").is_none(),
                    "{ctx}: macOS shortcut glyph"
                );
            } else {
                assert!(h.visible("Ctrl+K").is_some(), "{ctx}: {pname} Ctrl+K glyph");
            }
            let (_, footer_bg) = Checks::palette_card(&h, &open, wide_w, wide_h, &ctx);
            footers.insert(footer_bg);
            assert_ne!(
                rgb(closed[140 * wide_w + 120]),
                rgb(open[140 * wide_w + 120]),
                "{ctx}: backdrop must dim content outside modal card"
            );
        }
        assert_eq!(
            footers.len(),
            MATRIX_LOOKS.len(),
            "{pname}: palette footer surfaces must differ across 5 looks: {footers:?}"
        );

        h.resize(500, 820);
        for (family, dark, lname) in COCKPIT_LOOKS {
            h.set_look(platform, family, dark);
            let open = h.frame(500, 820);
            let ctx = format!("{pname} {lname} 500px palette");
            let _ = Checks::palette_card(&h, &open, 500, 820, &ctx);
        }
    }
}

// SPEC: R7
#[test]
fn start_bento_and_world_map_matrix_wide_and_500px_narrow() {
    let (wide_w, wide_h) = (1480usize, 1200usize);
    let h = MatrixHarness::new(wide_w, wide_h);
    h.load_project("start", Fixtures::telemetry());
    h.ui.global::<StartData>()
        .set_model(Fixtures::start_model());
    h.ui.global::<StartData>()
        .set_grid("M 40 0 L 40 420 M 80 0 L 80 420 M 0 40 L 480 40".into());

    for (platform, pname) in PLATFORMS {
        h.resize(wide_w, wide_h);
        let mut bgs = BTreeSet::new();
        for (family, dark, lname) in MATRIX_LOOKS {
            h.set_look(platform, family, dark);
            let buf = h.frame(wide_w, wide_h);
            let ctx = format!("{pname} {lname} wide start");
            Checks::start_frame(&h, wide_w, wide_h, true, &ctx);
            bgs.insert(rgb(buf[(wide_h - 4) * wide_w + (wide_w - 4)]));
        }
        assert_eq!(bgs.len(), MATRIX_LOOKS.len(), "{pname}: distinct theme bgs");

        let (nw, nh) = (556usize, 1400usize);
        h.resize(nw, nh);
        for (family, dark, lname) in COCKPIT_LOOKS {
            h.set_look(platform, family, dark);
            let _ = h.frame(nw, nh);
            let ctx = format!("{pname} {lname} 500px start");
            Checks::start_frame(&h, nw, nh, false, &ctx);
        }
    }
}

// SPEC: R7
#[test]
fn quality_goals_cockpit_matrix_wide_two_col_and_500px_narrow() {
    let (wide_w, wide_h) = (1480usize, 2000usize);
    let h = MatrixHarness::new(wide_w, wide_h);
    h.load_project("architecture", Fixtures::telemetry());
    h.ui.global::<ArchitectureData>()
        .set_model(Fixtures::goals_model());

    for (platform, pname) in PLATFORMS {
        h.resize(wide_w, wide_h);
        let mut bgs = BTreeSet::new();
        for (family, dark, lname) in MATRIX_LOOKS {
            h.set_look(platform, family, dark);
            let buf = h.frame(wide_w, wide_h);
            let ctx = format!("{pname} {lname} wide goals");
            Checks::goals_layout(&h, wide_w, wide_h, true, &ctx);
            Checks::goals_sibling_height(&h, &buf, wide_w, wide_h, &ctx);
            bgs.insert(rgb(buf[(wide_h - 4) * wide_w + (wide_w - 4)]));
        }
        assert_eq!(bgs.len(), MATRIX_LOOKS.len(), "{pname}: distinct theme bgs");

        let (nw, nh) = (556usize, 2400usize);
        h.resize(nw, nh);
        for (family, dark, lname) in COCKPIT_LOOKS {
            h.set_look(platform, family, dark);
            let _ = h.frame(nw, nh);
            let ctx = format!("{pname} {lname} 500px goals");
            Checks::goals_layout(&h, nw, nh, false, &ctx);
        }
    }
}

// SPEC: R7
#[test]
fn testability_split_analytics_matrix_wide_and_500px_narrow() {
    let (wide_w, wide_h) = (1480usize, 1200usize);
    let base = Fixtures::testability_model(RULE_HIGH_CONCRETE_FAN_OUT);
    let alt = Fixtures::testability_model("testability-high-concrete-fan-ouW");
    let h = MatrixHarness::new(wide_w, wide_h);
    h.load_project("quality", Fixtures::telemetry());
    h.ui.global::<QualityData>().set_model(base.clone());

    for (platform, pname) in PLATFORMS {
        h.resize(wide_w, wide_h);
        let mut bgs = BTreeSet::new();
        for (family, dark, lname) in MATRIX_LOOKS {
            h.set_look(platform, family, dark);
            let buf = h.frame(wide_w, wide_h);
            let ctx = format!("{pname} {lname} wide testability");
            Checks::testability_texts(&h, wide_w, wide_h, true, &ctx);
            if family == 3 {
                Checks::triage_rule_unelided(&h, &base, &alt, wide_w, wide_h, &ctx);
            }
            bgs.insert(rgb(buf[(wide_h - 4) * wide_w + (wide_w - 4)]));
        }
        assert_eq!(bgs.len(), MATRIX_LOOKS.len(), "{pname}: distinct theme bgs");

        let (nw, nh) = (556usize, 1800usize);
        h.resize(nw, nh);
        for (family, dark, lname) in COCKPIT_LOOKS {
            h.set_look(platform, family, dark);
            let _ = h.frame(nw, nh);
            let ctx = format!("{pname} {lname} 500px testability");
            Checks::testability_texts(&h, nw, nh, false, &ctx);
        }
    }
}

// SPEC: R7
#[test]
fn rail_command_button_matches_platform_shortcut_without_clipping() {
    let (w, vp_h) = (1480usize, 920usize);
    let h = MatrixHarness::new(w, vp_h);
    h.load_project("graph", Fixtures::telemetry());

    // Collapsed 66px rail: centered shortcut pill without clipping.
    h.ui.set_rail_expanded(false);
    for (platform, pname) in PLATFORMS {
        for (family, dark, lname) in COCKPIT_LOOKS {
            h.set_look(platform, family, dark);
            let buf = h.frame(w, vp_h);
            let ctx = format!("{pname} {lname} collapsed rail cmd");
            let cmd = ElementHandle::find_by_accessible_label(&h.ui, "Command palette")
                .find(|e| e.size().width > 0.0 && e.size().width <= 66.5)
                .unwrap_or_else(|| panic!("{ctx}: missing rail Command palette trigger"));
            let (bp, bs) = (cmd.absolute_position(), cmd.size());
            let (y0, y1) = (bp.y - 1.0, bp.y + bs.height + 1.0);
            let rail_texts: Vec<_> = h
                .texts_in(0.0, y0, y1)
                .into_iter()
                .filter(|(_, el)| el.absolute_position().x < 66.0)
                .collect();
            let icons = ElementHandle::find_by_element_type_name(&h.ui, "Icon")
                .filter(|e| {
                    let p = e.absolute_position();
                    e.size().width > 0.0 && p.x < 66.0 && p.y >= y0 && p.y < y1
                })
                .count();
            let expected = if platform == 0 { "K" } else { "Ctrl+K" };
            let labels: Vec<&str> = rail_texts.iter().map(|(t, _)| t.as_str()).collect();
            assert_eq!(labels, vec![expected], "{ctx}: wrong rail shortcut text");
            assert!(
                platform == 0 || h.visible("K").is_none(),
                "{ctx}: stray macOS 'K' text must not appear on {pname}"
            );
            assert_eq!(
                icons,
                usize::from(platform == 0),
                "{ctx}: command icon visibility mismatch"
            );
            let (tp, ts) = (rail_texts[0].1.absolute_position(), rail_texts[0].1.size());
            let min_w = if platform == 0 { 4.0 } else { 24.0 };
            let centered = platform == 0 || ((tp.x + ts.width / 2.0) - 33.0).abs() <= 2.5;
            assert!(
                ts.width >= min_w && tp.x >= 5.0 && tp.x + ts.width <= 61.0 && centered,
                "{ctx}: {expected:?} clipped or off-center in 66px rail: {tp:?} {ts:?}"
            );
            let pill_bg = rgb(buf[(bp.y as usize + 3) * w + 12]);
            let (px0, px1) = if platform == 0 { (12, 54) } else { (6, 60) };
            let ink = ink_in_rect(
                &buf,
                w,
                px0..px1,
                (bp.y as usize + 4)..((bp.y + bs.height) as usize - 4),
                pill_bg,
            );
            assert!(ink > 20, "{ctx}: pill drew too little ink ({ink})");
        }
    }

    // Expanded 224px rail: full-width command trigger + platform keycap fit cleanly.
    h.ui.set_rail_expanded(true);
    for (platform, pname) in PLATFORMS {
        h.set_look(platform, 3, true);
        let _ = h.frame(w, vp_h);
        let ctx = format!("{pname} expanded rail cmd");
        let cmd = ElementHandle::find_by_accessible_label(&h.ui, "Command palette")
            .find(|e| e.size().width > 100.0 && e.size().width <= 224.5)
            .unwrap_or_else(|| panic!("{ctx}: missing expanded rail Command palette trigger"));
        let (bp, bs) = (cmd.absolute_position(), cmd.size());
        let texts: Vec<_> = h
            .texts_in(0.0, bp.y - 1.0, bp.y + bs.height + 1.0)
            .into_iter()
            .filter(|(_, el)| el.absolute_position().x < 224.0)
            .collect();
        let expected = if platform == 0 { "K" } else { "Ctrl+K" };
        assert!(
            texts.iter().any(|(t, _)| t == "Command palette")
                && texts.iter().any(|(t, _)| t == expected),
            "{ctx}: expected Command palette + {expected:?}, got {:?}",
            texts.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );
        for (txt, el) in &texts {
            let (tp, ts) = (el.absolute_position(), el.size());
            assert!(
                tp.x >= 4.0 && tp.x + ts.width <= 218.0,
                "{ctx}: {txt:?} clipped in 224px rail: {tp:?} {ts:?}"
            );
        }
    }
}
