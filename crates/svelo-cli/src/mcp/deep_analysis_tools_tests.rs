//! Fail-first tests for Ticket 12: deep-analysis MCP tools, `config_view`, and `check`.

use std::path::Path;

use rmcp::ServerHandler;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::ErrorCode;
use serde_json::Value;
use svelo_engine::core::{
    DEEP_ANALYSIS_SCHEMA_VERSION, DeadCodeReport, HotspotDimensions, HotspotProfile,
    HotspotProfilesReport, HotspotSeverity, LoopDepthReport, MethodTransitiveLoop,
    NPlusOneCandidate, NPlusOneKind, ServiceCouplingMetrics, ServiceCouplingReport,
    ServiceDependencyKind, ServiceEvidence, ServicePairCoupling, ServiceSelfCall, SymbolExposure,
    UnreferencedSymbol,
};
use tempfile::TempDir;

use crate::mcp::deep_analysis_tools::{
    DeadCodeParams, HotspotProfilesParams, LoopDepthParams, ServiceCouplingParams, dead_code_value,
    hotspot_profiles_value, loop_depth_value, service_coupling_value,
};
use crate::mcp::incremental_tools::CheckParams;
use crate::mcp::profile::McpProfile;
use crate::mcp::server::SveloTools;
use crate::mcp::tools::{self, MAX_RESPONSE_BYTES};

fn write_deep_config_fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
    std::fs::write(
        dir.path().join("src/app/main.ts"),
        "export function main(): number { return 1; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("svelo.toml"),
        r#"derive_layers = false
[project]
source_roots = ["src"]
languages = ["ts"]

[store]
rich_sync = true

[review.hotspot_thresholds]
critical = 85.0
high = 65.0
medium = 45.0
low = 25.0
min_lines = 100

[services]
shared_libraries = ["core-sdk"]
[services.module_mappings]
"*.Shared" = "platform"

[[rules.cypher]]
id = "no-root-modules"
severity = "error"
message = "Cypher rule found a matching module"
query = "MATCH (m:module) RETURN m.name AS module"
on_unmeasured = "report"
"#,
    )
    .unwrap();
    dir
}

fn write_service_self_call_fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("orders")).unwrap();
    std::fs::write(
        dir.path().join("orders/go.mod"),
        "module example.com/orders\n\ngo 1.22\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("orders/main.go"),
        "package main\n\nimport \"net/http\"\n\nfunc selfPing(c *http.Client) {\n\treq, _ := http.NewRequest(\"GET\", \"http://orders:8080/internal\", nil)\n\tc.Do(req)\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("compose.yaml"),
        "services:\n  orders:\n    build: ./orders\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("svelo.toml"),
        r#"derive_layers = false
[project]
source_roots = ["orders"]
languages = ["go"]
[rules]
deny_cycles = "off"
[[rules.custom]]
id = "no-self-calls"
kind = "forbid_service_self_call"
severity = "error"
message = "Service must not call itself over HTTP"
"#,
    )
    .unwrap();
    dir
}

fn assert_bounded_json(text: &str) -> Value {
    assert!(
        text.len() <= MAX_RESPONSE_BYTES,
        "response exceeded {MAX_RESPONSE_BYTES} bytes: {}",
        text.len()
    );
    serde_json::from_str(text).expect("valid JSON")
}

#[test]
fn full_profile_registers_deep_analysis_tools_and_compact_hides_them() {
    let full_tools = SveloTools::full_router().list_all();
    let compact = SveloTools::with_profile(Path::new(".").to_path_buf(), McpProfile::Compact);

    for (name, extra_prop) in [
        ("loop_depth", None),
        ("dead_code", Some("include_exported")),
        ("hotspot_profiles", Some("with_complexity")),
        ("service_coupling", None),
    ] {
        let tool = full_tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("full profile missing `{name}`"));
        let schema = serde_json::to_value(&tool.input_schema).unwrap();
        for field in ["path", "offset", "limit"] {
            assert!(
                schema["properties"].get(field).is_some(),
                "{name} schema missing `{field}`"
            );
        }
        if let Some(prop) = extra_prop {
            assert!(
                schema["properties"].get(prop).is_some(),
                "{name} schema missing `{prop}`"
            );
        }
        assert!(
            compact.get_tool(name).is_none(),
            "compact profile must hide `{name}`"
        );
    }
}

