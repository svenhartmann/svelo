//! ADR 0004 steps 1-2: runtime profile and findings from OTLP JSON Lines (`fixtures/runtime/shop.jsonl`).
use std::fs;
use svelo_engine::{core::RuntimeProfile, runtime_profile};

const SHOP: &str = include_str!("../../../fixtures/runtime/shop.jsonl");

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let p = dir.path().join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    dir
}

fn shop() -> RuntimeProfile {
    let dir = project(&[(".svelo/runtime/run-1/traces-0.jsonl", SHOP)]);
    runtime_profile(dir.path(), None).expect("runtime input present")
}

fn endpoint<'a>(p: &'a RuntimeProfile, service: &str) -> &'a svelo_engine::core::RuntimeEndpoint {
    p.endpoints
        .iter()
        .find(|e| e.service == service && e.name == "GET /orders/{id}")
        .unwrap_or_else(|| panic!("endpoint of {service}: {:#?}", p.endpoints))
}

fn statement<'a>(p: &'a RuntimeProfile, prefix: &str) -> &'a svelo_engine::core::RuntimeStatement {
    p.statements
        .iter()
        .find(|s| s.key.starts_with(prefix))
        .unwrap_or_else(|| panic!("statement {prefix}: {:#?}", p.statements))
}

#[test]
fn no_runtime_input_means_no_profile() {
    let dir = project(&[("src/main.rs", "fn main() {}")]);
    assert!(runtime_profile(dir.path(), None).is_none());
}

#[test]
fn counts_spans_traces_and_reports_the_broken_line() {
    let p = shop();
    assert_eq!(p.inputs, vec![".svelo/runtime/run-1/traces-0.jsonl"]);
    assert_eq!((p.spans, p.traces), (14, 3));
    assert_eq!(p.sampling, vec!["always_on"]);
    assert!(
        !p.complete,
        "an unreadable line makes the profile incomplete"
    );
    let broken = p
        .diagnostics
        .iter()
        .find(|d| d.line == Some(2))
        .expect("diagnostic for line 2");
    assert_eq!(broken.file, ".svelo/runtime/run-1/traces-0.jsonl");
    assert!(p.note.contains("sample"), "{}", p.note);
}

#[test]
fn endpoints_count_requests_db_calls_and_db_time() {
    let p = shop();
    let orders = endpoint(&p, "orders");
    assert_eq!((orders.requests, orders.errors), (2, 0));
    // trace A: 1 order + 3 line queries (nested EF/provider pair counted once); trace B: 1 + 2.
    assert_eq!((orders.db_calls.mean, orders.db_calls.max), (3.5, 4.0));
    assert_eq!(
        (orders.duration_ms.p50, orders.duration_ms.max),
        (40.0, 70.0)
    );
    assert_eq!(orders.db_time_ms, 40.0);
    let web = endpoint(&p, "web");
    assert_eq!((web.requests, web.db_calls.max), (1, 0.0));
}

#[test]
fn statements_group_by_normalized_text_with_call_sites() {
    let p = shop();
    let order = statement(&p, "SELECT * FROM orders WHERE id = @p0");
    assert_eq!((order.calls, order.max_calls_per_request), (2, 1));
    assert_eq!(order.db_system.as_deref(), Some("postgresql"));
    assert_eq!(order.call_sites.len(), 1, "old and new code.* names agree");
    let site = &order.call_sites[0];
    assert_eq!(
        site.function.as_deref(),
        Some("Shop.Orders.OrderService.Load")
    );
    assert_eq!((site.line, site.calls), (Some(31), 2));

    let lines = statement(&p, "SELECT * FROM order_lines WHERE order_id = ?");
    assert_eq!(
        (lines.calls, lines.errors, lines.max_calls_per_request),
        (5, 1, 3)
    );
    assert_eq!(lines.exec_ms.max, 5.0);
    assert_eq!(lines.read_ms_total, Some(1.5));
    assert_eq!(lines.call_sites.len(), 1);
    assert_eq!(
        lines.call_sites[0].function.as_deref(),
        Some("Shop.Orders.OrderService.LoadLines")
    );
    assert_eq!(
        lines.call_sites[0].calls, 5,
        "the provider span inherits the EF span's call site"
    );
}

#[test]
fn db_calls_outside_a_request_and_nested_spans_are_reported() {
    let p = shop();
    let cleanup = statement(&p, "DELETE FROM carts");
    assert_eq!(cleanup.calls, 1);
    let messages: Vec<&str> = p.diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert!(
        messages.iter().any(|m| m.contains("outside a request")),
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("nested")),
        "{messages:#?}"
    );
}

