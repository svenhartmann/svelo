use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use svelo_core::{
    CanonicalPath, Config, DocLang, Edge, Graph, Node, NodeId, NodeKind, Ref, Report, Status,
    Summary,
};
use svelo_report::HtmlReportPayload;
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::config::load_config;
use crate::effective::{AnalysisRun, analyze_run_quiet};
use crate::pipeline::{Level, SourceNames};
use crate::share_report_html::share_report_html;

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn fixture_copy(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(name);
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name),
        &root,
    );
    (dir, root)
}

fn extract_payload(html: &str) -> HtmlReportPayload {
    serde_json::from_str(extract_json_island(html)).expect("valid HtmlReportPayload JSON")
}

fn extract_json_island(html: &str) -> &str {
    let marker = "<script type=\"application/json\" id=\"svelo-data\">";
    let start = html.find(marker).expect("data island") + marker.len();
    let end = html[start..].find("</script>").expect("island end") + start;
    &html[start..end]
}

#[test]
fn py_layers_fixture_produces_deterministic_html_with_gaps_and_no_local_paths() {
    let (_dir, root) = fixture_copy("py-layers");
    let loaded = load_config(None, &root).expect("config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analysis");

    let html1 = share_report_html(&root, &run, DocLang::En).expect("html 1");
    let html2 = share_report_html(&root, &run, DocLang::En).expect("html 2");
    assert_eq!(
        html1, html2,
        "HTML report must be byte-identical across runs"
    );

    let payload = extract_payload(&html1);
    assert_eq!(payload.schema_version, 1);
    assert_eq!(payload.meta.project, "py-layers");
    assert_eq!(payload.meta.initial_lang, "en");
    assert!(payload.meta.revision.is_none());
    assert!(payload.meta.commit_date.is_none());
    assert!(
        payload
            .findings
            .iter()
            .any(|f| format!("{:?}", f.kind).contains("LayerViolation"))
    );
    assert!(
        payload
            .evidence_gaps
            .iter()
            .any(|g| g.code == "no_git_history")
    );
    assert!(
        payload
            .evidence_gaps
            .iter()
            .any(|g| g.code == "quality_not_imported")
    );
    assert!(
        payload
            .evidence_gaps
            .iter()
            .any(|g| g.code == "security_not_scanned")
    );
    assert!(
        !html1.contains(&*root.to_string_lossy()),
        "temp root path leaked into HTML"
    );
    if let Ok(canon) = root.canonical() {
        assert!(
            !html1.contains(&*canon.to_string_lossy()),
            "canonical temp root path leaked into HTML"
        );
    }
}

#[test]
fn compose_services_fixture_populates_services_and_respects_german_initial_lang() {
    let (_dir, root) = fixture_copy("compose-services");
    let loaded = load_config(None, &root).expect("config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analysis");

    let html = share_report_html(&root, &run, DocLang::De).expect("html");
    let payload = extract_payload(&html);
    assert_eq!(payload.meta.project, "compose-services");
    assert_eq!(payload.meta.initial_lang, "de");
    assert!(payload.services.present);
    let names: Vec<&str> = payload
        .services
        .services
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    for expected in ["orders", "billing", "shipping"] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
    assert!(!html.contains(&*root.to_string_lossy()));
}

#[test]
fn connection_string_secret_and_temp_path_never_leak_into_html() {
    let (_dir, root) = fixture_copy("py-layers");
    let sentinel = "SuperSecretSentinel99";
    let appsettings = format!(
        "{{\n  \"ConnectionStrings\": {{\n    \"Default\": \"Server=db.internal;Database=app;User Id=svc;Password={sentinel};\"\n  }}\n}}\n"
    );
    fs::write(root.join("appsettings.json"), appsettings).expect("write appsettings.json");

    let loaded = load_config(None, &root).expect("config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analysis");
    let html = share_report_html(&root, &run, DocLang::En).expect("html");

    assert!(
        !html.contains(sentinel),
        "raw password sentinel leaked into HTML output!"
    );
    assert!(
        !html.contains(&*root.to_string_lossy()),
        "temp root path leaked into HTML output!"
    );
    if let Ok(canon) = root.canonical() {
        assert!(
            !html.contains(&*canon.to_string_lossy()),
            "canonical temp root path leaked into HTML output!"
        );
    }
    let payload = extract_payload(&html);
    let sec = payload
        .scans
        .security
        .expect("static configuration finding should surface under security scan");
    assert!(
        sec.configuration
            .iter()
            .any(|c| c.file.ends_with("appsettings.json") && c.key == "Password"),
        "expected sanitized Password configuration finding: {:?}",
        sec.configuration
    );
}

