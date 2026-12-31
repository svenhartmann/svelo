//! Pixel check of the Start tab in a split pane of about 500 px: the
//! header controls, the legend, the status figures and the footer's
//! search and area picker wrap or stack instead of running past the
//! card's right edge, where the card clips them.

use std::rc::Rc;

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::{ComponentHandle, ModelRc, PhysicalSize, VecModel};

slint::slint! {
    import { StartView, StartData } from "../svelo-desktop-ui/ui/start_view.slint";
    import { Theme } from "../svelo-desktop-ui/ui/theme.slint";
    export { StartData, Theme }
    export component Page inherits Window {
        StartView {}
    }
}

const W: usize = 500;
const H: usize = 820;
/// Strips of the card's padding next to its border: page padding 18,
/// card border 1, card padding 24 (the World's controls keep 12 px).
const LEFT: std::ops::Range<usize> = 21..29;
const RIGHT: std::ops::Range<usize> = W - 29..W - 21;

thread_local! {
    static ACTIVE_WINDOW: std::cell::RefCell<Option<Rc<MinimalSoftwareWindow>>> =
        const { std::cell::RefCell::new(None) };
}

struct Pixels;

impl slint::platform::Platform for Pixels {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        ACTIVE_WINDOW.with(|slot| {
            slot.borrow()
                .clone()
                .ok_or_else(|| slint::PlatformError::Other("no active software window".into()))
                .map(|w| w as Rc<dyn slint::platform::WindowAdapter>)
        })
    }
}

fn software_window() -> Rc<MinimalSoftwareWindow> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(W as u32, H as u32));
    ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    let _ = slint::platform::set_platform(Box::new(Pixels));
    window
}

fn frame(window: &MinimalSoftwareWindow) -> Vec<PremultipliedRgbaColor> {
    let mut buf = vec![PremultipliedRgbaColor::default(); W * H];
    window.request_redraw();
    window.draw_if_needed(|r| {
        r.render(&mut buf, W);
    });
    buf
}

fn texts(items: &[&str]) -> ModelRc<slint::SharedString> {
    ModelRc::new(VecModel::from(
        items.iter().map(|s| (*s).into()).collect::<Vec<_>>(),
    ))
}