#[test]
fn literal_values_never_reach_the_profile() {
    let json = serde_json::to_string(&shop()).unwrap();
    for secret in ["secret-user", "2026-01-01", "order_id = 7", "order_id = 8"] {
        assert!(!json.contains(secret), "{secret} leaked");
    }
}

#[test]
fn legacy_single_document_is_read_too() {
    let first = SHOP.lines().next().unwrap();
    let dir = project(&[(".svelo/otel-traces.json", first)]);
    let p = runtime_profile(dir.path(), None).unwrap();
    assert_eq!(p.inputs, vec![".svelo/otel-traces.json"]);
    assert_eq!(endpoint(&p, "orders").requests, 1);
    assert!(p.complete);
}

#[cfg(unix)]
#[test]
fn symlinked_inputs_are_not_followed() {
    let outside = project(&[("traces.jsonl", SHOP)]);
    let dir = project(&[("src/main.rs", "")]);
    let runtime = dir.path().join(".svelo/runtime");
    fs::create_dir_all(&runtime).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("traces.jsonl"),
        runtime.join("link.jsonl"),
    )
    .unwrap();
    let p = runtime_profile(dir.path(), None).unwrap();
    assert_eq!(p.spans, 0);
    assert!(p.diagnostics.iter().any(|d| d.file.ends_with("link.jsonl")));
}

const LOW_THRESHOLDS: &str =
    "[runtime]\nn_plus_one_min_calls = 3\nchatty_endpoint_db_calls = 4\nslow_statement_ms = 20\n";

fn findings(p: &RuntimeProfile) -> Vec<(&str, &str, &str, f64)> {
    p.findings
        .iter()
        .map(|f| {
            (
                f.kind.as_str(),
                f.service.as_str(),
                f.subject.as_str(),
                f.value,
            )
        })
        .collect()
}

#[test]
fn default_thresholds_find_nothing_in_the_small_fixture() {
    assert!(shop().findings.is_empty(), "{:#?}", shop().findings);
}

#[test]
fn findings_use_the_thresholds_from_svelo_toml() {
    let dir = project(&[
        (".svelo/runtime/run-1/traces-0.jsonl", SHOP),
        ("svelo.toml", LOW_THRESHOLDS),
    ]);
    let p = runtime_profile(dir.path(), None).unwrap();
    assert_eq!(
        findings(&p),
        vec![
            (
                "n_plus_one",
                "orders",
                "SELECT * FROM order_lines WHERE order_id = ?",
                3.0
            ),
            ("chatty_endpoint", "orders", "GET /orders/{id}", 4.0),
            (
                "slow_statement",
                "orders",
                "DELETE FROM carts WHERE created < ? AND owner = ?",
                20.0
            ),
        ]
    );
    let n1 = &p.findings[0];
    let site = n1.call_site.as_ref().expect("the loop's call site");
    assert_eq!(
        site.function.as_deref(),
        Some("Shop.Orders.OrderService.LoadLines")
    );
    assert_eq!(site.max_calls_per_request, 3);
    assert_eq!(n1.threshold, 3.0);
    assert!(n1.message.contains("one request"), "{}", n1.message);
    assert!(!n1.evidence.file.is_empty());
}

#[test]
fn an_explicit_config_path_wins() {
    let dir = project(&[
        (".svelo/runtime/run-1/traces-0.jsonl", SHOP),
        ("other.toml", LOW_THRESHOLDS),
    ]);
    let p = runtime_profile(dir.path(), Some(&dir.path().join("other.toml"))).unwrap();
    assert_eq!(p.findings.len(), 3);
}

#[test]
fn an_invalid_config_falls_back_to_default_thresholds() {
    let dir = project(&[
        (".svelo/runtime/run-1/traces-0.jsonl", SHOP),
        ("svelo.toml", "[runtime]\nslow_statement_ms = -1\n"),
    ]);
    let p = runtime_profile(dir.path(), None).unwrap();
    assert!(p.findings.is_empty());
    assert!(
        p.diagnostics
            .iter()
            .any(|d| d.message.contains("default runtime thresholds")),
        "{:#?}",
        p.diagnostics
    );
}

