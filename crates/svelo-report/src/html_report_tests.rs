use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};
use svelo_core::{
    DocLang, Edge, Finding, FindingKind, Graph, ModuleMetrics, Node, NodeId, NodeKind, Ref, Report,
    Severity, Status, SuggestedCut, Summary,
};

use crate::html_report::{
    ALL_ASSETS, CSS_SOURCE, I18N_SOURCE, base64_encode, escape_html_text, escape_json_for_script,
    render_html_report, render_html_report_with_budget, render_payload, script_bundle,
};
use crate::html_report_payload::{
    HTML_REPORT_SCHEMA_VERSION, HtmlBudget, HtmlContractsInput, HtmlDataContract, HtmlEvidenceGap,
    HtmlReportInput, HtmlReportPayload, HtmlScans, build_payload,
};

fn sample_view() -> Graph {
    Graph {
        schema_version: 1,
        root: "/local/secret/demo".into(),
        nodes: vec![
            Node {
                id: NodeId(0),
                name: "app/web".into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            },
            Node {
                id: NodeId(1),
                name: "domain/core".into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            },
            Node {
                id: NodeId(2),
                name: "infra/db".into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            },
        ],
        edges: vec![
            Edge {
                from: NodeId(0),
                to: NodeId(1),
                refs: vec![Ref {
                    file: "src/app/web/index.ts".into(),
                    line: 12,
                    raw: "import { Order } from '../../domain/core';".into(),
                }],
                count: Some(42),
            },
            Edge {
                from: NodeId(1),
                to: NodeId(0),
                refs: vec![Ref {
                    file: "src/domain/core/order.ts".into(),
                    line: 3,
                    raw: "import { HttpCtx } from '../../app/web';".into(),
                }],
                count: Some(1),
            },
            Edge {
                from: NodeId(1),
                to: NodeId(2),
                refs: vec![Ref {
                    file: "src/domain/core/repo.ts".into(),
                    line: 8,
                    raw: "import { Sql } from '../../infra/db';".into(),
                }],
                count: Some(3),
            },
        ],
        semantic: None,
        review_kpis: None,
    }
}

fn sample_findings() -> Vec<Finding> {
    vec![
        Finding {
            kind: FindingKind::Cycle,
            id: "scc-1".into(),
            severity: Severity::Error,
            message: None,
            evidence: Vec::new(),
            nodes: vec!["app/web".into(), "domain/core".into()],
            edge_count: 2,
            cycles_sampled: 1,
            sampling: None,
            suggested_cuts: vec![SuggestedCut {
                from: "domain/core".into(),
                to: "app/web".into(),
                score: 0.95,
                reason: "1 import site".into(),
            }],
        },
        Finding {
            kind: FindingKind::LayerViolation,
            id: "layer-1".into(),
            severity: Severity::Error,
            message: Some("domain/core must not depend on infra/db".into()),
            evidence: vec![Ref {
                file: "src/domain/core/repo.ts".into(),
                line: 8,
                raw: "import { Sql } from '../../infra/db';".into(),
            }],
            nodes: vec!["domain/core".into(), "infra/db".into()],
            edge_count: 1,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
        },
    ]
}

fn sample_report() -> Report {
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "app/web".into(),
        ModuleMetrics {
            fan_in: 1,
            fan_out: 1,
            instability: 0.5,
            in_cycle: true,
        },
    );
    metrics.insert(
        "domain/core".into(),
        ModuleMetrics {
            fan_in: 1,
            fan_out: 2,
            instability: 0.67,
            in_cycle: true,
        },
    );
    Report {
        schema_version: 1,
        summary: Summary {
            nodes: 3,
            edges: 3,
            sccs: 1,
            largest_scc: 2,
            layer_violations: 1,
            status: Status::Fail,
            ccd: 7,
            acd: 2.33,
            nccd: 1.4,
        },
        config: BTreeMap::new(),
        findings: sample_findings(),
        metrics,
        semantic: None,
        review_kpis: None,
    }
}

fn extract_data_json(html: &str) -> &str {
    let marker = "<script type=\"application/json\" id=\"svelo-data\">";
    let start = html.find(marker).expect("data island start") + marker.len();
    let end = html[start..].find("</script>").expect("data island end") + start;
    &html[start..end]
}

fn extract_exec_script(html: &str) -> &str {
    let marker = "<script>";
    let start = html.find(marker).expect("exec script start") + marker.len();
    let end = html[start..].find("</script>").expect("exec script end") + start;
    &html[start..end]
}

fn extract_csp(html: &str) -> &str {
    let marker = "<meta http-equiv=\"Content-Security-Policy\" content=\"";
    let start = html.find(marker).expect("csp meta") + marker.len();
    let end = html[start..].find("\">").expect("csp end") + start;
    &html[start..end]
}