#[tokio::test]
async fn config_view_exposes_cypher_hotspot_thresholds_services_and_rich_sync() {
    let dir = write_deep_config_fixture();
    let run = tools::analyze_run(dir.path(), None).unwrap();

    let all_val =
        tools::config_view_value(&run.file_graph, &run.report, &run.loaded, None).unwrap();
    let all = assert_bounded_json(&tools::guarded(&all_val).to_string());
    assert_eq!(all["provenance"]["rules"], "declared");
    assert_eq!(all["provenance"]["store"], "declared");
    assert_eq!(all["provenance"]["review"], "declared");
    assert_eq!(all["provenance"]["services"], "declared");
    assert_eq!(all["cypher_rules"][0]["id"], "no-root-modules");
    assert_eq!(all["cypher_rules"][0]["on_unmeasured"], "report");
    assert_eq!(all["store"]["rich_sync"], true);
    assert_eq!(all["hotspot_thresholds"]["critical"], 85.0);
    assert_eq!(all["hotspot_thresholds"]["min_lines"], 100);
    assert_eq!(
        all["services"]["shared_libraries"],
        serde_json::json!(["core-sdk"])
    );
    assert_eq!(all["services"]["module_mappings"]["*.Shared"], "platform");

    let svc_val =
        tools::config_view_value(&run.file_graph, &run.report, &run.loaded, Some("services"))
            .unwrap();
    let svc = assert_bounded_json(&tools::guarded(&svc_val).to_string());
    assert_eq!(
        svc["provenance"],
        serde_json::json!({"services": "declared"})
    );
    assert_eq!(
        svc["services"]["shared_libraries"],
        serde_json::json!(["core-sdk"])
    );
}

