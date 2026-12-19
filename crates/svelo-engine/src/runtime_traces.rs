//! Runtime profile from local OTLP JSON Lines (ADR 0004): requests per endpoint,
//! database calls per request and per statement, and the code that issued them.
//! Reads files only; no collector, application or network is started.
mod aggregate;
mod findings;
mod index;
mod input;
mod requests;
mod samples;
mod span;
mod time;

use std::{collections::HashSet, path::Path};
use svelo_core::{RuntimeConfig, RuntimeDiagnostic, RuntimeProfile};

const NOTE: &str = "Runtime numbers come from imported OTLP traces: a sample of the recorded runs, not complete traffic. Durations are client-side span durations (execution, network and pool wait). A pattern missing from the sample is not proven absent. Query texts keep placeholders; literal values are replaced by ?. Profiler samples are statistical: a method with n samples is uncertain by about √n, and samples × interval is a lower bound of the sampled time because samplers skip rounds.";

/// The runtime profile of the project at `root`, or `None` when it has no
/// runtime input (`.svelo/runtime/**/*.jsonl`, `.svelo/otel-traces.json`).
/// Finding thresholds come from `[runtime]` of `config` (else the project's
/// svelo.toml); an unusable configuration falls back to the defaults.
pub fn runtime_profile(root: &Path, config: Option<&Path>) -> Option<RuntimeProfile> {
    let inputs = input::discover(root)?;
    let mut reader = input::Reader::new();
    for i in input::read_order(&inputs) {
        if reader.is_full() {
            break;
        }
        reader.read(i, &inputs[i]);
    }
    let mut profile = RuntimeProfile {
        schema_version: 1,
        inputs: inputs.iter().map(|i| i.rel.clone()).collect(),
        sampling: reader.sampling,
        diagnostics: reader.diagnostics,
        complete: reader.complete,
        note: NOTE.into(),
        ..RuntimeProfile::default()
    };
    let spans = dedupe(reader.spans, &mut profile);
    aggregate::fill(&spans, &mut profile);
    let thresholds = thresholds(root, config, &mut profile);
    profile.findings = findings::findings(&profile, &thresholds);
    profile.thresholds = thresholds;
    profile.breakdown = time::breakdown(&profile.requests);
    profile.hot_methods = time::hot_methods(&profile.requests);
    Some(profile)
}

/// Keeps the first copy of each (trace, span) pair, as repeated exports duplicate spans.
fn dedupe(spans: Vec<span::Span>, profile: &mut RuntimeProfile) -> Vec<span::Span> {
    let before = spans.len();
    let mut seen = HashSet::new();
    let unique: Vec<_> = spans
        .into_iter()
        .filter(|s| seen.insert((s.trace.clone(), s.id.clone())))
        .collect();
    if unique.len() < before {
        profile.diagnostics.push(RuntimeDiagnostic {
            file: String::new(),
            line: None,
            message: format!(
                "{} duplicate spans (same trace and span id) ignored.",
                before - unique.len()
            ),
        });
    }
    unique
}

fn thresholds(root: &Path, config: Option<&Path>, profile: &mut RuntimeProfile) -> RuntimeConfig {
    let loaded = crate::config::load_config(config, root).and_then(|loaded| {
        crate::config::validate_runtime(&loaded.config.runtime)?;
        Ok(loaded.config.runtime)
    });
    loaded.unwrap_or_else(|error| {
        profile.diagnostics.push(RuntimeDiagnostic {
            file: String::new(),
            line: None,
            message: format!(
                "Configuration not usable ({error}); default runtime thresholds used."
            ),
        });
        RuntimeConfig::default()
    })
}
