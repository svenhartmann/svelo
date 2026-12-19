//! Runtime profile from recorded OTLP traces (ADR 0004). Independent of the
//! import analysis: no svelo.toml or source roots are needed.
use std::path::Path;

use svelo_engine::core::{RuntimeProfile, RuntimeStatement};

use crate::args::{Cli, Format};
use crate::output::{EXIT_OK, emit, usage};

/// Rows printed per section in text mode; JSON always holds everything.
const TOP: usize = 20;

pub(crate) fn run(cli: &Cli, root: &Path) -> i32 {
    if !matches!(cli.format, Format::Text | Format::Json) {
        return usage("runtime supports --format text|json");
    }
    let profile = svelo_engine::runtime_profile(root, cli.config.as_deref());
    if cli.quiet {
        return EXIT_OK;
    }
    match (&profile, cli.format) {
        (_, Format::Json) => {
            emit(&serde_json::to_string_pretty(&profile).expect("runtime profile serializes"))
        }
        (None, _) => outln!(
            "No runtime input: expected OTLP JSON Lines in .svelo/runtime/**/*.jsonl or .svelo/otel-traces.json (see probes/CONVENTIONS.md)."
        ),
        (Some(p), _) => print_text(p),
    }
    EXIT_OK
}

fn print_text(p: &RuntimeProfile) {
    let sampling = if p.sampling.is_empty() {
        "unknown".to_owned()
    } else {
        p.sampling.join(", ")
    };
    let state = if p.complete { "complete" } else { "incomplete" };
    outln!(
        "Runtime profile: {} spans in {} traces · sampling {sampling} · {state}",
        p.spans,
        p.traces
    );
    print_findings(p);
    print_requests(p);
    print_endpoints(p);
    print_statements(p);
    if !p.diagnostics.is_empty() {
        outln!("\nDiagnostics:");
        for d in &p.diagnostics {
            let at = match d.line {
                Some(line) => format!("{} line {line}", d.file),
                None => d.file.clone(),
            };
            outln!("  {at}: {}", d.message);
        }
    }
    outln!("\nNote: {}", p.note);
}

fn print_findings(p: &RuntimeProfile) {
    outln!("\nFindings ({}):", p.findings.len());
    if p.findings.is_empty() {
        outln!("  none at the [runtime] thresholds (a sample cannot prove absence)");
    }
    for f in p.findings.iter().take(TOP) {
        outln!("  {} · {} · {}", f.kind, f.service, f.subject);
        outln!("    {}", f.message);
    }
    more(p.findings.len());
}

/// The newest requests, one line each; the span tree is in the JSON output.
fn print_requests(p: &RuntimeProfile) {
    outln!(
        "\nRecent requests ({} of {}):",
        p.requests.len().min(10),
        p.requests_total
    );
    for r in p.requests.iter().take(10) {
        outln!(
            "  {} · {} · {:.1} ms · {} DB calls, {:.1} ms{} · trace {}",
            r.service,
            r.name,
            r.duration_ms,
            r.db_calls,
            r.db_time_ms,
            if r.error { " · error" } else { "" },
            r.trace_id
        );
        if let Some(s) = &r.samples {
            outln!(
                "    {} samples, interval {} ms, clock {} (statistical; samples × interval is a lower bound)",
                s.samples,
                s.interval_ms,
                s.clock
            );
            for m in s.methods.iter().take(3) {
                outln!(
                    "      self {} · on stack {} · {}",
                    m.self_samples,
                    m.total_samples,
                    m.function
                );
            }
        }
    }
}

fn print_endpoints(p: &RuntimeProfile) {
    let mut endpoints: Vec<_> = p.endpoints.iter().collect();
    endpoints.sort_by(|a, b| {
        b.db_time_ms
            .total_cmp(&a.db_time_ms)
            .then(b.requests.cmp(&a.requests))
    });
    outln!("\nEndpoints by DB time ({}):", endpoints.len());
    for e in endpoints.iter().take(TOP) {
        outln!(
            "  {} · {} · {} requests, {} errors · p50 {:.1} ms, p95 {:.1} ms · DB calls/request mean {:.1}, max {:.0} · DB {:.1} ms",
            e.service,
            e.name,
            e.requests,
            e.errors,
            e.duration_ms.p50,
            e.duration_ms.p95,
            e.db_calls.mean,
            e.db_calls.max,
            e.db_time_ms
        );
    }
    more(endpoints.len());
}

fn total_ms(s: &RuntimeStatement) -> f64 {
    s.exec_ms.mean * s.calls as f64
}

fn print_statements(p: &RuntimeProfile) {
    let mut statements: Vec<_> = p.statements.iter().collect();
    statements.sort_by(|a, b| {
        total_ms(b)
            .total_cmp(&total_ms(a))
            .then(b.calls.cmp(&a.calls))
    });
    outln!("\nStatements by DB time ({}):", statements.len());
    for s in statements.iter().take(TOP) {
        let read = s
            .read_ms_total
            .map(|r| format!(", read {r:.1} ms"))
            .unwrap_or_default();
        outln!(
            "  {} · {} · {} calls, {} errors, max {} per request · mean {:.1} ms, max {:.1} ms{read}",
            s.service,
            s.db_system.as_deref().unwrap_or("db"),
            s.calls,
            s.errors,
            s.max_calls_per_request,
            s.exec_ms.mean,
            s.exec_ms.max
        );
        outln!("    {}", s.text.as_deref().unwrap_or(&s.key));
        for site in &s.call_sites {
            let location = match (&site.file, site.line) {
                (Some(file), Some(line)) => format!(" ({file}:{line})"),
                (Some(file), None) => format!(" ({file})"),
                _ => String::new(),
            };
            let function = site.function.as_deref().unwrap_or("?");
            outln!("    at {function}{location} × {}", site.calls);
        }
    }
    more(statements.len());
}

fn more(total: usize) {
    if total > TOP {
        outln!("  … {} more (use --format json)", total - TOP);
    }
}
