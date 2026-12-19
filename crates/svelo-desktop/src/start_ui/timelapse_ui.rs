//! UI wiring and playback timer for the shared World View & Graph time-lapse bar (ADR 0029).

use std::cell::RefCell;
use std::path::Path;
use std::time::Duration;

use slint::{ComponentHandle, Timer, TimerMode};
use svelo_engine::{history_config_hash, read_history_frames};

use super::state::StartState;
use super::timelapse::TimelapseState;
use super::view;
use crate::documents::{self, DocId, with_store};
use crate::panes_ui;
use crate::tab_support::{index, with_ui};
use crate::ui::{AppWindow, TimelapseData, TimelapseModel};

const PLAY_INTERVAL: Duration = Duration::from_millis(900);

thread_local! {
    static PLAY_TIMER: RefCell<Option<Timer>> = const { RefCell::new(None) };
    static ACTIVE_DOC: RefCell<Option<DocId>> = const { RefCell::new(None) };
}

/// Register `TimelapseData` callbacks once at start-up.
pub fn wire(ui: &AppWindow) {
    let g = ui.global::<TimelapseData>();
    g.on_set_frame(with_ui(ui, |ui, frame: i32| {
        let idx = index(frame).unwrap_or(0);
        let playing = documents::with_active_state(|tl: &mut TimelapseState| {
            tl.set_frame(idx);
            tl.playing
        })
        .unwrap_or(false);
        if !playing {
            stop_timer();
        }
        refresh_views(ui);
    }));
    g.on_step(with_ui(ui, |ui, delta: i32| {
        stop_timer();
        documents::with_active_state(|tl: &mut TimelapseState| {
            tl.playing = false;
            tl.step(delta);
        });
        refresh_views(ui);
    }));
    let toggle = with_ui(ui, |ui, ()| toggle_play(ui));
    g.on_toggle_play(move || toggle(()));
    let live = with_ui(ui, |ui, ()| {
        stop_timer();
        documents::with_active_state(|tl: &mut TimelapseState| tl.return_live());
        refresh_views(ui);
    });
    g.on_return_live(move || live(()));
}

/// Stop any active playback timer when switching documents, and sync the bar
/// for the currently active document's `(root, config_hash)`.
pub fn sync_for_active(ui: &AppWindow) {
    let active = documents::active_id();
    let switched = ACTIVE_DOC.with_borrow_mut(|prev| {
        let changed = *prev != active;
        *prev = active;
        changed
    });
    if switched {
        stop_timer();
    }
    let Some(doc) = active else {
        ui.global::<TimelapseData>()
            .set_model(TimelapseModel::default());
        return;
    };
    let info = with_store(|s| {
        let d = s.active()?;
        let analysis = d.analysis.as_ref()?;
        let cfg_hash = history_config_hash(&analysis.run.config, false);
        Some((analysis.root.clone(), cfg_hash))
    });
    let Some((root, cfg_hash)) = info else {
        ui.global::<TimelapseData>()
            .set_model(TimelapseModel::default());
        return;
    };
    let needs_load = documents::with_active_state(|tl: &mut TimelapseState| {
        if switched {
            tl.playing = false;
        }
        tl.config_hash != cfg_hash
    })
    .unwrap_or(true);
    if needs_load {
        let state = TimelapseState::load(&root, &cfg_hash);
        documents::set_state(doc, state);
    }
    push_bar(ui);
}

/// Reload cached replay frames for the active document after a Git history build completes.
pub fn reload_frames(ui: &AppWindow, root: &Path, config_hash: &str) {
    stop_timer();
    let frames = read_history_frames(root, config_hash);
    let updated = documents::with_active_state(|tl: &mut TimelapseState| {
        tl.replace_frames(frames.clone(), config_hash.to_string());
    })
    .is_some();
    if !updated && let Some(doc) = documents::active_id() {
        documents::set_state(doc, TimelapseState::new(frames, config_hash.to_string()));
    }
    refresh_views(ui);
}

fn toggle_play(ui: &AppWindow) {
    let playing =
        documents::with_active_state(|tl: &mut TimelapseState| tl.toggle_play()).unwrap_or(false);
    if playing {
        start_timer(ui);
    } else {
        stop_timer();
    }
    refresh_views(ui);
}

fn start_timer(ui: &AppWindow) {
    stop_timer();
    let weak = ui.as_weak();
    let doc = documents::active_id();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, PLAY_INTERVAL, move || {
        let Some(ui) = weak.upgrade() else {
            stop_timer();
            return;
        };
        if documents::active_id() != doc {
            stop_timer();
            return;
        }
        let keep_going =
            documents::with_active_state(|tl: &mut TimelapseState| tl.tick()).unwrap_or(false);
        if !keep_going {
            stop_timer();
        }
        refresh_views(&ui);
    });
    PLAY_TIMER.with_borrow_mut(|slot| *slot = Some(timer));
}

fn stop_timer() {
    PLAY_TIMER.with_borrow_mut(|slot| {
        if let Some(t) = slot.take() {
            t.stop();
        }
    });
}

fn push_bar(ui: &AppWindow) {
    let model =
        documents::with_active_state(|tl: &mut TimelapseState| tl.model()).unwrap_or_default();
    ui.global::<TimelapseData>().set_model(model);
}

fn refresh_views(ui: &AppWindow) {
    push_bar(ui);
    documents::with_active_state(|s: &mut StartState| view::push(ui, s));
    panes_ui::sync(ui);
}