/// A finished DB span left as the ambient parent (seen with the EF
/// instrumentation in the ADR 0004 spike) is not a wrapper: the later
/// "child" starts after it ended, so both calls count.
#[test]
fn a_finished_parent_is_not_a_wrapper() {
    let span = |id: &str, parent: Option<&str>, kind: u8, start: u64, end: u64, db: bool| {
        let mut attrs = vec![];
        if db {
            attrs.push(serde_json::json!({"key":"db.system","value":{"stringValue":"postgresql"}}));
            attrs
                .push(serde_json::json!({"key":"db.statement","value":{"stringValue":"SELECT 1"}}));
        }
        let mut v = serde_json::json!({"traceId":"d".repeat(32),"spanId":id,"name":"s","kind":kind,
            "startTimeUnixNano":(1_000_000_000u64 + start * 1_000_000).to_string(),
            "endTimeUnixNano":(1_000_000_000u64 + end * 1_000_000).to_string(),"attributes":attrs});
        if let Some(p) = parent {
            v["parentSpanId"] = p.into();
        }
        v
    };
    let spans = vec![
        span("1000000000000001", None, 2, 0, 100, false),
        span(
            "1000000000000002",
            Some("1000000000000001"),
            3,
            10,
            20,
            true,
        ),
        span(
            "1000000000000003",
            Some("1000000000000002"),
            3,
            30,
            40,
            true,
        ),
    ];
    let line = serde_json::json!({"resourceSpans":[{"resource":{"attributes":[
        {"key":"service.name","value":{"stringValue":"orders"}}]},
        "scopeSpans":[{"spans":spans}]}]});
    let dir = project(&[(".svelo/runtime/stale.jsonl", &line.to_string())]);
    let p = runtime_profile(dir.path(), None).unwrap();
    assert_eq!(p.statements[0].calls, 2, "{:#?}", p.statements);
    assert!(!p.diagnostics.iter().any(|d| d.message.contains("nested")));
}

