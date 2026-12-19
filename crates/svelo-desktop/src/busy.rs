//! The progress display: while at least one background job (project
//! analysis, tab build, arc42 write) runs, a bar moves along the header and
//! a note at the bottom right names the current phase and the time since
//! the work started. A job holds a [`Job`] for as long as it works, also
//! when it panics. The note reads the phase four times a second
//! (`self_trace::progress`); the analysis itself only stores it.
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::ui::AppWindow;
use slint::ComponentHandle;

static RUNNING: AtomicUsize = AtomicUsize::new(0);
/// When the running jobs started (the first of them).
static SINCE: Mutex<Option<Instant>> = Mutex::new(None);

thread_local! {
    static WINDOW: RefCell<Option<slint::Weak<AppWindow>>> = const { RefCell::new(None) };
    static TICK: slint::Timer = slint::Timer::default();
}

/// Show the running jobs in `ui` (UI thread, once at start).
pub fn wire(ui: &AppWindow) {
    WINDOW.with_borrow_mut(|w| *w = Some(ui.as_weak()));
    show();
}

/// One running job; dropping it ends the job.
pub struct Job(());

/// Count a job as running until the returned value is dropped.
pub fn start() -> Job {
    if RUNNING.fetch_add(1, Ordering::SeqCst) == 0 {
        svelo_engine::self_trace::progress::clear();
        if let Ok(mut since) = SINCE.lock() {
            *since = Some(Instant::now());
        }
    }
    refresh();
    Job(())
}

impl Drop for Job {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        refresh();
    }
}

/// How many jobs run now.
pub fn running() -> usize {
    RUNNING.load(Ordering::SeqCst)
}

/// Update the window from any thread; without an event loop (tests) nothing.
fn refresh() {
    let _ = slint::invoke_from_event_loop(show);
}

fn show() {
    let busy = running() > 0;
    WINDOW.with_borrow(|w| {
        if let Some(ui) = w.as_ref().and_then(slint::Weak::upgrade) {
            ui.set_analysis_busy(busy);
            ui.set_analysis_activity(activity().into());
        }
    });
    TICK.with(|t| match (busy, t.running()) {
        (true, false) => t.start(slint::TimerMode::Repeated, Duration::from_millis(250), show),
        (false, true) => t.stop(),
        _ => {}
    });
}

/// "phase · 12 s", or empty while nothing runs.
fn activity() -> String {
    if running() == 0 {
        return String::new();
    }
    let secs = SINCE
        .lock()
        .ok()
        .and_then(|s| *s)
        .map_or(0, |s| s.elapsed().as_secs());
    match svelo_engine::self_trace::progress::current() {
        Some(phase) => format!("{phase} · {secs} s"),
        None => format!("{secs} s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Other tests run jobs in parallel, so this holds the count at least
    /// one above zero instead of comparing exact numbers.
    #[test]
    fn a_job_counts_until_dropped() {
        let job = start();
        assert!(running() >= 1);
        assert!(activity().ends_with(" s"), "{}", activity());
        let second = start();
        assert!(running() >= 2);
        drop(second);
        drop(job);
    }
}