/// The architecture World of a repository with a long name, as in the
/// split pane of the audit.
fn model(lens: i32, kpi: i32, services: bool) -> StartModel {
    let crumb = |label: &str, last: bool, services: bool| StartCrumb {
        label: label.into(),
        last,
        services,
    };
    StartModel {
        ready: true,
        lens,
        kpi,
        crumbs: ModelRc::new(VecModel::from(vec![
            crumb("", false, true),
            crumb("agent-a834101c366a70d0f", true, false),
        ])),
        can_back: true,
        cycle_groups: KpiItem {
            label: "area cycle groups".into(),
            value: "0".into(),
            ..Default::default()
        },
        areas: texts(&["Choose an area…", "crates/svelo-desktop"]),
        count: 1271,
        tiles: 400,
        services: StartServices {
            available: true,
            shown: services,
            deployments: texts(&["All", "checkout", "fulfillment"]),
            complete: true,
            islands: 14,
            local: 10,
            connections: 15,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The rows (y) where something is drawn into the card's right padding
/// but not into its left one: content cut off at the right edge. The
/// World and the rules span both strips alike.
fn cut_off(buf: &[PremultipliedRgbaColor]) -> Vec<usize> {
    let bg = buf[30 * W + W - 30];
    let ink = |y: usize, xs: std::ops::Range<usize>| {
        xs.into_iter().any(|x| {
            let p = buf[y * W + x];
            // The World's gradient differs by a shade between the sides.
            u16::from(p.red.abs_diff(bg.red))
                + u16::from(p.green.abs_diff(bg.green))
                + u16::from(p.blue.abs_diff(bg.blue))
                > 8
        })
    };
    (24..H - 24)
        .filter(|&y| ink(y, RIGHT) && !ink(y, LEFT))
        .collect()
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
    ModelRc::new(VecModel::from(cells))
}

const BENTO_LABELS: [&str; 8] = [
    "crates/svelo-desktop",
    "crates/svelo-engine",
    "crates/svelo-analysis",
    "crates/svelo-extract",
    "crates/svelo-core",
    "crates/svelo-report",
    "crates/svelo-store",
    "crates/svelo-services",
];

/// Realistic Start Bento telemetry payload for 500 px narrow-pane clipping checks (`SPEC: R3`).
fn bento_data(with_trend: bool) -> StartBentoData {
    let (area, line, delta, from, to) = if with_trend {
        (
            "M 0.0 36.0 L 125.0 14.0 L 250.0 20.0 L 250.0 48.0 L 0.0 48.0 Z",
            "M 0.0 36.0 L 125.0 14.0 L 250.0 20.0",
            "+6.2",
            "2026-01-01",
            "2026-12-30",
        )
    } else {
        ("", "", "", "", "")
    };
    StartBentoData {
        shown: true,
        score_measured: true,
        score_value: "74.5".into(),
        score_ring: "M 50 7 A 43 43 0 1 1 7.00 50.00".into(),
        score_level: 1,
        decoupling_measured: true,
        decoupling_value: "81.2%".into(),
        decoupling_ring: "M 50 18 A 32 32 0 1 1 19.60 40.10".into(),
        propagation_measured: true,
        propagation_value: "28.4%".into(),
        propagation_ring: "M 50 29 A 21 21 0 0 1 70.50 54.60".into(),
        dsm_size: 8,
        dsm_total_packages: 14,
        dsm_back_edges: 3,
        dsm_cycle_groups: 2,
        dsm_truncated: true,
        dsm_labels: texts(&BENTO_LABELS),
        dsm_cells: bento_cells(),
        trend_has_data: with_trend,
        trend_show_cta: !with_trend,
        trend_area: area.into(),
        trend_line: line.into(),
        trend_end_x: if with_trend { 250.0 } else { 0.0 },
        trend_end_y: if with_trend { 20.0 } else { 0.0 },
        trend_delta: delta.into(),
        trend_rising: with_trend,
        trend_from: from.into(),
        trend_to: to.into(),
        trend_snapshots: if with_trend { 12 } else { 1 },
        ..Default::default()
    }
}

/// Services World model exercising upgraded Pins, tiered StartEdges, and Layer-0 grid (`SPEC: R4`).
fn world_visual_model() -> StartModel {
    let mut base = model(0, 0, true);
    base.services.selected = "api".into();
    base.services.selected_area = 1;
    base.services.edges = ModelRc::new(VecModel::from(vec![
        StartEdges {
            curves: "M 90 150 Q 210 120 330 150".into(),
            heads: "M 260 138 L 252 134 L 252 142 Z".into(),
            tone: 2,
            dimmed: true,
            opacity: 0.18,
        },
        StartEdges {
            curves: "M 90 110 Q 210 80 330 110".into(),
            heads: "M 260 98 L 252 94 L 252 102 Z".into(),
            tone: 1,
            dimmed: false,
            opacity: 0.95,
        },
    ]));
    base.pins = ModelRc::new(VecModel::from(vec![
        StartPin {
            area: 0,
            name: "api".into(),
            module: true,
            entries: 1,
            svc: 1,
            path: "rust".into(),
            x: 64.0,
            y: 72.0,
            w: 132.0,
            ..Default::default()
        },
        StartPin {
            area: 1,
            name: "billing".into(),
            module: true,
            entries: 1,
            cyclic: true,
            svc: 1,
            path: "rust".into(),
            x: 224.0,
            y: 72.0,
            w: 136.0,
            ..Default::default()
        },
        StartPin {
            area: 2,
            name: "worker".into(),
            module: true,
            entries: 1,
            svc: 2,
            path: "rust".into(),
            x: 144.0,
            y: 160.0,
            w: 132.0,
            ..Default::default()
        },
    ]));
    base
}

#[test]
fn the_start_card_fits_a_narrow_pane() {
    let window = software_window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let with_bento = |lens: i32, services: bool, with_trend: bool| StartModel {
        bento: bento_data(with_trend),
        ..model(lens, 0, services)
    };
    let cases = [
        ("problems", model(0, 0, false)),
        ("explore NOC", model(1, 4, false)),
        ("test gaps", model(2, 0, false)),
        ("services", model(0, 0, true)),
        ("bento arch trend", with_bento(0, false, true)),
        ("bento git cta", with_bento(0, false, false)),
        ("bento services", with_bento(0, true, true)),
    ];
    for (name, m) in cases {
        page.global::<StartData>().set_model(m);
        let buf = frame(&window);
        let rows = cut_off(&buf);
        assert!(rows.is_empty(), "{name}: cut off at y {rows:?}");
    }
    // SPEC: R4 — verify Layer-0 vector grid, refined Pins, and tiered StartEdges at 500 px.
    let grid =
        super::world_grid::grid_path((W - 38) as f64, 420.0, super::world_grid::DEFAULT_STEP);
    page.global::<StartData>().set_grid(grid.into());
    page.global::<StartData>().set_model(world_visual_model());
    let buf = frame(&window);
    let rows = cut_off(&buf);
    assert!(
        rows.is_empty(),
        "world visual cockpit: cut off at y {rows:?}"
    );
}

// SPEC: R7
#[test]
fn start_card_fits_narrow_pane_across_platforms_and_cockpit_themes() {
    let window = software_window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let theme = page.global::<Theme>();
    let orig = (theme.get_platform(), theme.get_family(), theme.get_dark());
    let grid =
        super::world_grid::grid_path((W - 38) as f64, 420.0, super::world_grid::DEFAULT_STEP);
    page.global::<StartData>().set_grid(grid.into());

    let looks = [
        (3, true, "cockpit-dark"),
        (3, false, "cockpit-light"),
        (2, true, "graphite-dark"),
        (0, false, "standard-light"),
        (1, true, "solarized-dark"),
    ];
    let bento_arch = StartModel {
        bento: bento_data(true),
        ..model(0, 0, false)
    };
    let bento_svc = StartModel {
        bento: bento_data(true),
        ..model(0, 0, true)
    };
    let cases = [
        ("bento arch", &bento_arch),
        ("bento services", &bento_svc),
        ("world visual", &world_visual_model()),
    ];
    for (platform, pname) in [(0, "macos"), (1, "windows"), (2, "linux")] {
        let mut bgs = std::collections::BTreeSet::new();
        for (family, dark, lname) in looks {
            theme.set_platform(platform);
            theme.set_family(family);
            theme.set_dark(dark);
            for (cname, m) in cases {
                page.global::<StartData>().set_model(m.clone());
                let buf = frame(&window);
                let rows = cut_off(&buf);
                assert!(rows.is_empty(), "{pname} {lname} {cname}: y {rows:?}");
                let p = buf[(H - 2) * W + (W - 2)];
                bgs.insert((p.red, p.green, p.blue));
            }
        }
        assert_eq!(bgs.len(), looks.len(), "{pname}: distinct theme bgs");
    }
    theme.set_platform(orig.0);
    theme.set_family(orig.1);
    theme.set_dark(orig.2);
}
