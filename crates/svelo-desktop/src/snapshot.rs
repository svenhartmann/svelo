//! `SVELO_DESKTOP_SNAPSHOT=<file.png>`: render the window once every
//! document's analysis finished, write the PNG and quit.
//!
//! Before rendering, optionally: show the document at a tab index
//! (`SVELO_DESKTOP_DOC`), close tabs (`SVELO_DESKTOP_CLOSE=1,0`),
//! reveal a node by name
//! (`SVELO_DESKTOP_REVEAL=<name>`) or open a package as a breadcrumb
//! does (`SVELO_DESKTOP_OPEN=<name>`), hover a tree row
//! (`SVELO_DESKTOP_HOVER`), switch display (`SVELO_DESKTOP_DISPLAY`,
//! 0 tree, 1 network, 2 dependencies), open a matrix cell
//! (`SVELO_DESKTOP_MCELL=<name>:<col>`), switch tab
//! (`SVELO_DESKTOP_TAB`, in the focused pane), show an arc42 chapter's
//! Diagrams tab (`SVELO_DESKTOP_ARC_TAB=diagrams`) or open the Projects
//! menu (`SVELO_DESKTOP_MENU=projects`). Pane hooks: see
//! [`apply_pane_hooks`]; keys on the Start World: [`start_keys`].
//!
//! App shell: mark tabs dirty (`SVELO_DESKTOP_DIRTY=0,1`, before the
//! closes, so closing one shows the save prompt), press the window's close
//! button (`SVELO_DESKTOP_QUIT=1`), click at logical points
//! (`SVELO_DESKTOP_CLICK=x:y,rx:y`, `r`: right button; e.g. the menu bar Slint draws with
//! `SLINT_NO_MUDA=1`) and move the mouse to the last point after them
//! (`SVELO_DESKTOP_HOVER_AT=x:y`, opens a sub-menu; over a help
//! trigger it shows the tooltip after its delay), pin a sample tooltip
//! at a point ([`tip_hook`]) or type into the focused field ([`type_hook`]). Settings come from
//! `SVELO_DESKTOP_CONFIG_DIR` only; without it nothing is persisted.
//! Export without the save dialog: [`export_hook`]. View → Settings:
//! `crate::settings_view_ui::snapshot_hook`. View → Review decisions…:
//! `crate::review_decisions_ui::snapshot_hook`. File → Compare
//! architecture…: `crate::compare_ui::snapshot_hook`. File → Compose
//! projects…: `crate::project_set_ui::snapshot_hook`. Help → Metrics,
//! commands & MCP…: `crate::help_ui::snapshot_hook`. View → Analyze again,
//! after the dirty and simulation hooks: `SVELO_DESKTOP_REANALYZE=1`.

use std::cell::Cell;

use slint::{ComponentHandle, Model};

use crate::graph_ui::node_named;
use crate::panes_ui;
use crate::ui::AppWindow;

thread_local! {
    static SCHEDULED: Cell<bool> = const { Cell::new(false) };
}

fn env<T: std::str::FromStr>(key: &str) -> Option<T> {
    std::env::var(key).ok().and_then(|v| v.parse().ok())
}