#[tokio::test]
async fn check_surfaces_cypher_and_service_self_call_findings() {
    let cypher_dir = write_deep_config_fixture();
    let cypher_handler = SveloTools::new(cypher_dir.path().to_path_buf());
    let cypher_text = cypher_handler
        .check(Parameters(CheckParams::default()))
        .await
        .unwrap();
    let cypher_val = assert_bounded_json(&cypher_text);
    let findings = cypher_val["findings"].as_array().unwrap();
    #[cfg(not(feature = "db"))]
    {
        assert_eq!(cypher_val["status"], "pass");
        assert!(
            findings
                .iter()
                .any(|f| f["id"] == "fitness-unmeasured:no-root-modules" && f["severity"] == "info"),
            "slim check must emit fitness-unmeasured info finding: {cypher_val}"
        );
    }
    #[cfg(feature = "db")]
    {
        assert_eq!(cypher_val["status"], "fail");
        assert!(
            findings.iter().any(|f| {
                f["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("fitness:no-root-modules:"))
                    && f["severity"] == "error"
            }),
            "db check must emit evaluated cypher finding: {cypher_val}"
        );
    }

    let svc_dir = write_service_self_call_fixture();
    let svc_handler = SveloTools::new(svc_dir.path().to_path_buf());
    let svc_text = svc_handler
        .check(Parameters(CheckParams::default()))
        .await
        .unwrap();
    let svc_val = assert_bounded_json(&svc_text);
    assert_eq!(svc_val["status"], "fail");
    assert!(
        svc_val["findings"].as_array().unwrap().iter().any(|f| {
            f["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("fitness:no-self-calls:"))
        }),
        "check must surface forbid_service_self_call finding: {svc_val}"
    );
}

fn write_go_service_root(root: &Path) {
    std::fs::create_dir_all(root.join("orders")).unwrap();
    std::fs::write(root.join("orders/go.mod"), "module example.com/orders\n").unwrap();
    std::fs::write(
        root.join("orders/main.go"),
        "package main\nfunc helper() {}\nfunc nested(n int) {\n\tfor i := 0; i < n; i++ {\n\t\tfor j := 0; j < n; j++ { helper() }\n\t}\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("compose.yaml"),
        "services:\n  orders:\n    build: ./orders\n",
    )
    .unwrap();
}

#[tokio::test]
async fn full_profile_deep_analysis_handlers_run_within_4kib() {
    let dir = tempfile::tempdir().unwrap();
    write_go_service_root(dir.path());
    let handler = SveloTools::new(dir.path().to_path_buf());

    let loops = assert_bounded_json(
        &handler
            .loop_depth(Parameters(LoopDepthParams::default()))
            .await
            .unwrap(),
    );
    assert_eq!(loops["schema_version"], DEEP_ANALYSIS_SCHEMA_VERSION);
    assert!(loops["language_coverage"].is_array());

    let dead_default = assert_bounded_json(
        &handler
            .dead_code(Parameters(DeadCodeParams::default()))
            .await
            .unwrap(),
    );
    assert_eq!(dead_default["include_exported"], false);
    assert!(dead_default["limitations"].is_array());

    let dead_exported = assert_bounded_json(
        &handler
            .dead_code(Parameters(DeadCodeParams {
                include_exported: Some(true),
                ..Default::default()
            }))
            .await
            .unwrap(),
    );
    assert_eq!(dead_exported["include_exported"], true);

    let hp_no_cx = assert_bounded_json(
        &handler
            .hotspot_profiles(Parameters(HotspotProfilesParams::default()))
            .await
            .unwrap(),
    );
    assert_eq!(hp_no_cx["with_complexity"], false);
    assert!(hp_no_cx["unmeasured_dimensions"].is_array());

    let hp_cx = assert_bounded_json(
        &handler
            .hotspot_profiles(Parameters(HotspotProfilesParams {
                with_complexity: Some(true),
                ..Default::default()
            }))
            .await
            .unwrap(),
    );
    assert_eq!(hp_cx["with_complexity"], true);

    let coupling = assert_bounded_json(
        &handler
            .service_coupling(Parameters(ServiceCouplingParams::default()))
            .await
            .unwrap(),
    );
    assert!(coupling["attributed_shared_libraries"].is_array());
}

#[tokio::test]
async fn full_profile_deep_analysis_handlers_reject_escapes_and_bad_limits() {
    let base = tempfile::tempdir().unwrap();
    let (root, outside) = (base.path().join("proj"), base.path().join("outside"));
    write_go_service_root(&root);
    std::fs::create_dir_all(&outside).unwrap();
    let handler = SveloTools::new(root);

    for bad_path in ["../outside".to_string(), outside.display().to_string()] {
        let lp = LoopDepthParams {
            path: Some(bad_path.clone()),
            ..Default::default()
        };
        let dp = DeadCodeParams {
            path: Some(bad_path.clone()),
            ..Default::default()
        };
        let hp = HotspotProfilesParams {
            path: Some(bad_path.clone()),
            ..Default::default()
        };
        let sp = ServiceCouplingParams {
            path: Some(bad_path),
            ..Default::default()
        };
        assert_eq!(
            handler.loop_depth(Parameters(lp)).await.unwrap_err().code,
            ErrorCode::INVALID_PARAMS
        );
        assert_eq!(
            handler.dead_code(Parameters(dp)).await.unwrap_err().code,
            ErrorCode::INVALID_PARAMS
        );
        assert_eq!(
            handler
                .hotspot_profiles(Parameters(hp))
                .await
                .unwrap_err()
                .code,
            ErrorCode::INVALID_PARAMS
        );
        assert_eq!(
            handler
                .service_coupling(Parameters(sp))
                .await
                .unwrap_err()
                .code,
            ErrorCode::INVALID_PARAMS
        );
    }
    for bad_limit in [0usize, 201] {
        let lp = LoopDepthParams {
            limit: Some(bad_limit),
            ..Default::default()
        };
        assert_eq!(
            handler.loop_depth(Parameters(lp)).await.unwrap_err().code,
            ErrorCode::INVALID_PARAMS
        );
    }
}

#[test]
fn deep_analysis_pagination_enforces_4kib_omits_oversized_and_sanitizes_control_chars() {
    let report = LoopDepthReport {
        schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
        methods: vec![],
        nested_loop_hotspots: (0..45)
            .map(|i| MethodTransitiveLoop {
                method_id: format!("ts:src/mod_{i}.ts::Svc#run_{i}@10"),
                class_id: format!("ts:src/mod_{i}.ts::Svc"),
                name: format!("run_{i}\n\x1b[31m"),
                file: format!("src/mod_{i}.ts"),
                line: 10 + i,
                local_loop_depth: 2,
                transitive_loop_depth: 3,
                in_recursive_loop_cycle: false,
                call_chain: vec![],
            })
            .collect(),
        n_plus_one_candidates: vec![NPlusOneCandidate {
            kind: NPlusOneKind::Sql,
            method_id: "ts:src/huge.ts::Repo#bulk@1".into(),
            file: "src/huge.ts".into(),
            line: 1,
            target: "orders".into(),
            loop_depth: 2,
            call_chain: vec![],
            reason: "x".repeat(5000),
        }],
        language_coverage: vec![],
        limitations: vec!["Static screening only\t\r\n".into()],
    };

    let (mut offset, mut pages, mut saw_omitted, mut returned) = (0usize, 0usize, false, 0usize);
    loop {
        let val = loop_depth_value(
            &report,
            &LoopDepthParams {
                offset: Some(offset),
                limit: Some(50),
                ..Default::default()
            },
        )
        .unwrap();
        let text = val.to_string();
        assert!(text.len() <= MAX_RESPONSE_BYTES, "page size {}", text.len());
        assert!(!text.contains("\\u001b"), "control escape leaked: {text}");
        pages += 1;
        for item in val["items"].as_array().unwrap() {
            if item.get("omitted") == Some(&Value::Bool(true)) {
                saw_omitted = true;
            } else {
                returned += 1;
            }
        }
        match val["next_offset"].as_u64() {
            Some(next) => {
                assert!(next as usize > offset, "next_offset must advance");
                offset = next as usize;
            }
            None => break,
        }
    }
    assert!(pages >= 2, "expected multiple 4-KiB pages, got {pages}");
    assert!(
        saw_omitted,
        "oversized N+1 record must be explicitly omitted"
    );
    assert_eq!(returned, 45, "all 45 remaining hotspots must be delivered");
}

#[test]
fn loop_depth_builder_preserves_n_plus_one_domain_kind() {
    let mk = |kind: NPlusOneKind, target: &str| NPlusOneCandidate {
        kind,
        method_id: format!("ts:src/a.ts::S#{target}@1"),
        file: "src/a.ts".into(),
        line: 1,
        target: target.into(),
        loop_depth: 1,
        call_chain: vec![],
        reason: "call inside loop".into(),
    };
    let report = LoopDepthReport {
        schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
        n_plus_one_candidates: vec![
            mk(NPlusOneKind::Sql, "orders"),
            mk(NPlusOneKind::Http, "billing"),
            mk(NPlusOneKind::Grpc, "inventory"),
        ],
        ..Default::default()
    };
    let val = loop_depth_value(&report, &LoopDepthParams::default()).unwrap();
    let items = val["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    for (idx, expected_kind) in [(0, "sql"), (1, "http"), (2, "grpc")] {
        assert_eq!(items[idx]["record_kind"], "n_plus_one_candidate");
        assert_eq!(items[idx]["kind"], expected_kind);
    }
}

#[test]
fn dead_code_and_hotspot_builders_preserve_fields() {
    let dead = DeadCodeReport {
        schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
        internal_unreferenced: vec![UnreferencedSymbol {
            symbol_id: "ts:a.ts::A#priv@1".into(),
            kind: "method".into(),
            name: "priv".into(),
            file: "src/a.ts".into(),
            line: 1,
            exposure: SymbolExposure::Internal,
            module: "a".into(),
            reason: "no callers".into(),
        }],
        exported_unreferenced: vec![UnreferencedSymbol {
            symbol_id: "ts:a.ts::PubType@5".into(),
            kind: "type".into(),
            name: "PubType".into(),
            file: "src/a.ts".into(),
            line: 5,
            exposure: SymbolExposure::Exported,
            module: "a".into(),
            reason: "no project callers".into(),
        }],
        excluded_entry_points: 3,
        language_coverage: vec![],
        limitations: vec!["Dynamic dispatch is unmeasured".into()],
    };
    let hidden = dead_code_value(&dead, &DeadCodeParams::default()).unwrap();
    assert_eq!(hidden["total"], 1);
    assert_eq!(hidden["totals"]["exported_unreferenced"], 1);
    assert_eq!(hidden["items"][0]["record_kind"], "internal_unreferenced");
    assert_eq!(hidden["items"][0]["kind"], "method");
    let shown = dead_code_value(
        &dead,
        &DeadCodeParams {
            include_exported: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(shown["total"], 2);
    assert_eq!(shown["items"][0]["record_kind"], "internal_unreferenced");
    assert_eq!(shown["items"][0]["kind"], "method");
    assert_eq!(shown["items"][1]["record_kind"], "exported_unreferenced");
    assert_eq!(shown["items"][1]["kind"], "type");

    let hp = HotspotProfilesReport {
        schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
        profiles: vec![HotspotProfile {
            node: "core/a.ts".into(),
            score: 75.0,
            severity: HotspotSeverity::High,
            archetypes: vec![],
            dimensions: HotspotDimensions::default(),
            unmeasured_dimensions: vec!["complexity".into()],
            reasons: vec!["high churn".into()],
        }],
        unmeasured_dimensions: vec!["complexity".into()],
        ..Default::default()
    };
    let hp_val = hotspot_profiles_value(&hp, &HotspotProfilesParams::default()).unwrap();
    assert_eq!(hp_val["items"][0]["record_kind"], "hotspot_profile");
    assert_eq!(
        hp_val["unmeasured_dimensions"],
        serde_json::json!(["complexity"])
    );
}

#[test]
fn service_coupling_builder_preserves_all_kinds() {
    let sc = ServiceCouplingReport {
        schema_version: DEEP_ANALYSIS_SCHEMA_VERSION,
        self_calls: vec![
            ServiceSelfCall {
                service: "orders".into(),
                kind: ServiceDependencyKind::HttpCall,
                evidence: vec![ServiceEvidence {
                    file: "orders/main.go".into(),
                    pointer: "http".into(),
                    line: Some(7),
                    description: "self http call".into(),
                }],
            },
            ServiceSelfCall {
                service: "orders".into(),
                kind: ServiceDependencyKind::GrpcCall,
                evidence: vec![ServiceEvidence {
                    file: "orders/main.go".into(),
                    pointer: "grpc".into(),
                    line: Some(12),
                    description: "self grpc call".into(),
                }],
            },
        ],
        pairs: vec![ServicePairCoupling {
            from_service: "orders".into(),
            to_service: "billing".into(),
            call_count: 2,
            shared_types: vec![],
            shared_tables: vec!["invoices".into()],
        }],
        metrics: vec![ServiceCouplingMetrics {
            service: "orders".into(),
            fan_in: 0,
            fan_out: 1,
            instability: 1.0,
            shared_type_count: 0,
            self_call_count: 2,
        }],
        attributed_shared_libraries: vec!["core-sdk".into()],
        limitations: vec![],
    };
    let sc_val = service_coupling_value(&sc, &ServiceCouplingParams::default()).unwrap();
    assert_eq!(sc_val["total"], 4);
    assert_eq!(sc_val["items"][0]["record_kind"], "self_call");
    assert_eq!(sc_val["items"][0]["kind"], "http_call");
    assert_eq!(sc_val["items"][1]["record_kind"], "self_call");
    assert_eq!(sc_val["items"][1]["kind"], "grpc_call");
    assert_eq!(sc_val["items"][2]["record_kind"], "service_pair");
    assert_eq!(sc_val["items"][3]["record_kind"], "service_metric");
    assert_eq!(
        sc_val["attributed_shared_libraries"],
        serde_json::json!(["core-sdk"])
    );
}

#[cfg(not(feature = "db"))]
#[tokio::test]
async fn slim_check_fails_when_cypher_rule_sets_on_unmeasured_fail() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/a.ts"), "export const a = 1;\n").unwrap();
    std::fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[[rules.cypher]]\nid = \"must-check\"\nseverity = \"error\"\nquery = \"MATCH (m:module) RETURN m.name\"\non_unmeasured = \"fail\"\n",
    )
    .unwrap();
    let handler = SveloTools::new(dir.path().to_path_buf());
    let val = assert_bounded_json(
        &handler
            .check(Parameters(CheckParams::default()))
            .await
            .unwrap(),
    );
    assert_eq!(val["status"], "fail");
    assert!(
        val["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| { f["id"] == "fitness-unmeasured:must-check" && f["severity"] == "error" })
    );
}