fn synthetic_nodes(modules: u32, files_per_module: u32) -> (Vec<Node>, Vec<Node>) {
    let mut nodes = Vec::with_capacity((modules * (1 + files_per_module)) as usize);
    let mut view_nodes = Vec::with_capacity(modules as usize);
    for m in 0..modules {
        let name = format!("pkg/m_{m:03}");
        let node = Node {
            id: NodeId(m),
            name,
            kind: NodeKind::Module,
            parent: None,
            lang: None,
        };
        nodes.push(node.clone());
        view_nodes.push(node);
    }
    let mut next_id = modules;
    for m in 0..modules {
        for f in 0..files_per_module {
            nodes.push(Node {
                id: NodeId(next_id),
                name: format!("pkg/m_{m:03}/f_{f:02}.rs"),
                kind: NodeKind::File,
                parent: Some(NodeId(m)),
                lang: Some("rust".into()),
            });
            next_id += 1;
        }
    }
    (nodes, view_nodes)
}

fn synthetic_edges(modules: u32, edges_per_module: u32) -> Vec<Edge> {
    let mut out = Vec::with_capacity((modules * edges_per_module) as usize);
    for m in 0..modules {
        for step in 1..=edges_per_module {
            let to = (m + step) % modules;
            if to == m {
                continue;
            }
            out.push(Edge {
                from: NodeId(m),
                to: NodeId(to),
                refs: vec![Ref {
                    file: format!("src/pkg/m_{m:03}/f_00.rs"),
                    line: step + 1,
                    raw: format!("use crate::pkg::m_{to:03};"),
                }],
                count: Some(5),
            });
        }
    }
    out
}

fn synthetic_run(modules: u32, files_per_module: u32, edges_per_module: u32) -> AnalysisRun {
    let (nodes, view_nodes) = synthetic_nodes(modules, files_per_module);
    let view_edges = synthetic_edges(modules, edges_per_module);
    let edge_count = view_edges.len() as u32;
    let view = Graph {
        schema_version: 1,
        root: String::new(),
        nodes: view_nodes,
        edges: view_edges,
        semantic: None,
        review_kpis: None,
    };
    let graph = Graph {
        schema_version: 1,
        root: String::new(),
        nodes,
        edges: Vec::new(),
        semantic: None,
        review_kpis: None,
    };
    let report = Report {
        schema_version: 1,
        summary: Summary {
            nodes: modules,
            edges: edge_count,
            sccs: 1,
            largest_scc: modules,
            layer_violations: 0,
            status: Status::Fail,
            ccd: u64::from(modules) * 4,
            acd: 4.0,
            nccd: 1.5,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: BTreeMap::new(),
        semantic: None,
        review_kpis: None,
    };
    AnalysisRun {
        graph,
        report,
        config: Config::default(),
        view,
        warnings: Vec::new(),
        cache_hit: false,
        source_names: SourceNames::default(),
    }
}

#[test]
fn html_report_scales_linearly_on_thread_cpu_time() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("scale-bench");
    fs::create_dir_all(&root).unwrap();
    let small_run = synthetic_run(40, 2, 4);
    let large_run = synthetic_run(160, 2, 4);
    let (small_cpu, large_cpu) = fastest_pair(
        3,
        || {
            let html = share_report_html(&root, &small_run, DocLang::En).expect("small html");
            std::hint::black_box(html.len());
        },
        || {
            let html = share_report_html(&root, &large_run, DocLang::En).expect("large html");
            std::hint::black_box(html.len());
        },
    );
    assert!(
        small_cpu >= MIN_SMALL_SECS,
        "small CPU {small_cpu}s < floor"
    );
    let ratio = large_cpu / small_cpu;
    assert!(
        ratio < 12.0,
        "4x larger graph took {ratio:.2}x CPU (small={small_cpu:.4}s, large={large_cpu:.4}s)"
    );
}