pub fn schedule(ui: &AppWindow) {
    let Some(path) = std::env::var_os("SVELO_DESKTOP_SNAPSHOT") else {
        return;
    };
    if SCHEDULED.replace(true) {
        return;
    }
    if let Some(n) = env::<usize>("SVELO_DESKTOP_BENCH") {
        return crate::bench::run(ui, n);
    }
    if let Some(doc) = env::<i32>("SVELO_DESKTOP_DOC") {
        ui.invoke_select_doc(doc);
    }
    mark_dirty(&std::env::var("SVELO_DESKTOP_DIRTY").unwrap_or_default());
    // Comma-separated tab indexes, closed in order.
    let close = std::env::var("SVELO_DESKTOP_CLOSE").unwrap_or_default();
    for i in close.split(',').filter_map(|i| i.trim().parse().ok()) {
        ui.invoke_close_doc(i);
    }
    apply_view_hooks(ui);
    sim_hook(ui);
    if env::<String>("SVELO_DESKTOP_REANALYZE").as_deref() == Some("1") {
        ui.invoke_analyze_again();
    }
    apply_shell_hooks(ui);
    export_hook(ui);
    crate::review_decisions_ui::snapshot_hook(ui);
    crate::compare_ui::snapshot_hook(ui);
    crate::project_set_ui::snapshot_hook(ui);
    crate::help_ui::snapshot_hook(ui);
    let weak = ui.as_weak();
    // `SVELO_DESKTOP_HOLD=<seconds>`: keep the prepared view open that
    // long without writing a PNG (for renderer measurements), then quit.
    let hold = env::<u64>("SVELO_DESKTOP_HOLD");
    // `SVELO_DESKTOP_SNAPSHOT_MS=<ms>`: wait longer before the PNG, e.g.
    // for the Runtime tab's live reload (it checks its input once a second).
    let wait = env::<u64>("SVELO_DESKTOP_SNAPSHOT_MS").unwrap_or(900);
    let delay = hold.map_or(wait, |s| s * 1000);
    slint::Timer::single_shot(std::time::Duration::from_millis(delay), move || {
        let Some(ui) = weak.upgrade() else { return };
        if hold.is_none() {
            write_png(&ui, &path);
        }
        let _ = slint::quit_event_loop();
    });
}

/// `SVELO_DESKTOP_EXPORT=<format>:<path>[,…]`: export the focused
/// pane's view as File → Export does, but to `path` without the save
/// dialog (`format`: markdown, json, arc42, svg, png). Runs once the views
/// are drawn, before the snapshot, so the PNG shows the notice; logs each
/// result.
fn export_hook(ui: &AppWindow) {
    let Ok(spec) = std::env::var("SVELO_DESKTOP_EXPORT") else {
        return;
    };
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(500), move || {
        let Some(ui) = weak.upgrade() else { return };
        for item in spec.split(',') {
            let Some((format, path)) = item.split_once(':') else {
                continue;
            };
            let written = crate::export_ui::run(&ui, format, Some(path.trim().into()));
            eprintln!(
                "export {format}: {written:?}; notice {}: {}",
                ui.get_notice_kind(),
                ui.get_notice()
            );
        }
    });
}

/// `SVELO_DESKTOP_MQUERY=<text>`: search the Matrix, then leave the
/// tab and come back, so the snapshot shows the rebuilt view's state.
fn matrix_query_round_trip(ui: &AppWindow) {
    let Ok(q) = std::env::var("SVELO_DESKTOP_MQUERY") else {
        return;
    };
    ui.invoke_navigate("dsm".into());
    if let Some(id) = shown("dsm") {
        ui.invoke_m_search(id, q.into());
    }
    ui.invoke_navigate("graph".into());
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_navigate("dsm".into());
        }
    });
}

/// `SVELO_DESKTOP_SIM=<action>[:<arg>],…`: manual-simulation actions
/// of the shown Graph in order (`graph_ui::simulation::act`), after the
/// reveal hooks, e.g. `toggle,cut-out:1,confirm` (`cut-*` take a row,
/// `move` a module name, `cycle` a listed cycle's index).
fn sim_hook(ui: &AppWindow) {
    let Ok(spec) = std::env::var("SVELO_DESKTOP_SIM") else {
        return;
    };
    let Some(id) = shown("graph") else {
        return;
    };
    for item in spec.split(',') {
        let (action, arg) = item.split_once(':').unwrap_or((item, ""));
        // `explorer:<tab>` switches the explorer (1: Cycles); `plan` takes
        // `from>to`, a repair plan's cuts `a>b>c>d` (pairs, as its Preview).
        match action.trim() {
            "explorer" => ui.invoke_set_explorer_tab(id, arg.trim().parse().unwrap_or(0)),
            a => ui.invoke_graph_action(id, a.into(), arg.trim().replace('>', "\n").into()),
        }
    }
}