#[test]
fn payload_schema_and_exact_edge_weight_round_trip() {
    let view = sample_view();
    let report = sample_report();
    let order = [NodeId(2), NodeId(1), NodeId(0)];
    let cyclic: BTreeSet<(NodeId, NodeId)> =
        [(NodeId(0), NodeId(1)), (NodeId(1), NodeId(0))].into();
    let sccs = vec![("scc-1".to_string(), vec![NodeId(0), NodeId(1)])];
    let input = HtmlReportInput {
        project: "demo",
        revision: Some("abc1234"),
        commit_date: Some("2026-12-08T08:00:00Z"),
        scope: "source roots src, modules at depth 2",
        initial_lang: DocLang::En,
        view: &view,
        report: &report,
        dsm_order: &order,
        cyclic_edges: &cyclic,
        sccs: &sccs,
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let html = render_html_report(&input);
    let parsed: HtmlReportPayload =
        serde_json::from_str(extract_data_json(&html)).expect("valid JSON island");
    assert_eq!(parsed.schema_version, HTML_REPORT_SCHEMA_VERSION);
    assert_eq!(parsed.meta.project, "demo");
    assert_eq!(parsed.cycles.len(), 1);
    assert_eq!(parsed.findings.len(), 1);
    let heavy = parsed
        .graph
        .edges
        .iter()
        .find(|e| e.from_name == "app/web" && e.to_name == "domain/core")
        .expect("heavy edge");
    assert_eq!(heavy.weight, 42);
    assert!(heavy.refs_truncated);
    assert!(heavy.cyclic);
    assert!(!extract_data_json(&html).contains("\"data_contracts\""));
}

#[test]
fn data_contracts_slot_serializes_only_when_non_empty() {
    let view = sample_view();
    let report = sample_report();
    let contracts = HtmlContractsInput {
        openapi: Vec::new(),
        graphql: None,
        data_contracts: vec![HtmlDataContract {
            id: "orders-v1".into(),
            name: "Orders".into(),
            version: Some("1.0.0".into()),
            status: Some("active".into()),
            source_path: "contracts/orders.odcs.yaml".into(),
            tables: vec!["orders".into()],
        }],
    };
    let input = HtmlReportInput {
        project: "demo",
        revision: None,
        commit_date: None,
        scope: "modules at depth 2",
        initial_lang: DocLang::De,
        view: &view,
        report: &report,
        dsm_order: &[],
        cyclic_edges: &BTreeSet::new(),
        sccs: &[],
        review: None,
        services: None,
        contracts: Some(&contracts),
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let payload = build_payload(&input, &HtmlBudget::default());
    assert!(payload.services.present);
    let json = serde_json::to_string(&payload).expect("serialize");
    assert!(json.contains("\"data_contracts\""));
    assert!(json.contains("orders-v1"));
}

#[test]
fn xss_escaping_and_json_roundtrip_neutralize_breakouts() {
    let evil = "</script><script>alert(1)</script><!-- --> <img src=x onerror=1>\u{2028}\u{2029}&";
    let raw = serde_json::to_string(&evil).expect("serialize");
    let escaped = escape_json_for_script(&raw);
    for forbidden in [
        "</script", "<script", "<!--", "-->", "<img", "\u{2028}", "\u{2029}", "&",
    ] {
        assert!(
            !escaped.contains(forbidden),
            "leaked {forbidden}: {escaped}"
        );
    }
    let roundtrip: String = serde_json::from_str(&escaped).expect("lossless JSON parse");
    assert_eq!(roundtrip, evil);

    let html_escaped = escape_html_text(evil);
    assert!(!html_escaped.contains('<'));
    assert!(!html_escaped.contains('>'));
    assert!(html_escaped.contains("&lt;/script&gt;"));
}

#[test]
fn csp_sha256_hash_matches_embedded_script_bytes_exactly() {
    let view = sample_view();
    let report = sample_report();
    let input = HtmlReportInput {
        project: "demo</script><img src=x onerror=1>",
        revision: Some("deadbeef"),
        commit_date: Some("2026-12-08T08:00:00Z"),
        scope: "depth 2",
        initial_lang: DocLang::En,
        view: &view,
        report: &report,
        dsm_order: &[NodeId(0), NodeId(1), NodeId(2)],
        cyclic_edges: &BTreeSet::new(),
        sccs: &[],
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let html = render_html_report(&input);
    let script = extract_exec_script(&html);
    let expected_b64 = base64_encode(&Sha256::digest(script.as_bytes()));
    let csp = extract_csp(&html);
    let expected_csp = format!(
        "default-src 'none'; script-src 'sha256-{expected_b64}'; style-src 'unsafe-inline'; \
         img-src data:; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';"
    );
    assert_eq!(csp, expected_csp);
    assert!(!csp.contains("script-src 'unsafe-inline'"));
    assert!(!html.contains("<img src=x onerror=1>"));
}

#[test]
fn embedded_assets_contain_no_forbidden_sinks_or_network_calls() {
    let forbidden_all = [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "eval(",
        "new Function",
        "fetch(",
        "XMLHttpRequest",
        "WebSocket",
        "Math.random",
        "javascript:",
        "onclick=",
        "onload=",
        "onerror=",
        "onchange=",
        "oninput=",
        "onsubmit=",
        "onkeydown=",
    ];
    for (name, content) in ALL_ASSETS {
        for pattern in forbidden_all {
            assert!(
                !content.contains(pattern),
                "forbidden pattern `{pattern}` found in asset `{name}`"
            );
        }
        assert!(
            !content.contains("http://") && !content.contains("https://"),
            "external URL scheme found in asset `{name}`"
        );
        if name.ends_with(".js") {
            assert!(
                !content.contains("</script"),
                "closing script tag found in JS asset `{name}`"
            );
        }
    }
}

#[test]
fn output_is_byte_identical_across_repeated_renders() {
    let view = sample_view();
    let report = sample_report();
    let order = [NodeId(2), NodeId(1), NodeId(0)];
    let cyclic: BTreeSet<(NodeId, NodeId)> =
        [(NodeId(0), NodeId(1)), (NodeId(1), NodeId(0))].into();
    let sccs = vec![("scc-1".to_string(), vec![NodeId(0), NodeId(1)])];
    let gaps = vec![HtmlEvidenceGap {
        code: "no_git_history".into(),
        severity: "info".into(),
        category: "coverage".into(),
        message: "Git history unavailable".into(),
    }];
    let make = || HtmlReportInput {
        project: "demo",
        revision: Some("abc1234"),
        commit_date: Some("2026-12-08T08:00:00Z"),
        scope: "source roots src, modules at depth 2",
        initial_lang: DocLang::En,
        view: &view,
        report: &report,
        dsm_order: &order,
        cyclic_edges: &cyclic,
        sccs: &sccs,
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &gaps,
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let html1 = render_html_report(&make());
    let html2 = render_html_report(&make());
    assert_eq!(html1, html2);
}

#[test]
fn large_repository_scale_stays_under_two_mib_with_truncations() {
    // 300 modules (simulating a 3,000-file repository cut at module depth) and 4,000 edges.
    let module_count = 300u32;
    let nodes: Vec<Node> = (0..module_count)
        .map(|i| Node {
            id: NodeId(i),
            name: format!("pkg/mod_{i:03}"),
            kind: NodeKind::Module,
            parent: None,
            lang: None,
        })
        .collect();
    let mut edges = Vec::with_capacity(4_000);
    let mut cyclic = BTreeSet::new();
    // Create a 3-node cycle among modules 0, 1, 2 to verify cycle prioritization.
    for (a, b) in [(0, 1), (1, 2), (2, 0)] {
        cyclic.insert((NodeId(a), NodeId(b)));
        edges.push(Edge {
            from: NodeId(a),
            to: NodeId(b),
            refs: vec![Ref {
                file: format!("src/pkg/mod_{a:03}/file_0.rs"),
                line: 10,
                raw: format!("use crate::pkg::mod_{b:03};"),
            }],
            count: Some(15),
        });
    }
    let mut created = edges.len();
    for from in 0..module_count {
        for step in 1..=14u32 {
            if created >= 4_000 {
                break;
            }
            let to = (from + step) % module_count;
            if (from < 3 && to < 3) || from == to {
                continue;
            }
            let refs = (0..4)
                .map(|r| Ref {
                    file: format!("src/pkg/mod_{from:03}/file_{r}.rs"),
                    line: r + 1,
                    raw: format!("use crate::pkg::mod_{to:03}::Item;"),
                })
                .collect();
            edges.push(Edge {
                from: NodeId(from),
                to: NodeId(to),
                refs,
                count: Some(12),
            });
            created += 1;
        }
    }
    let view = Graph {
        schema_version: 1,
        root: "/large/repo".into(),
        nodes,
        edges,
        semantic: None,
        review_kpis: None,
    };
    let report = Report {
        schema_version: 1,
        summary: Summary {
            nodes: module_count,
            edges: created as u32,
            sccs: 1,
            largest_scc: 3,
            layer_violations: 0,
            status: Status::Fail,
            ccd: 900,
            acd: 3.0,
            nccd: 1.2,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: None,
    };
    let order: Vec<NodeId> = (0..module_count).map(NodeId).collect();
    let sccs = vec![("scc-1".into(), vec![NodeId(0), NodeId(1), NodeId(2)])];
    let input = HtmlReportInput {
        project: "large-repo",
        revision: Some("1234567"),
        commit_date: Some("2026-12-08T08:00:00Z"),
        scope: "source roots src (3000 files), modules at depth 2",
        initial_lang: DocLang::En,
        view: &view,
        report: &report,
        dsm_order: &order,
        cyclic_edges: &cyclic,
        sccs: &sccs,
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let html = render_html_report_with_budget(&input, &HtmlBudget::default());
    assert!(
        html.len() < 2 * 1024 * 1024,
        "HTML exceeded 2 MiB budget: {} bytes",
        html.len()
    );
    let parsed: HtmlReportPayload =
        serde_json::from_str(extract_data_json(&html)).expect("valid payload");
    assert_eq!(parsed.truncations["graph_nodes"].shown, 250);
    assert_eq!(parsed.truncations["graph_nodes"].total, 300);
    assert_eq!(parsed.truncations["graph_edges"].shown, 1500);
    assert!(parsed.truncations["graph_edges"].total > 1500);
    assert_eq!(parsed.truncations["dsm_nodes"].shown, 120);
    assert_eq!(parsed.truncations["dsm_nodes"].total, 300);
    assert!(parsed.truncations.contains_key("evidence_refs"));
    assert!(
        parsed
            .evidence_gaps
            .iter()
            .any(|g| g.code == "truncation_graph_nodes")
    );
    // All 3 cyclic SCC nodes survived truncation.
    for cyc in ["pkg/mod_000", "pkg/mod_001", "pkg/mod_002"] {
        assert!(parsed.graph.nodes.iter().any(|n| n.name == cyc));
    }
    assert!(
        parsed
            .graph
            .nodes
            .iter()
            .any(|n| n.synthetic && n.folded_count == 50)
    );
}

fn extract_i18n_keys(source: &str, block_header: &str) -> BTreeSet<String> {
    let start = source
        .find(block_header)
        .expect("missing i18n language block")
        + block_header.len();
    let end = source[start..].find("\n    }").expect("block end") + start;
    let mut keys = BTreeSet::new();
    for line in source[start..end].lines() {
        let trimmed = line.trim();
        if let Some((key, rest)) = trimmed.split_once(':') {
            let k = key.trim();
            assert!(!k.is_empty(), "empty key in {trimmed}");
            assert!(
                rest.contains('"') && !rest.trim().starts_with("\"\""),
                "empty value for key {k}"
            );
            assert!(keys.insert(k.to_string()), "duplicate i18n key `{k}`");
        }
    }
    keys
}

#[test]
fn i18n_catalog_has_exact_de_en_key_parity() {
    let en = extract_i18n_keys(I18N_SOURCE, "en: {");
    let de = extract_i18n_keys(I18N_SOURCE, "de: {");
    assert!(!en.is_empty(), "expected non-empty i18n catalog");
    assert_eq!(en, de, "DE and EN i18n catalogs must have 100% key parity");
}

#[test]
fn css_contains_light_dark_theme_and_print_rules() {
    for needle in [
        "[data-theme=\"light\"]",
        "[data-theme=\"dark\"]",
        "@media print",
        "break-inside: avoid",
        ".header-actions",
    ] {
        assert!(CSS_SOURCE.contains(needle), "missing CSS rule `{needle}`");
    }
}

#[test]
fn js_bundle_passes_optional_node_syntax_check() {
    let has_node = svelo_core::command("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_node {
        return;
    }
    let path = std::env::temp_dir().join(format!(
        "svelo_html_report_syntax_{}.js",
        std::process::id()
    ));
    std::fs::write(&path, script_bundle()).expect("write temp js");
    let output = svelo_core::command("node")
        .args(["--check", path.to_str().expect("utf8 path")])
        .output()
        .expect("run node --check");
    let _ = std::fs::remove_file(&path);
    assert!(
        output.status.success(),
        "node --check failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn graph_explorer_bundle_includes_deterministic_layout_filters_and_cuts() {
    let bundle = script_bundle();
    for symbol in [
        "AG_VIEWS.graph",
        "condensationRanks",
        "barycenterPass",
        "applyFocusFilter",
        "renderCyclesPanel",
        "suggested_cuts",
        "refs_truncated",
        "AG_VIEWS.dsm",
        "devicePixelRatio",
        "getComputedStyle",
        "buildDsmModel",
        "drawSccFrames",
        "AG_VIEWS.services",
        "renderServiceSvg",
        "renderSharedSection",
        "renderContractsSection",
        "disjoint_tables",
        "data_contracts",
    ] {
        assert!(bundle.contains(symbol), "missing UI symbol `{symbol}`");
    }
}

#[test]
fn placeholder_tokens_in_untrusted_inputs_are_never_expanded() {
    let mut view = sample_view();
    view.edges[0].refs[0].raw =
        "const tpl = '{{SCRIPT}} {{DATA_JSON}} {{CSS}} {{CSP}}';".to_string();
    let mut report = sample_report();
    report.findings[1].message =
        Some("layer violation mentioning {{SCRIPT}} and {{DATA_JSON}}".to_string());
    let evil_project = "demo-{{SCRIPT}}-{{DATA_JSON}}-{{CSS}}";
    let input = HtmlReportInput {
        project: evil_project,
        revision: Some("abc1234"),
        commit_date: Some("2026-12-08T08:00:00Z"),
        scope: "depth 2",
        initial_lang: DocLang::En,
        view: &view,
        report: &report,
        dsm_order: &[NodeId(0), NodeId(1), NodeId(2)],
        cyclic_edges: &BTreeSet::new(),
        sccs: &[],
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let html = render_html_report(&input);
    // Single-pass assembly must not amplify the bundle size by re-expanding {{SCRIPT}}/{{CSS}}.
    let baseline = script_bundle().len() + CSS_SOURCE.len();
    assert!(
        html.len() < baseline + 32 * 1024,
        "template placeholder expansion amplified HTML to {} bytes (baseline {})",
        html.len(),
        baseline
    );
    // JSON island must remain valid and preserve the exact literal placeholder tokens.
    let parsed: HtmlReportPayload =
        serde_json::from_str(extract_data_json(&html)).expect("valid JSON island");
    assert_eq!(parsed.meta.project, evil_project);
    assert_eq!(
        parsed.findings[0].message.as_deref(),
        Some("layer violation mentioning {{SCRIPT}} and {{DATA_JSON}}")
    );
    assert!(parsed.graph.edges.iter().any(|e| {
        e.refs
            .iter()
            .any(|r| r.raw.contains("{{SCRIPT}} {{DATA_JSON}} {{CSS}}"))
    }));
    // <title> and <noscript> must keep the literal tokens without unescaped JS/CSS expansion.
    let title_start = html.find("<title>").expect("title") + "<title>".len();
    let title_end = html[title_start..].find("</title>").expect("title end") + title_start;
    let title = &html[title_start..title_end];
    assert_eq!(title, format!("Svelo Report — {evil_project}"));
    let ns_start = html.find("<noscript>").expect("noscript") + "<noscript>".len();
    let ns_end = html[ns_start..].find("</noscript>").expect("ns end") + ns_start;
    let noscript = &html[ns_start..ns_end];
    assert!(noscript.contains(evil_project));
    assert!(!noscript.contains("window.AG_CORE"));
}

fn hostile_hotspots_and_loops(evil: &str) -> (serde_json::Value, serde_json::Value) {
    let hotspots = serde_json::json!({
        "profiles": [{
            "node": evil,
            "score": 88.5,
            "severity": "critical",
            "archetypes": ["bus_factor_risk", "chronic_hotspot"],
            "dimensions": { "lines": 420 },
            "unmeasured_dimensions": ["complexity", "churn", "bus_factor_50", "active_days"],
            "reasons": [format!("High score on {evil}")]
        }],
        "unmeasured_dimensions": ["complexity", "churn", "bus_factor_50", "active_days"],
        "limitations": ["Git history unavailable"]
    });
    let loops = serde_json::json!({
        "nested_loop_hotspots": [{
            "method_id": format!("py:{evil}::m@1"),
            "class_id": format!("py:{evil}"),
            "name": evil,
            "file": format!("src/{evil}.py"),
            "line": 10,
            "local_loop_depth": 1,
            "transitive_loop_depth": 2,
            "call_chain": [{ "from_method": evil, "to_method": "inner", "file": format!("src/{evil}.py"), "line": 12, "loop_depth": 1 }]
        }],
        "n_plus_one_candidates": [{
            "kind": "sql",
            "method_id": format!("py:{evil}::m@1"),
            "file": format!("src/{evil}.py"),
            "line": 14,
            "target": "items",
            "loop_depth": 1,
            "call_chain": [{ "from_method": evil, "to_method": "fetch", "file": format!("src/{evil}.py"), "line": 14, "loop_depth": 1 }],
            "reason": "SQL inside loop"
        }],
        "language_coverage": [
            { "language": "python", "status": "ready", "measured": true, "methods_analyzed": 2 },
            { "language": "php", "status": "unmeasured", "measured": false, "methods_analyzed": 0, "reason": "uninstrumented" }
        ],
        "limitations": ["Static loop depth only"]
    });
    (hotspots, loops)
}

fn hostile_dead_and_coupling(evil: &str) -> (serde_json::Value, serde_json::Value) {
    let dead = serde_json::json!({
        "internal_unreferenced": [{
            "symbol_id": format!("py:{evil}#unused@5"),
            "kind": "method",
            "name": evil,
            "file": format!("src/{evil}.py"),
            "line": 5,
            "exposure": "internal",
            "module": "orders",
            "reason": "No static callers"
        }],
        "exported_unreferenced": [],
        "excluded_entry_points": 1,
        "unresolved_calls": 3,
        "language_coverage": [{
            "language": "python",
            "status": "ready",
            "measured": true,
            "total_symbols": 4,
            "unresolved_calls": 3,
            "unreferenced_internal": 1,
            "unreferenced_exported": 0
        }],
        "limitations": ["Reflection and DI are not tracked statically."]
    });
    let coupling = serde_json::json!({
        "self_calls": [{
            "service": evil,
            "kind": "http_call",
            "evidence": [{ "file": format!("services/{evil}/main.go"), "pointer": "http", "line": 10, "description": "Self HTTP call" }]
        }],
        "pairs": [{
            "from_service": evil,
            "to_service": "billing",
            "call_count": 2,
            "shared_types": [{ "type_name": evil, "file": format!("services/{evil}/dto.go"), "line": 7, "source_service": evil, "target_service": "billing" }],
            "shared_tables": ["invoices"]
        }],
        "metrics": [{ "service": evil, "fan_in": 0, "fan_out": 1, "instability": 1.0, "shared_type_count": 1, "self_call_count": 1 }],
        "attributed_shared_libraries": ["core-sdk"],
        "limitations": []
    });
    (dead, coupling)
}

fn hostile_deep_analysis_json(evil: &str) -> serde_json::Value {
    let (hotspots, loops) = hostile_hotspots_and_loops(evil);
    let (dead, coupling) = hostile_dead_and_coupling(evil);
    serde_json::json!({
        "hotspot_profiles": hotspots,
        "loop_depth": loops,
        "dead_code": dead,
        "service_coupling": coupling
    })
}

#[test]
fn deep_analysis_payload_roundtrip_and_xss_neutralization() {
    let view = sample_view();
    let report = sample_report();
    let input = HtmlReportInput {
        project: "deep-demo",
        revision: Some("abc1234"),
        commit_date: Some("2026-12-10T08:00:00Z"),
        scope: "depth 2",
        initial_lang: DocLang::En,
        view: &view,
        report: &report,
        dsm_order: &[NodeId(0), NodeId(1), NodeId(2)],
        cyclic_edges: &BTreeSet::new(),
        sccs: &[],
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let mut base_val = serde_json::to_value(build_payload(&input, &HtmlBudget::default())).unwrap();
    let evil = "</script><script>alert(1)</script><img src=x onerror=1>";
    let extra = hostile_deep_analysis_json(evil);
    for (k, v) in extra.as_object().unwrap() {
        base_val
            .as_object_mut()
            .unwrap()
            .insert(k.clone(), v.clone());
    }
    let parsed: HtmlReportPayload =
        serde_json::from_value(base_val).expect("deserialize extended HtmlReportPayload");
    let html = render_payload(&parsed);
    for forbidden in ["<script>alert(1)", "<img src=x onerror=1>"] {
        assert!(!html.contains(forbidden), "XSS breakout leaked {forbidden}");
    }
    let roundtrip: serde_json::Value =
        serde_json::from_str(extract_data_json(&html)).expect("valid JSON island");
    for key in [
        "hotspot_profiles",
        "loop_depth",
        "dead_code",
        "service_coupling",
    ] {
        assert!(
            roundtrip.get(key).is_some(),
            "missing deep-analysis section `{key}` in rendered JSON island"
        );
    }
    let hp_profile = &roundtrip["hotspot_profiles"]["profiles"][0];
    assert_eq!(hp_profile["node"].as_str(), Some(evil));
    assert!(
        hp_profile["dimensions"].get("churn").is_none()
            || hp_profile["dimensions"]["churn"].is_null(),
        "unmeasured dimension `churn` must remain omitted/null, never 0"
    );
    assert_eq!(roundtrip["dead_code"]["unresolved_calls"].as_u64(), Some(3));
}

#[test]
fn deep_analysis_ui_bundle_includes_panels_filters_sorting_and_not_measured() {
    let bundle = script_bundle();
    assert!(
        ALL_ASSETS
            .iter()
            .any(|(name, _)| *name == "deep_analysis.js"),
        "deep_analysis.js must be registered in ALL_ASSETS for security linting"
    );
    for symbol in [
        "AG_VIEWS.deep",
        "hotspot_profiles",
        "loop_depth",
        "dead_code",
        "service_coupling",
        "n_plus_one_candidates",
        "nested_loop_hotspots",
        "internal_unreferenced",
        "exported_unreferenced",
        "unresolved_calls",
        "self_calls",
        "shared_types",
        "attributed_shared_libraries",
        "unmeasured_dimensions",
        "notMeasuredPill",
        "severityRank",
        "hasAnyMeasuredLanguage",
        "loopSort",
        "deadSort",
        "couplingSort",
        "sortNPlusOne",
        "sortNestedLoops",
        "sortDeadSymbols",
        "sortCouplingPairs",
        "sortCouplingMetrics",
    ] {
        assert!(
            bundle.contains(symbol),
            "missing deep-analysis UI symbol `{symbol}`"
        );
    }
    assert!(
        I18N_SOURCE.contains("tabDeepAnalysis"),
        "missing tabDeepAnalysis i18n key"
    );
}

struct DeepFixtures;

impl DeepFixtures {
    fn hotspots() -> svelo_core::HotspotProfilesReport {
        use svelo_core::{
            HotspotArchetype, HotspotDimensions, HotspotProfile, HotspotProfilesReport,
            HotspotSeverity, HotspotThresholdsConfig,
        };
        HotspotProfilesReport {
            schema_version: 1,
            thresholds: HotspotThresholdsConfig::default(),
            profiles: vec![
                HotspotProfile {
                    node: "z/mod".into(),
                    score: 40.0,
                    severity: HotspotSeverity::Low,
                    archetypes: vec![HotspotArchetype::UnstableModule],
                    dimensions: HotspotDimensions::default(),
                    unmeasured_dimensions: vec!["churn".into()],
                    reasons: vec![],
                },
                HotspotProfile {
                    node: "a/mod".into(),
                    score: 90.0,
                    severity: HotspotSeverity::Critical,
                    archetypes: vec![
                        HotspotArchetype::UnstableModule,
                        HotspotArchetype::BusFactorRisk,
                    ],
                    dimensions: HotspotDimensions {
                        lines: Some(300),
                        ..Default::default()
                    },
                    unmeasured_dimensions: vec!["churn".into()],
                    reasons: vec![],
                },
            ],
            unmeasured_dimensions: vec!["churn".into(), "active_days".into()],
            limitations: vec![],
        }
    }

    fn loops() -> svelo_core::LoopDepthReport {
        use svelo_core::{LoopDepthReport, NPlusOneCandidate, NPlusOneKind};
        LoopDepthReport {
            n_plus_one_candidates: vec![
                NPlusOneCandidate {
                    kind: NPlusOneKind::Http,
                    method_id: "b".into(),
                    file: "b.py".into(),
                    line: 2,
                    target: "billing".into(),
                    loop_depth: 1,
                    call_chain: vec![],
                    reason: "http".into(),
                },
                NPlusOneCandidate {
                    kind: NPlusOneKind::Sql,
                    method_id: "a".into(),
                    file: "a.py".into(),
                    line: 1,
                    target: "orders".into(),
                    loop_depth: 2,
                    call_chain: vec![],
                    reason: "sql".into(),
                },
            ],
            ..Default::default()
        }
    }

    fn dead_code() -> svelo_core::DeadCodeReport {
        use svelo_core::{
            DeadCodeLanguageCoverage, DeadCodeReport, SymbolExposure, UnreferencedSymbol,
        };
        DeadCodeReport {
            internal_unreferenced: vec![UnreferencedSymbol {
                symbol_id: "s1".into(),
                kind: "method".into(),
                name: "unused".into(),
                file: "a.py".into(),
                line: 5,
                exposure: SymbolExposure::Internal,
                module: "a".into(),
                reason: "none".into(),
            }],
            language_coverage: vec![
                DeadCodeLanguageCoverage {
                    language: "python".into(),
                    status: "ready".into(),
                    measured: true,
                    total_symbols: 5,
                    unresolved_calls: 2,
                    unreferenced_internal: 1,
                    unreferenced_exported: 0,
                    reason: String::new(),
                },
                DeadCodeLanguageCoverage {
                    language: "go".into(),
                    status: "ready".into(),
                    measured: true,
                    total_symbols: 3,
                    unresolved_calls: 4,
                    unreferenced_internal: 0,
                    unreferenced_exported: 0,
                    reason: String::new(),
                },
            ],
            ..Default::default()
        }
    }

    fn coupling() -> svelo_core::ServiceCouplingReport {
        use svelo_core::{ServiceCouplingReport, ServicePairCoupling};
        ServiceCouplingReport {
            pairs: vec![
                ServicePairCoupling {
                    from_service: "orders".into(),
                    to_service: "billing".into(),
                    call_count: 2,
                    shared_types: vec![],
                    shared_tables: vec!["z".into(), "a".into()],
                },
                ServicePairCoupling {
                    from_service: "auth".into(),
                    to_service: "users".into(),
                    call_count: 1,
                    shared_types: vec![],
                    shared_tables: vec![],
                },
            ],
            ..Default::default()
        }
    }
}

#[test]
fn build_payload_sorts_and_caps_deep_analysis_sections_deterministically() {
    let view = sample_view();
    let report = sample_report();
    let hotspots = DeepFixtures::hotspots();
    let loops = DeepFixtures::loops();
    let dead = DeepFixtures::dead_code();
    let coupling = DeepFixtures::coupling();
    let input = HtmlReportInput {
        project: "demo",
        revision: None,
        commit_date: None,
        scope: "depth 2",
        initial_lang: DocLang::En,
        view: &view,
        report: &report,
        dsm_order: &[],
        cyclic_edges: &BTreeSet::new(),
        sccs: &[],
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: Some(&hotspots),
        loop_depth: Some(&loops),
        dead_code: Some(&dead),
        service_coupling: Some(&coupling),
    };
    let budget = HtmlBudget {
        max_deep_items: 1,
        ..HtmlBudget::default()
    };
    let payload = build_payload(&input, &budget);
    let hp = payload.hotspot_profiles.expect("hotspot_profiles");
    assert_eq!(hp.profiles.len(), 1);
    assert_eq!(hp.profiles[0].node, "a/mod");
    assert_eq!(hp.unmeasured_dimensions, vec!["active_days", "churn"]);
    assert_eq!(payload.truncations["hotspot_profiles"].total, 2);
    let ld = payload.loop_depth.expect("loop_depth");
    assert_eq!(ld.n_plus_one_candidates.len(), 1);
    assert_eq!(
        ld.n_plus_one_candidates[0].kind,
        svelo_core::NPlusOneKind::Sql
    );
    let dc = payload.dead_code.expect("dead_code");
    assert_eq!(dc.unresolved_calls, 6);
    assert_eq!(dc.language_coverage[0].language, "go");
    let sc = payload.service_coupling.expect("service_coupling");
    assert_eq!(sc.pairs.len(), 1);
    assert_eq!(sc.pairs[0].from_service, "auth");
}

const DEEP_JS_RUNTIME_HARNESS: &str = r##"
const fs = require("fs");
const assert = require("assert");
const vm = require("vm");

function makeNode(tag) {
  return {
    tagName: String(tag || "").toUpperCase(),
    attrs: {},
    children: [],
    listeners: {},
    value: "",
    selected: false,
    _text: "",
    set textContent(v) { this._text = String(v); this.children = []; },
    get textContent() {
      if (this.children.length) return this.children.map(c => c.textContent).join("");
      return this._text;
    },
    setAttribute(k, v) {
      this.attrs[k] = String(v);
      if (k === "value") this.value = String(v);
    },
    getAttribute(k) { return this.attrs[k]; },
    appendChild(child) {
      this.children.push(child);
      if (this.tagName === "SELECT" && child.tagName === "OPTION" && child.selected) {
        this.value = child.value;
      }
      return child;
    },
    removeChild(child) {
      const idx = this.children.indexOf(child);
      if (idx >= 0) this.children.splice(idx, 1);
    },
    get firstChild() { return this.children[0] || null; },
    addEventListener(evt, fn) { (this.listeners[evt] = this.listeners[evt] || []).push(fn); },
    dispatch(evt) { (this.listeners[evt] || []).forEach(fn => fn({ target: this })); }
  };
}
function findAll(node, pred, out = []) {
  if (pred(node)) out.push(node);
  for (const c of node.children || []) findAll(c, pred, out);
  return out;
}
function tbodyRows(panel, tableIndex = 0) {
  const tables = findAll(panel, n => n.tagName === "TABLE");
  const tb = findAll(tables[tableIndex], n => n.tagName === "TBODY")[0];
  return tb ? tb.children : [];
}

const bundle = fs.readFileSync(process.argv[2], "utf8");
const sandbox = {
  window: {},
  document: {
    readyState: "complete",
    documentElement: makeNode("html"),
    createElement: tag => makeNode(tag),
    createElementNS: (_ns, tag) => makeNode(tag),
    createTextNode: txt => ({ tagName: "#TEXT", textContent: String(txt), children: [] }),
    getElementById: () => null,
    addEventListener: () => {}
  }
};
sandbox.window = sandbox;
vm.runInNewContext(bundle, sandbox);

const deepView = sandbox.AG_VIEWS.deep;
assert.strictEqual(typeof deepView, "function");

// 1. Verify severity order (critical first!) and sort controls on all 4 panels.
const sortData = {
  hotspot_profiles: {
    profiles: [
      { node: "m-low", score: 10, severity: "low", archetypes: [], dimensions: {}, unmeasured_dimensions: [], reasons: [] },
      { node: "m-med", score: 50, severity: "medium", archetypes: [], dimensions: {}, unmeasured_dimensions: [], reasons: [] },
      { node: "m-high", score: 70, severity: "high", archetypes: [], dimensions: {}, unmeasured_dimensions: [], reasons: [] },
      { node: "m-crit", score: 95, severity: "critical", archetypes: [], dimensions: {}, unmeasured_dimensions: [], reasons: [] }
    ],
    unmeasured_dimensions: [],
    limitations: []
  },
  loop_depth: {
    n_plus_one_candidates: [
      { kind: "http", method_id: "b", file: "b.py", line: 2, target: "zeta", loop_depth: 1, call_chain: [], reason: "h" },
      { kind: "sql", method_id: "a", file: "a.py", line: 1, target: "alpha", loop_depth: 3, call_chain: [], reason: "s" }
    ],
    nested_loop_hotspots: [
      { method_id: "o", class_id: "c", name: "outer", file: "o.py", line: 1, local_loop_depth: 1, transitive_loop_depth: 3, call_chain: [] },
      { method_id: "i", class_id: "c", name: "inner", file: "i.py", line: 1, local_loop_depth: 2, transitive_loop_depth: 2, call_chain: [] }
    ],
    language_coverage: [{ language: "python", status: "ready", measured: true, methods_analyzed: 2 }],
    limitations: []
  },
  dead_code: {
    internal_unreferenced: [
      { symbol_id: "1", kind: "type", name: "z_sym", file: "a.py", line: 1, exposure: "internal", module: "m2", reason: "r" },
      { symbol_id: "2", kind: "method", name: "a_sym", file: "b.py", line: 2, exposure: "internal", module: "m1", reason: "r" }
    ],
    exported_unreferenced: [],
    excluded_entry_points: 0,
    unresolved_calls: 0,
    language_coverage: [{ language: "python", status: "ready", measured: true, total_symbols: 2, unresolved_calls: 0, unreferenced_internal: 2, unreferenced_exported: 0 }],
    limitations: []
  },
  service_coupling: {
    self_calls: [],
    pairs: [
      { from_service: "alpha", to_service: "gamma", call_count: 1, shared_types: [{ type_name: "T1", file: "a.go", line: 1 }, { type_name: "T2", file: "a.go", line: 2 }], shared_tables: [] },
      { from_service: "beta", to_service: "gamma", call_count: 5, shared_types: [], shared_tables: [] }
    ],
    metrics: [
      { service: "alpha", fan_in: 4, fan_out: 1, instability: 0.2, shared_type_count: 5, self_call_count: 0 },
      { service: "beta", fan_in: 1, fan_out: 9, instability: 0.9, shared_type_count: 1, self_call_count: 2 }
    ],
    attributed_shared_libraries: [],
    limitations: []
  }
};
const state1 = {
  lang: "en",
  data: sortData,
  deepFilter: {
    hotspotArchetype: "", hotspotSeverity: "", hotspotSort: "score", hotspotQuery: "",
    loopKind: "", loopSort: "depth", loopQuery: "",
    deadExposure: "internal", deadSort: "location", deadQuery: "",
    couplingSort: "self_calls", couplingQuery: ""
  }
};
const root1 = makeNode("div");
deepView(root1, state1);
const [hpPanel, loopPanel, deadPanel, coupPanel] = root1.children;

const sevOrder = tbodyRows(hpPanel, 0).map(tr => tr.children[0].textContent);
assert.deepStrictEqual(sevOrder, ["critical", "high", "medium", "low"]);

assert.strictEqual(tbodyRows(loopPanel, 0)[0].children[2].textContent, "alpha");
assert.strictEqual(tbodyRows(loopPanel, 1)[0].children[0].textContent, "outer");
const loopSelects = findAll(loopPanel, n => n.tagName === "SELECT");
assert.strictEqual(loopSelects.length, 2);
loopSelects[1].value = "local_depth";
loopSelects[1].dispatch("change");
assert.strictEqual(tbodyRows(loopPanel, 1)[0].children[0].textContent, "inner");

assert.strictEqual(tbodyRows(deadPanel, 0)[0].children[1].textContent, "z_sym");
const deadSelects = findAll(deadPanel, n => n.tagName === "SELECT");
assert.strictEqual(deadSelects.length, 1);
deadSelects[0].value = "name";
deadSelects[0].dispatch("change");
assert.strictEqual(tbodyRows(deadPanel, 0)[0].children[1].textContent, "a_sym");

assert.strictEqual(tbodyRows(coupPanel, 1)[0].children[0].textContent, "beta");
const coupSelects = findAll(coupPanel, n => n.tagName === "SELECT");
assert.strictEqual(coupSelects.length, 1);
coupSelects[0].value = "shared_types";
coupSelects[0].dispatch("change");
assert.strictEqual(tbodyRows(coupPanel, 0)[0].children[0].textContent, "alpha \u2192 gamma");
assert.strictEqual(tbodyRows(coupPanel, 1)[0].children[0].textContent, "alpha");
coupSelects[0].value = "instability";
coupSelects[0].dispatch("change");
assert.strictEqual(tbodyRows(coupPanel, 1)[0].children[0].textContent, "beta");

// 2. Verify unmeasured-only loop_depth & dead_code payloads render "Not measured", never "0".
const unmeasuredState = {
  lang: "en",
  data: {
    loop_depth: {
      nested_loop_hotspots: [],
      n_plus_one_candidates: [],
      language_coverage: [{ language: "php", status: "unmeasured", measured: false, methods_analyzed: 0, reason: "uninstrumented" }],
      limitations: []
    },
    dead_code: {
      internal_unreferenced: [],
      exported_unreferenced: [],
      excluded_entry_points: 0,
      unresolved_calls: 0,
      language_coverage: [{ language: "php", status: "unmeasured", measured: false, total_symbols: 0, unresolved_calls: 0, unreferenced_internal: 0, unreferenced_exported: 0, reason: "unavailable" }],
      limitations: []
    }
  },
  deepFilter: {
    hotspotArchetype: "", hotspotSeverity: "", hotspotSort: "score", hotspotQuery: "",
    loopKind: "", loopSort: "depth", loopQuery: "",
    deadExposure: "internal", deadSort: "location", deadQuery: "",
    couplingSort: "self_calls", couplingQuery: ""
  }
};
const root2 = makeNode("div");
deepView(root2, unmeasuredState);
const [, uLoopPanel, uDeadPanel] = root2.children;
const loopBadge = uLoopPanel.children[0].children[1].textContent;
assert.strictEqual(loopBadge, "Not measured");
assert.ok(!uLoopPanel.textContent.includes("0 N+1 / 0"));

const deadBadge = uDeadPanel.children[0].children[1].textContent;
assert.strictEqual(deadBadge, "Not measured");
assert.ok(!uDeadPanel.textContent.includes("Internal: 0"));
assert.ok(!uDeadPanel.textContent.includes("Exported: 0"));
assert.ok(!uDeadPanel.textContent.includes("Unresolved calls: 0"));
const covRow = tbodyRows(uDeadPanel, 0)[0];
assert.strictEqual(covRow.children[1].textContent, "Not measured");
for (const idx of [2, 3, 4, 5]) {
  assert.strictEqual(covRow.children[idx].textContent, "\u2014");
}
"##;

#[test]
fn deep_analysis_js_sorting_and_unmeasured_rendering_verified_in_node() {
    let has_node = svelo_core::command("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_node {
        return;
    }
    let pid = std::process::id();
    let bundle_path = std::env::temp_dir().join(format!("svelo_deep_bundle_{pid}.js"));
    let runner_path = std::env::temp_dir().join(format!("svelo_deep_runner_{pid}.js"));
    std::fs::write(&bundle_path, script_bundle()).expect("write bundle");
    std::fs::write(&runner_path, DEEP_JS_RUNTIME_HARNESS).expect("write harness");
    let output = svelo_core::command("node")
        .args([
            runner_path.to_str().expect("utf8 runner"),
            bundle_path.to_str().expect("utf8 bundle"),
        ])
        .output()
        .expect("run node harness");
    let _ = std::fs::remove_file(&bundle_path);
    let _ = std::fs::remove_file(&runner_path);
    assert!(
        output.status.success(),
        "node deep-analysis DOM harness failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn svelo_brand_theme_and_embedded_logo_are_present() {
    let view = sample_view();
    let report = sample_report();
    let input = HtmlReportInput {
        project: "brand-demo",
        revision: Some("abc1234"),
        commit_date: Some("2026-12-08T08:00:00Z"),
        scope: "depth 2",
        initial_lang: DocLang::De,
        view: &view,
        report: &report,
        dsm_order: &[NodeId(0), NodeId(1), NodeId(2)],
        cyclic_edges: &BTreeSet::new(),
        sccs: &[],
        review: None,
        services: None,
        contracts: None,
        scans: HtmlScans::default(),
        evidence_gaps: &[],
        hotspot_profiles: None,
        loop_depth: None,
        dead_code: None,
        service_coupling: None,
    };
    let html = render_html_report(&input);
    // Embedded Svelo SVG favicon as data URI (offline, CSP-safe).
    assert!(
        html.contains(
            "<link rel=\"icon\" type=\"image/svg+xml\" href=\"data:image/svg+xml;base64,"
        ),
        "missing embedded SVG favicon data URI"
    );
    // Svelo Desktop dark/light theme tokens from theme.slint.
    for token in [
        "#101722", "#182231", "#5B9CF6", "#E6EDF7", "#FF6B61", "#3FC48D", "#F5F7FB", "#172033",
        "#2563EB",
    ] {
        assert!(
            CSS_SOURCE.contains(token),
            "missing Svelo theme color token `{token}` in report.css"
        );
    }
    // Inline Svelo isometric S brand mark in the rendered report header.
    let bundle = script_bundle();
    assert!(
        bundle.contains("renderBrandLogo") && bundle.contains("svelo-brand-logo"),
        "missing embedded Svelo SVG brand logo in header script"
    );
    assert!(
        bundle.contains("M 126 155 L 256 80 L 386 155 L 386 211 L 256 136 L 126 211 Z")
            && bundle.contains("M 386 357 L 256 432 L 126 357 L 126 301 L 256 376 L 386 301 Z")
            && bundle.contains("M 126 155 L 386 301 L 386 357 L 126 211 Z"),
        "missing official Svelo isometric S logo vector paths"
    );
    assert!(
        !bundle.contains("M 70 392 L 156 120") && !bundle.contains("ag-brand-logo"),
        "legacy AG brand logo still present in header script"
    );
}