#[test]
fn synthetic_3000_file_project_stays_under_two_mib_with_valid_json_and_csp() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("big-monorepo");
    fs::create_dir_all(&root).unwrap();
    // 260 modules * 12 files/module = 3,120 source files and 3,120 module edges.
    let run = synthetic_run(260, 12, 12);
    assert!(run.graph.nodes.len() >= 3_000);
    let html = share_report_html(&root, &run, DocLang::En).expect("html");
    assert!(
        html.len() < 2 * 1024 * 1024,
        "HTML exceeded 2 MiB budget: {} bytes",
        html.len()
    );
    assert!(!html.contains("http://") && !html.contains("https://"));
    let payload = extract_payload(&html);
    assert_eq!(payload.schema_version, 1);
    assert_eq!(payload.truncations["graph_nodes"].shown, 250);
    assert_eq!(payload.truncations["graph_nodes"].total, 260);
    assert_eq!(payload.truncations["graph_edges"].shown, 1500);
    assert_eq!(payload.truncations["dsm_nodes"].shown, 120);
    // Verify CSP SHA-256 hash matches exact embedded script bytes.
    let script_start = html.find("<script>").expect("script") + "<script>".len();
    let script_end = html[script_start..].find("</script>").expect("end") + script_start;
    let digest = Sha256::digest(&html.as_bytes()[script_start..script_end]);
    let b64 = encode_b64(&digest);
    assert!(
        html.contains(&format!("script-src 'sha256-{b64}'")),
        "CSP hash mismatch"
    );
}