/// The id of a tab of `kind`, as the view bar would show it.
fn shown(kind: &str) -> Option<i32> {
    panes_ui::shown_id(kind).map(|id| id as i32)
}

/// `kind` or `kind:<node name>`.
fn view_spec(v: &str) -> (&str, Option<&str>) {
    match v.trim().split_once(':') {
        Some((kind, node)) => (kind.trim(), Some(node.trim())),
        None => (v.trim(), None),
    }
}

/// Show `spec` in the focused pane: its view, opened on its node (a Graph
/// on a package; a File view in a new tab).
fn show_left(ui: &AppWindow, spec: &str) {
    let (kind, node) = view_spec(spec);
    match node {
        Some(n) if kind == "graph" => {
            ui.invoke_navigate("graph".into());
            if let (Some(id), Some(n)) = (shown("graph"), node_named(n)) {
                ui.invoke_open_node(id, n as i32);
            }
        }
        Some(n) => {
            panes_ui::open_node(ui, kind, n, false);
        }
        None => ui.invoke_navigate(kind.into()),
    }
}

/// Panes, before the reveal hooks so those link across them: open views
/// in new tabs of the focused pane
/// (`SVELO_DESKTOP_VIEW_TABS=calls,graph:crates/a,file:src/x.rs`),
/// split into two panes (`SVELO_DESKTOP_SPLIT=graph:<scope>,file:<path>`,
/// left and right view, each `kind` or `kind:<node name>`; two Graphs on
/// different packages: `graph:a,graph:b`), set the divider
/// (`SVELO_DESKTOP_RATIO=0.6`), close a view tab
/// (`SVELO_DESKTOP_CLOSE_VIEW=<pane>:<tab>`) or focus a pane
/// (`SVELO_DESKTOP_FOCUS=0`).
fn apply_pane_hooks(ui: &AppWindow) {
    let tabs = std::env::var("SVELO_DESKTOP_VIEW_TABS").unwrap_or_default();
    for v in tabs.split(',').filter(|v| !v.trim().is_empty()) {
        match view_spec(v) {
            (kind, Some(node)) => {
                panes_ui::open_node(ui, kind, node, false);
            }
            (kind, None) => ui.invoke_open_view_tab(kind.into()),
        }
    }
    if let Some((left, right)) = env::<String>("SVELO_DESKTOP_SPLIT")
        .as_deref()
        .and_then(|v| v.split_once(','))
    {
        show_left(ui, left);
        match view_spec(right) {
            (kind, Some(node)) => {
                panes_ui::open_node(ui, kind, node, true);
            }
            (kind, None) => ui.invoke_split_view(kind.into()),
        }
    }
    if let Some(r) = env::<f32>("SVELO_DESKTOP_RATIO") {
        ui.invoke_set_pane_ratio(r);
    }
    let close = env::<String>("SVELO_DESKTOP_CLOSE_VIEW").and_then(|v| {
        let (p, t) = v.split_once(':')?;
        Some((p.trim().parse().ok()?, t.trim().parse().ok()?))
    });
    if let Some((p, t)) = close {
        ui.invoke_close_view_tab(p, t);
    }
    if let Some(p) = env::<i32>("SVELO_DESKTOP_FOCUS") {
        ui.invoke_focus_pane(p);
    }
}

