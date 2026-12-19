//! The analysis phase Svelo works on right now, for a progress display:
//! set when one of its spans is entered (a few hundred times per run), read
//! by the desktop app a few times per second. Costs one short lock per span.
use std::sync::Mutex;

use tracing::Level;
use tracing::span::Id;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::registry::LookupSpan;

// ponytail: the most recently entered span wins across threads; parallel
// analyzers take turns in the display. Per-thread phases if that confuses.
static CURRENT: Mutex<Option<(&'static str, &'static str)>> = Mutex::new(None);
/// Optional dynamic phase override (e.g. `History 3/12 · 2026-03`).
static CUSTOM: Mutex<Option<String>> = Mutex::new(None);

/// The current phase as "module › span", e.g. `csharp calls › run helper`;
/// `None` before the first analysis span.
pub fn current() -> Option<String> {
    if let Some(custom) = CUSTOM.lock().ok().and_then(|c| c.clone()) {
        return Some(custom);
    }
    let (target, name) = (*CURRENT.lock().ok()?)?;
    Some(label(target, name))
}

/// Set a dynamic progress phase label until [`clear_custom`] or [`clear`].
pub fn set_custom(phase: impl Into<String>) {
    if let Ok(mut custom) = CUSTOM.lock() {
        *custom = Some(phase.into());
    }
}

/// Clear the dynamic progress phase override.
pub fn clear_custom() {
    if let Ok(mut custom) = CUSTOM.lock() {
        *custom = None;
    }
}

/// Forget the last phase: a new run shows none until it enters one.
pub fn clear() {
    if let Ok(mut current) = CURRENT.lock() {
        *current = None;
    }
    clear_custom();
}

fn label(target: &str, name: &str) -> String {
    let module = target.rsplit("::").next().unwrap_or(target);
    format!("{} › {}", module.replace('_', " "), name.replace('_', " "))
}

/// Records [`current`] from the spans of the analysis crates.
pub(crate) fn layer<S>() -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    Progress.with_filter(
        Targets::new()
            .with_target("svelo_desktop", LevelFilter::OFF)
            .with_target("svelo", Level::INFO),
    )
}

struct Progress;

impl<S> Layer<S> for Progress
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_enter(&self, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let meta = span.metadata();
        // Request roots (`entry`) name no phase.
        if meta.name() != "entry"
            && let Ok(mut current) = CURRENT.lock()
        {
            *current = Some((meta.target(), meta.name()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn the_entered_analysis_span_is_the_phase_and_ui_spans_are_not() {
        assert_eq!(
            label("svelo_semantic::csharp_calls", "run_helper"),
            "csharp calls › run helper"
        );
        let subscriber = tracing_subscriber::registry().with(layer());
        tracing::subscriber::with_default(subscriber, || {
            let _phase =
                tracing::info_span!(target: "svelo_semantic::csharp_calls", "run_helper").entered();
            // Lookalikes: the desktop's own UI spans (even at ERROR) and other crates.
            let _ui = tracing::info_span!(target: "svelo_desktop::calls_ui", "push").entered();
            let _ui_err = tracing::error_span!(target: "svelo_desktop::calls_ui", "fail").entered();
            let _toolkit = tracing::info_span!(target: "winit::window", "request_redraw").entered();
            assert_eq!(current().as_deref(), Some("csharp calls › run helper"));
        });
    }
}