/// ADR 0004 step 2b: single requests with their span tree, newest first.
#[test]
fn requests_keep_their_spans_newest_first() {
    let p = shop();
    let names: Vec<(&str, &str)> = p
        .requests
        .iter()
        .map(|r| (r.service.as_str(), r.trace_id.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("orders", "b".repeat(32).as_str()),
            ("orders", "a".repeat(32).as_str()),
            ("web", "a".repeat(32).as_str()),
        ],
        "the background job is no request; newest first"
    );
    let a = &p.requests[1];
    assert_eq!((a.name.as_str(), a.duration_ms), ("GET /orders/{id}", 70.0));
    assert_eq!((a.db_calls, a.db_time_ms), (4, 25.0));
    // The EF wrapper span is folded into its driver span, as when counting.
    let db: Vec<(u32, f64, &str)> = a
        .spans
        .iter()
        .filter(|s| s.db.is_some())
        .map(|s| (s.depth, s.offset_ms, s.function.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(
        db,
        vec![
            (1, 5.0, "Shop.Orders.OrderService.Load"),
            (1, 16.0, "Shop.Orders.OrderService.LoadLines"),
            (1, 22.0, "Shop.Orders.OrderService.LoadLines"),
            (1, 28.0, "Shop.Orders.OrderService.LoadLines"),
        ]
    );
    assert_eq!(a.spans[0].line, Some(31));
    // Calls into another service are that service's request, not part of this one.
    let web = &p.requests[2];
    assert_eq!(web.spans.len(), 1, "{:#?}", web.spans);
    assert_eq!(web.spans[0].kind, "client");
    assert_eq!(web.db_calls, 0);
    assert_eq!(p.requests_total, 3);
}

/// Spans as a Java probe writes them: a statement hash next to the text, and
/// an outgoing HTTP client span named only by its method.
fn probe_line() -> String {
    let attr = |k: &str, v: &str| serde_json::json!({"key":k,"value":{"stringValue":v}});
    let span = |id: &str,
                parent: Option<&str>,
                kind: u8,
                name: &str,
                attrs: Vec<serde_json::Value>| {
        let mut v = serde_json::json!({"traceId":"e".repeat(32),"spanId":id,"name":name,"kind":kind,
            "startTimeUnixNano":"1000000000","endTimeUnixNano":"2000000000","attributes":attrs});
        if let Some(p) = parent {
            v["parentSpanId"] = p.into();
        }
        v
    };
    let spans = vec![
        span(
            "2000000000000001",
            None,
            2,
            "GET /orders/{id}",
            vec![
                attr("http.request.method", "GET"),
                attr("http.route", "/orders/{id}"),
            ],
        ),
        span(
            "2000000000000002",
            Some("2000000000000001"),
            3,
            "SELECT shop",
            vec![
                attr("db.system", "h2"),
                attr("db.statement", "select name from product where id=?"),
                attr("svelo.db.statement_hash", "8acd6eab172e33dc"),
            ],
        ),
        span(
            "2000000000000003",
            Some("2000000000000001"),
            3,
            "GET",
            vec![
                attr("http.request.method", "GET"),
                attr(
                    "url.full",
                    "http://localhost:8080/carrier/quote?token=secret",
                ),
                attr("server.address", "localhost"),
            ],
        ),
    ];
    serde_json::json!({"resourceSpans":[{"resource":{"attributes":[attr("service.name","shop")]},
        "scopeSpans":[{"spans":spans}]}]})
    .to_string()
}

#[test]
fn hashed_statements_show_their_text_and_http_calls_their_target() {
    let dir = project(&[(".svelo/runtime/java.jsonl", &probe_line())]);
    let config = dir.path().join("low.toml");
    fs::write(&config, "[runtime]\nslow_statement_ms = 1\n").unwrap();
    let p = runtime_profile(dir.path(), Some(&config)).unwrap();
    assert_eq!(
        p.statements[0].key, "8acd6eab172e33dc",
        "the hash still groups"
    );
    let spans = &p.requests[0].spans;
    assert_eq!(
        spans[0].db.as_deref(),
        Some("select name from product where id=?")
    );
    assert_eq!(spans[1].name, "GET localhost:8080/carrier/quote");
    let slow = p
        .findings
        .iter()
        .find(|f| f.kind == "slow_statement")
        .unwrap();
    assert_eq!(slow.subject, "select name from product where id=?");
    assert!(!serde_json::to_string(&p).unwrap().contains("secret"));
}

/// A CLI run, an MCP tool call or a desktop action is no HTTP request: a
/// root INTERNAL span marked `svelo.entry = true` counts as one, named by
/// its span name. Unmarked root spans stay background work.
#[test]
fn marked_internal_root_spans_are_requests() {
    let attr = |k: &str, v: serde_json::Value| serde_json::json!({"key":k,"value":v});
    let span = |id: &str,
                parent: Option<&str>,
                kind: u8,
                name: &str,
                attrs: Vec<serde_json::Value>| {
        let mut v = serde_json::json!({"traceId":"f".repeat(32),"spanId":id,"name":name,"kind":kind,
            "startTimeUnixNano":"1000000000","endTimeUnixNano":"3000000000","attributes":attrs});
        if let Some(p) = parent {
            v["parentSpanId"] = p.into();
        }
        v
    };
    let spans = vec![
        span(
            "3000000000000001",
            None,
            1,
            "svelo check",
            vec![attr("svelo.entry", serde_json::json!({"boolValue": true}))],
        ),
        span(
            "3000000000000002",
            Some("3000000000000001"),
            1,
            "pipeline.extract",
            vec![attr(
                "svelo.section.kind",
                serde_json::json!({"stringValue":"method"}),
            )],
        ),
        span("3000000000000003", None, 1, "background flush", vec![]),
    ];
    let line = serde_json::json!({"resourceSpans":[{"resource":{"attributes":[
        attr("service.name", serde_json::json!({"stringValue":"svelo"}))]},
        "scopeSpans":[{"spans":spans}]}]});
    let dir = project(&[(".svelo/runtime/self.jsonl", &line.to_string())]);
    let p = runtime_profile(dir.path(), None).unwrap();
    let names: Vec<&str> = p.requests.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["svelo check"]);
    assert_eq!(p.requests[0].duration_ms, 2000.0);
    assert_eq!(p.requests[0].spans[0].name, "pipeline.extract");
    assert_eq!(p.endpoints.len(), 1);
}

/// Samples on a wrapper span (EF Core around Npgsql) count for the request,
/// although the wrapper is folded into its driver span.
#[test]
fn samples_of_a_wrapper_span_count_for_the_request() {
    let mut first: serde_json::Value = serde_json::from_str(SHOP.lines().next().unwrap()).unwrap();
    let wrapper = first["resourceSpans"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .flat_map(|r| r["scopeSpans"].as_array_mut().unwrap().iter_mut())
        .flat_map(|s| s["spans"].as_array_mut().unwrap().iter_mut())
        .find(|s| s["spanId"] == "2222222222222225")
        .unwrap();
    wrapper["attributes"].as_array_mut().unwrap().extend([
        serde_json::json!({"key":"svelo.profile.samples","value":{"intValue":"9"}}),
        serde_json::json!({"key":"svelo.profile.interval_ms","value":{"doubleValue":1.0}}),
        serde_json::json!({"key":"svelo.profile.stacks","value":{"arrayValue":{"values":[
            {"stringValue":"Shop.Orders.OrderService.Load;EF.Compile 9"}]}}}),
    ]);
    let dir = project(&[(".svelo/runtime/run-1/traces-0.jsonl", &first.to_string())]);
    let p = runtime_profile(dir.path(), None).unwrap();
    let a = p
        .requests
        .iter()
        .find(|r| r.service == "orders" && r.trace_id == "a".repeat(32))
        .unwrap();
    assert_eq!(a.samples.as_ref().map(|s| s.samples), Some(9));
}