/// "Follow left", after the pane hooks: switch it on
/// (`SVELO_DESKTOP_FOLLOW=1`), then navigate in the left pane as the
/// user would: open a package in a left Graph as a breadcrumb does
/// (`SVELO_DESKTOP_LEFT_OPEN=<name>`), expand a package row there or
/// in a left Matrix (`SVELO_DESKTOP_LEFT_EXPAND=<name>`), enter a World package
/// (`SVELO_DESKTOP_WORLD_OPEN=<area name>`, as a double-click) and go
/// back out (`SVELO_DESKTOP_WORLD_BACK=1`), or open a building-block
/// scope (`SVELO_DESKTOP_ARC_OPEN=<package>`). Logs the result.
fn follow_hooks(ui: &AppWindow) {
    use crate::ui::{ArchitectureData, StartData};
    if env::<String>("SVELO_DESKTOP_FOLLOW").as_deref() == Some("1") {
        ui.invoke_toggle_follow();
    }
    let left = panes_ui::layout().view(0).map_or(-1, |t| t.id as i32);
    left_hooks(ui, left);
    if let Some(n) = env::<String>("SVELO_DESKTOP_LEFT_EXPAND").and_then(|n| node_named(&n)) {
        let row = crate::instances::with(left as u32, |g: &mut crate::graph_ui::Graph| {
            g.g.view.rows.iter().position(|r| r.node == n)
        });
        match row {
            Some(Some(row)) => ui.invoke_toggle_row(left, row as i32),
            // Not a Graph: a left Matrix opens the package by node.
            None => ui.invoke_m_toggle(left, n as i32),
            Some(None) => {}
        }
    }
    if let Ok(name) = std::env::var("SVELO_DESKTOP_WORLD_OPEN") {
        let area = crate::documents::with_active_state(|s: &mut crate::start_ui::StartState| {
            s.area_named(&name)
        });
        if let Some(Some(area)) = area {
            ui.global::<StartData>().invoke_open_area(area as i32);
        }
    }
    if env::<String>("SVELO_DESKTOP_WORLD_BACK").as_deref() == Some("1") {
        ui.global::<StartData>().invoke_go_back();
    }
    if let Some(n) = env::<String>("SVELO_DESKTOP_ARC_OPEN").and_then(|n| node_named(&n)) {
        ui.global::<ArchitectureData>().invoke_navigate(n as i32);
    }
    pair_hooks(ui);
    let l = panes_ui::layout();
    let tabs: Vec<_> = (0..l.panes.len()).filter_map(|p| l.view(p)).collect();
    eprintln!("follow: {} tabs {tabs:?}", l.follow_left);
}

/// After the left navigations: switch the right pane's view through the
/// view bar (`SVELO_DESKTOP_RIGHT_VIEW=<kind>`), which it shows at
/// the left place while it follows, and press the World's Details button
/// (`SVELO_DESKTOP_WORLD_DETAILS=1`).
fn pair_hooks(ui: &AppWindow) {
    if let Ok(kind) = std::env::var("SVELO_DESKTOP_RIGHT_VIEW") {
        ui.invoke_focus_pane(1);
        ui.invoke_navigate(kind.as_str().into());
    }
    if env::<String>("SVELO_DESKTOP_WORLD_DETAILS").as_deref() == Some("1") {
        ui.global::<crate::ui::StartData>().invoke_toggle_details();
    }
}

/// Navigate in the left pane `left`: open a package in a Graph or as a
/// Matrix scope (`SVELO_DESKTOP_LEFT_OPEN=<name>`), select a node in
/// a Graph (`SVELO_DESKTOP_LEFT_SELECT=<name>`), or search the World
/// and take its first match as Enter does
/// (`SVELO_DESKTOP_WORLD_SEARCH=<text>`).
fn left_hooks(ui: &AppWindow, left: i32) {
    use crate::ui::StartData;
    let kind = panes_ui::layout().view(0).map(|t| t.kind.clone());
    if let Ok(name) = std::env::var("SVELO_DESKTOP_LEFT_OPEN") {
        let matrix = ui.get_matrix_panes().iter().find(|m| m.id == left);
        match (kind.as_deref(), matrix, node_named(&name)) {
            (Some("dsm"), Some(m), _) => {
                if let Some(i) = m.scopes.iter().position(|s| s == name.as_str()) {
                    ui.invoke_m_scope(left, i as i32);
                }
            }
            (_, _, Some(n)) => ui.invoke_open_node(left, n as i32),
            _ => {}
        }
    }
    if let Some(n) = env::<String>("SVELO_DESKTOP_LEFT_SELECT").and_then(|n| node_named(&n)) {
        ui.invoke_reveal(left, n as i32);
    }
    if let Ok(q) = std::env::var("SVELO_DESKTOP_WORLD_SEARCH") {
        let d = ui.global::<StartData>();
        d.invoke_search(q.as_str().into());
        d.invoke_accept_search();
    }
}