fn encode_b64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let t = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(TABLE[((t >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((t >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((t >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(t & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn assert_no_local_paths(html: &str, root: &Path) {
    assert!(
        !html.contains(&*root.to_string_lossy()),
        "temp root path leaked into HTML"
    );
    if let Ok(canon) = root.canonical() {
        assert!(
            !html.contains(&*canon.to_string_lossy()),
            "canonical temp root path leaked into HTML"
        );
    }
}

#[test]
fn deep_analysis_python_shop_populates_loops_dead_code_hotspots_deterministically() {
    let (_dir, root) = fixture_copy("deep-analysis/n-plus-one/python-shop");
    let loaded = load_config(None, &root).expect("config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analysis");

    let html1 = share_report_html(&root, &run, DocLang::En).expect("html 1");
    let html2 = share_report_html(&root, &run, DocLang::En).expect("html 2");
    assert_eq!(html1, html2, "deep-analysis HTML must be byte-identical");
    assert_no_local_paths(&html1, &root);

    let json: serde_json::Value =
        serde_json::from_str(extract_json_island(&html1)).expect("valid JSON island");
    let loops = json
        .get("loop_depth")
        .expect("loop_depth section must be populated for python-shop");
    assert!(
        !loops["n_plus_one_candidates"]
            .as_array()
            .unwrap_or(&Vec::new())
            .is_empty(),
        "expected SQL N+1 candidates in loop_depth: {loops}"
    );
    assert!(
        !loops["nested_loop_hotspots"]
            .as_array()
            .unwrap_or(&Vec::new())
            .is_empty(),
        "expected nested loop hotspots in loop_depth: {loops}"
    );
    let cov = loops["language_coverage"].as_array().expect("coverage");
    assert!(
        cov.iter()
            .any(|c| c["language"] == "python" && c["measured"] == true),
        "expected measured python coverage: {cov:?}"
    );
    assert!(
        cov.iter()
            .any(|c| c["language"] == "php" && c["measured"] == false),
        "expected unmeasured php coverage: {cov:?}"
    );

    let dead = json
        .get("dead_code")
        .expect("dead_code section must be populated for python-shop");
    assert!(
        dead["unresolved_calls"].is_u64(),
        "dead_code must include unresolved_calls count"
    );
    assert!(
        !dead["limitations"]
            .as_array()
            .unwrap_or(&Vec::new())
            .is_empty(),
        "dead_code must carry reflection/dynamic-dispatch caveats"
    );
}

#[test]
fn deep_analysis_self_call_fixture_populates_service_coupling_without_leaking_paths() {
    let (_dir, root) = fixture_copy("deep-analysis/service-coupling/direct-self-call");
    let loaded = load_config(None, &root).expect("config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analysis");

    let html1 = share_report_html(&root, &run, DocLang::En).expect("html 1");
    let html2 = share_report_html(&root, &run, DocLang::En).expect("html 2");
    assert_eq!(html1, html2, "service-coupling HTML must be byte-identical");
    assert_no_local_paths(&html1, &root);

    let json: serde_json::Value =
        serde_json::from_str(extract_json_island(&html1)).expect("valid JSON island");
    let coupling = json
        .get("service_coupling")
        .expect("service_coupling section must be populated for direct-self-call");
    let self_calls = coupling["self_calls"].as_array().expect("self_calls");
    assert!(
        self_calls
            .iter()
            .any(|sc| sc["service"] == "compose.yaml::orders" && sc["kind"] == "http_call"),
        "expected HTTP self-call for compose.yaml::orders: {self_calls:?}"
    );
    assert!(
        self_calls
            .iter()
            .any(|sc| sc["service"] == "compose.yaml::orders" && sc["kind"] == "grpc_call"),
        "expected gRPC self-call for compose.yaml::orders: {self_calls:?}"
    );
    let pairs = coupling["pairs"].as_array().expect("pairs");
    assert!(
        pairs
            .iter()
            .any(|p| p["from_service"] == "compose.yaml::orders"
                && p["to_service"] == "compose.yaml::billing"),
        "expected compose.yaml::orders -> compose.yaml::billing pair: {pairs:?}"
    );
    let metrics = coupling["metrics"].as_array().expect("metrics");
    assert!(
        metrics
            .iter()
            .any(|m| m["service"] == "compose.yaml::orders"),
        "expected per-service metrics for compose.yaml::orders: {metrics:?}"
    );
}

#[test]
fn deep_analysis_py_layers_marks_missing_git_unmeasured_and_omits_absent_coupling() {
    let (_dir, root) = fixture_copy("py-layers");
    let loaded = load_config(None, &root).expect("config");
    let run = analyze_run_quiet(&root, &loaded, Level::Module).expect("analysis");

    let html = share_report_html(&root, &run, DocLang::En).expect("html");
    assert_no_local_paths(&html, &root);

    let json: serde_json::Value =
        serde_json::from_str(extract_json_island(&html)).expect("valid JSON island");
    let hotspots = json
        .get("hotspot_profiles")
        .expect("hotspot_profiles must be populated for py-layers");
    let unmeasured: Vec<&str> = hotspots["unmeasured_dimensions"]
        .as_array()
        .expect("unmeasured_dimensions")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    for dim in ["churn", "bus_factor_50", "active_days"] {
        assert!(
            unmeasured.contains(&dim),
            "missing unmeasured dimension `{dim}` in {unmeasured:?}"
        );
    }
    for profile in hotspots["profiles"].as_array().unwrap_or(&Vec::new()) {
        assert!(
            profile["dimensions"].get("churn").is_none()
                || profile["dimensions"]["churn"].is_null(),
            "missing git churn must stay omitted/null, never 0: {profile}"
        );
    }
    assert!(
        json.get("service_coupling").is_none(),
        "service_coupling should be omitted when no services exist"
    );
}