/// Graph hooks act on the Graph the view bar would show, Matrix hooks on
/// that Matrix.
fn apply_view_hooks(ui: &AppWindow) {
    matrix_query_round_trip(ui);
    apply_pane_hooks(ui);
    follow_hooks(ui);
    let graph = shown("graph").unwrap_or(-1);
    if let Some(n) = env::<String>("SVELO_DESKTOP_REVEAL").and_then(|n| node_named(&n)) {
        ui.invoke_reveal(graph, n as i32);
    }
    if let Some(n) = env::<String>("SVELO_DESKTOP_OPEN").and_then(|n| node_named(&n)) {
        ui.invoke_open_node(graph, n as i32);
    }
    if let Some(h) = env("SVELO_DESKTOP_HOVER") {
        ui.set_tree_hovered(h);
    }
    if let Some(d) = env("SVELO_DESKTOP_DISPLAY") {
        ui.invoke_set_display(graph, d);
    }
    let cell = env::<String>("SVELO_DESKTOP_MCELL").and_then(|v| {
        let (name, col) = v.rsplit_once(':')?;
        Some((node_named(name)?, col.parse::<i32>().ok()?))
    });
    if let (Some((n, c)), Some(id)) = (cell, shown("dsm")) {
        ui.invoke_m_cell(id, n as i32, c);
    }
    if let Some(tab) = env::<String>("SVELO_DESKTOP_TAB") {
        ui.invoke_navigate(tab.into());
    }
    if env::<String>("SVELO_DESKTOP_ARC_TAB").as_deref() == Some("diagrams") {
        ui.global::<crate::ui::ArchitectureData>()
            .set_chapter_tab(1);
    }
    if env::<String>("SVELO_DESKTOP_MENU").as_deref() == Some("projects") {
        ui.set_projects_open(true);
    }
    start_keys(ui);
    crate::start_ui::snapshot_hook(ui);
    crate::settings_view_ui::snapshot_hook(ui);
}

/// `SVELO_DESKTOP_START_KEYS=e,+,left,enter,esc`: keys on the Start
/// tab's World, in order (letters and signs as typed).
fn start_keys(ui: &AppWindow) {
    let keys = std::env::var("SVELO_DESKTOP_START_KEYS").unwrap_or_default();
    let d = ui.global::<crate::ui::StartData>();
    for k in keys.split(',').filter(|k| !k.is_empty()) {
        let text = match k {
            "left" => "\u{F702}",
            "right" => "\u{F703}",
            "up" => "\u{F700}",
            "down" => "\u{F701}",
            "enter" => "\n",
            "esc" => "\u{1b}",
            other => other,
        };
        d.invoke_key(text.into());
    }
}

fn mark_dirty(tabs: &str) {
    for i in tabs
        .split(',')
        .filter_map(|i| i.trim().parse::<usize>().ok())
    {
        let id = crate::documents::with_store(|s| s.docs().get(i).map(|d| d.id));
        if let Some(id) = id {
            let part = crate::config_editor::PART;
            crate::documents::set_save_hook(id, part, || Ok(()));
            crate::documents::mark_dirty(id, part, "Layer rules");
            crate::documents::mark_dirty(id, part, "Thresholds");
        }
    }
}

fn point(v: &str) -> Option<slint::LogicalPosition> {
    let (x, y) = v.split_once(':')?;
    Some(slint::LogicalPosition::new(
        x.trim().parse().ok()?,
        y.trim().parse().ok()?,
    ))
}

fn apply_shell_hooks(ui: &AppWindow) {
    use slint::platform::{PointerEventButton, WindowEvent};
    if env::<String>("SVELO_DESKTOP_QUIT").as_deref() == Some("1") {
        ui.window().dispatch_event(WindowEvent::CloseRequested);
    }
    let clicks = std::env::var("SVELO_DESKTOP_CLICK").unwrap_or_default();
    // `r` before a point clicks the right button (context menus).
    for v in clicks.split(',') {
        let (button, v) = match v.trim().strip_prefix('r') {
            Some(v) => (PointerEventButton::Right, v),
            None => (PointerEventButton::Left, v),
        };
        let Some(position) = point(v) else { continue };
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    }
    if let Some(position) = env::<String>("SVELO_DESKTOP_HOVER_AT").and_then(|v| point(&v)) {
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
    }
    drag(ui);
    tip_hook(ui);
    type_hook(ui);
}

/// `SVELO_DESKTOP_TYPE=<text>`: keys for the focused field, sent once
/// the clicks took effect (`<esc>` Escape, `<enter>` Return, `<up>`,
/// `<down>`, `<left>`, `<right>`, `<home>`, `<end>`: those keys).
fn type_hook(ui: &AppWindow) {
    use slint::platform::WindowEvent;
    let Ok(text) = std::env::var("SVELO_DESKTOP_TYPE") else {
        return;
    };
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(400), move || {
        let Some(ui) = weak.upgrade() else { return };
        let keys = [
            ("<esc>", "\u{1b}"),
            ("<enter>", "\n"),
            ("<up>", "\u{F700}"),
            ("<down>", "\u{F701}"),
            ("<left>", "\u{F702}"),
            ("<right>", "\u{F703}"),
            ("<home>", "\u{F729}"),
            ("<end>", "\u{F72B}"),
        ];
        let text = keys.iter().fold(text.clone(), |t, (k, c)| t.replace(k, c));
        for c in text.chars() {
            let text = slint::SharedString::from(c);
            let pressed = WindowEvent::KeyPressed { text: text.clone() };
            ui.window().dispatch_event(pressed);
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        }
    });
}

/// `SVELO_DESKTOP_TIP=x:y`: a pinned tooltip for a 22 px trigger at
/// that window point, to check the bubble's placement at any edge (no
/// trigger may sit there). The timer stands in for the trigger's
/// heartbeat, which keeps a bubble alive.
fn tip_hook(ui: &AppWindow) {
    use crate::ui::Tips;
    let Some(at) = env::<String>("SVELO_DESKTOP_TIP").and_then(|v| point(&v)) else {
        return;
    };
    let tips = ui.global::<Tips>();
    tips.set_text("Tooltip placement check: below the anchor when it fits, otherwise above it; shifted left at the right edge; never wider than 320 px.".into());
    tips.set_anchor_x(at.x);
    tips.set_anchor_y(at.y);
    tips.set_anchor_w(22.0);
    tips.set_anchor_h(22.0);
    tips.set_owner(-1);
    tips.set_pinned(true);
    let weak = ui.as_weak();
    let beat = slint::Timer::default();
    beat.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(100),
        move || {
            if let Some(ui) = weak.upgrade() {
                let tips = ui.global::<Tips>();
                tips.set_beat(tips.get_beat() + 1);
            }
        },
    );
    std::mem::forget(beat);
}

/// `SVELO_DESKTOP_DRAG=x:y,x:y`: press at the first point, move to the
/// second and release there (e.g. the pane divider).
fn drag(ui: &AppWindow) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let Ok(v) = std::env::var("SVELO_DESKTOP_DRAG") else {
        return;
    };
    let Some((from, to)) = v
        .split_once(',')
        .and_then(|(a, b)| Some((point(a)?, point(b)?)))
    else {
        return;
    };
    let button = PointerEventButton::Left;
    let w = ui.window();
    w.dispatch_event(WindowEvent::PointerMoved { position: from });
    w.dispatch_event(WindowEvent::PointerPressed {
        position: from,
        button,
    });
    w.dispatch_event(WindowEvent::PointerMoved { position: to });
    w.dispatch_event(WindowEvent::PointerReleased {
        position: to,
        button,
    });
}

fn write_png(ui: &AppWindow, path: &std::ffi::OsStr) {
    let shot = ui
        .window()
        .take_snapshot()
        .expect("renderer supports snapshots");
    let file = std::fs::File::create(path).expect("snapshot file is writable");
    let mut enc = png::Encoder::new(file, shot.width(), shot.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(shot.as_bytes()).expect("png data");
}
