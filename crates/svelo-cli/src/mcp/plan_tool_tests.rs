//! MCP tests for `validate_plan`, additive `SimOpWire` (`add_node`/`add_edge`),
//! and `simulate` (`brief: true`) + `verify_brief` with planned nodes/edges.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::ErrorCode;
use serde_json::{Value, json};

use crate::mcp::brief_tools::{SimulateParams, VerifyBriefParams};
use crate::mcp::plan_tools::ValidatePlanParams;
use crate::mcp::profile::McpProfile;
use crate::mcp::server::SveloTools;
use crate::mcp::tools::{self, SimNodeKindWire, SimOpWire};
use svelo_engine::analysis::{SimNodeKind, SimOp};

fn layered_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
    std::fs::create_dir_all(dir.path().join("src/domain")).unwrap();
    std::fs::write(
        dir.path().join("src/app/main.ts"),
        "import { model } from '../domain/model';\nexport const run = () => model();\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/domain/model.ts"),
        "export const model = () => 1;\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n\
         [project]\nsource_roots = ['src']\nlanguages = ['ts']\n\
         [modules]\ndepth = 0\n\
         [[layers]]\nname = 'app'\ncontains = ['app', 'app/**']\nmay_depend_on = ['domain']\n\
         [[layers]]\nname = 'domain'\ncontains = ['domain', 'domain/**']\nmay_depend_on = []\n",
    )
    .unwrap();
    dir
}

fn file_cycle_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
    std::fs::write(
        dir.path().join("src/app/a.ts"),
        "import { b } from './b';\nexport const a = () => b();\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/app/b.ts"),
        "export const b = () => 2;\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n\
         [project]\nsource_roots = ['src']\nlanguages = ['ts']\n\
         [modules]\ndepth = 0\n\
         [rules]\ndeny_cycles = 'file'\n",
    )
    .unwrap();
    dir
}

fn review_gate_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for m in ["c1", "c2", "stable", "unstable", "leaf"] {
        std::fs::create_dir_all(dir.path().join(format!("src/{m}"))).unwrap();
    }
    std::fs::write(
        dir.path().join("src/c1/x.ts"),
        "import { s } from '../stable/s';\nexport const x = () => s();\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/c2/y.ts"),
        "import { s } from '../stable/s';\nexport const y = () => s();\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/stable/s.ts"),
        "export const s = () => 1;\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/unstable/u.ts"),
        "import { l } from '../leaf/l';\nexport const u = () => l();\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/leaf/l.ts"),
        "export const l = () => 2;\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n\
         [project]\nsource_roots = ['src']\nlanguages = ['ts']\n\
         [modules]\ndepth = 0\n\
         [rules]\ndeny_cycles = 'off'\n\
         [review]\nmax_sdp_violations = 0\n",
    )
    .unwrap();
    dir
}

fn many_findings_fixture(count: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
    std::fs::create_dir_all(dir.path().join("src/domain")).unwrap();
    std::fs::write(
        dir.path().join("src/app/main.ts"),
        "export const main = () => 1;\n",
    )
    .unwrap();
    let mut rules = String::new();
    for i in 0..count {
        std::fs::write(
            dir.path().join(format!("src/domain/t{i:02}.ts")),
            format!("export const t{i} = {i};\n"),
        )
        .unwrap();
        rules.push_str(&format!(
            "[[dependency_rules]]\n\
             name = 'forbid-target-{i:02}'\n\
             from = ['app/**']\n\
             to = ['domain/t{i:02}.ts']\n\
             message = 'Forbidden planned dependency from app to domain/t{i:02}.ts in large plan test'\n"
        ));
    }
    std::fs::write(
        dir.path().join("svelo.toml"),
        format!(
            "derive_layers = false\n\
             [project]\nsource_roots = ['src']\nlanguages = ['ts']\n\
             [modules]\ndepth = 0\n\
             {rules}"
        ),
    )
    .unwrap();
    dir
}

#[test]
fn sim_op_wire_roundtrips_all_five_variants() {
    const WIRE: &str = r#"[
        {"cut_edge":{"from":"a","to":"b"}},
        {"move_node":{"node":"x","new_parent":"p"}},
        {"merge":{"survivor":"a","absorbed":"b"}},
        {"add_node":{"node":"app/new.ts"}},
        {"add_node":{"node":"app/sub","kind":"module"}},
        {"add_edge":{"from":"app/new.ts","to":"domain/model.ts"}}
    ]"#;
    let wire: Vec<SimOpWire> = serde_json::from_str(WIRE).unwrap();
    let converted: Vec<SimOp> = wire.iter().map(SimOpWire::to_sim_op).collect();
    let direct: Vec<SimOp> = serde_json::from_str(WIRE).unwrap();
    assert_eq!(converted, direct);
    assert_eq!(
        converted[3],
        SimOp::AddNode {
            node: "app/new.ts".into(),
            kind: None,
        }
    );
    assert_eq!(
        converted[4],
        SimOp::AddNode {
            node: "app/sub".into(),
            kind: Some(SimNodeKind::Module),
        }
    );
    assert_eq!(
        converted[5],
        SimOp::AddEdge {
            from: "app/new.ts".into(),
            to: "domain/model.ts".into(),
        }
    );
}

#[tokio::test]
async fn validate_plan_pass_is_read_only_and_reports_deltas() {
    let dir = layered_fixture();
    let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);
    let reply = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![
                SimOpWire::AddNode {
                    node: "app/helper.ts".into(),
                    kind: None,
                },
                SimOpWire::AddEdge {
                    from: "app/helper.ts".into(),
                    to: "domain/model.ts".into(),
                },
            ],
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(reply.len() <= tools::MAX_RESPONSE_BYTES);
    let val: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(val["status"], "pass");
    assert_eq!(val["introduced_findings"], json!([]));
    assert_eq!(val["resolved_findings"], json!([]));
    assert_eq!(val["review_gates"]["breached_gates"], json!([]));
    assert!(val["acd_before"].is_number());
    assert!(val["acd_after"].is_number());
    assert!(val["scc_count_before"].is_number());
    assert!(val["scc_count_after"].is_number());
    assert!(!dir.path().join("src/app/helper.ts").exists());
}

#[tokio::test]
async fn validate_plan_fails_on_layer_violation() {
    let dir = layered_fixture();
    let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Full);
    let reply = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![
                SimOpWire::AddNode {
                    node: "domain/bad.ts".into(),
                    kind: Some(SimNodeKindWire::File),
                },
                SimOpWire::AddEdge {
                    from: "domain/bad.ts".into(),
                    to: "app/main.ts".into(),
                },
            ],
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(reply.len() <= tools::MAX_RESPONSE_BYTES);
    let val: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(val["status"], "fail");
    let introduced = val["introduced_findings"].as_array().unwrap();
    assert!(
        introduced
            .iter()
            .any(|f| f["kind"] == "layer_violation" && f["severity"] == "error"),
        "expected layer_violation error, got {val}"
    );
}

#[tokio::test]
async fn validate_plan_fails_on_file_cycle_when_deny_cycles_file() {
    let dir = file_cycle_fixture();
    let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);
    let reply = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![SimOpWire::AddEdge {
                from: "app/b.ts".into(),
                to: "app/a.ts".into(),
            }],
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(reply.len() <= tools::MAX_RESPONSE_BYTES);
    let val: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(val["status"], "fail");
    let introduced = val["introduced_findings"].as_array().unwrap();
    assert!(
        introduced
            .iter()
            .any(|f| f["kind"] == "file_cycle" && f["severity"] == "error"),
        "expected file_cycle error, got {val}"
    );
}

#[tokio::test]
async fn validate_plan_fails_on_review_gate_breach() {
    let dir = review_gate_fixture();
    let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);
    let reply = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![SimOpWire::AddEdge {
                from: "stable/s.ts".into(),
                to: "unstable/u.ts".into(),
            }],
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(reply.len() <= tools::MAX_RESPONSE_BYTES);
    let val: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(val["status"], "fail");
    let breached = val["review_gates"]["breached_gates"].as_array().unwrap();
    assert!(
        breached.iter().any(|g| g == "max_sdp_violations"),
        "expected max_sdp_violations breach, got {val}"
    );
    assert!(
        val["review_gates"]["sdp_violations_after"]
            .as_u64()
            .unwrap()
            > 0
    );
}

#[tokio::test]
async fn validate_plan_rejects_empty_invalid_ops_and_empty_project() {
    let dir = layered_fixture();
    let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);

    let empty_ops = handler
        .validate_plan(Parameters(ValidatePlanParams::default()))
        .await
        .unwrap_err();
    assert_eq!(empty_ops.code, ErrorCode::INVALID_PARAMS);

    let bad_edge = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![SimOpWire::AddEdge {
                from: "ghost/a.ts".into(),
                to: "app/main.ts".into(),
            }],
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert_eq!(bad_edge.code, ErrorCode::INVALID_PARAMS);

    let bad_node = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![SimOpWire::AddNode {
                node: "../escape.ts".into(),
                kind: None,
            }],
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert_eq!(bad_node.code, ErrorCode::INVALID_PARAMS);

    let missing_rev = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![SimOpWire::AddNode {
                node: "app/helper.ts".into(),
                kind: None,
            }],
            offset: Some(1),
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert_eq!(missing_rev.code, ErrorCode::INVALID_PARAMS);

    let empty_dir = tempfile::tempdir().unwrap();
    let empty_handler =
        SveloTools::with_profile(empty_dir.path().to_path_buf(), McpProfile::Compact);
    let empty_proj = empty_handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops: vec![SimOpWire::AddNode {
                node: "app/a.ts".into(),
                kind: None,
            }],
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert_eq!(empty_proj.code, ErrorCode::INVALID_PARAMS);
}

#[tokio::test]
async fn validate_plan_bounds_large_results_to_4kib_with_pagination() {
    let count = 35usize;
    let dir = many_findings_fixture(count);
    let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);
    let mut ops = vec![SimOpWire::AddNode {
        node: "app/planned.ts".into(),
        kind: None,
    }];
    for i in 0..count {
        ops.push(SimOpWire::AddEdge {
            from: "app/planned.ts".into(),
            to: format!("domain/t{i:02}.ts"),
        });
    }

    let (mut offset, mut rev, mut seen, mut pages) = (0usize, String::new(), 0usize, 0usize);
    loop {
        let reply = handler
            .validate_plan(Parameters(ValidatePlanParams {
                ops: ops.clone(),
                offset: Some(offset),
                limit: Some(50),
                expected_revision: (offset > 0).then(|| rev.clone()),
                ..Default::default()
            }))
            .await
            .unwrap();
        assert!(
            reply.len() <= tools::MAX_RESPONSE_BYTES,
            "page {pages} exceeded 4 KiB: {} bytes",
            reply.len()
        );
        let val: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(val["status"], "fail");
        if offset == 0 {
            rev = val["revision"].as_str().unwrap().into();
            assert_eq!(val["truncated"], true);
            assert!(val["next_offset"].is_u64());
        }
        seen += val["introduced_findings"].as_array().unwrap().len();
        pages += 1;
        match val["next_offset"].as_u64() {
            Some(next) => offset = next as usize,
            None => {
                assert_eq!(seen, count);
                break;
            }
        }
    }
    assert!(pages >= 2, "large plan must span multiple bounded pages");

    let stale = handler
        .validate_plan(Parameters(ValidatePlanParams {
            ops,
            offset: Some(1),
            expected_revision: Some("0000000000000000".into()),
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::INVALID_PARAMS);
}

#[tokio::test]
async fn simulate_brief_and_verify_brief_support_add_node_and_add_edge() {
    let dir = layered_fixture();
    let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);
    let ops = vec![
        SimOpWire::AddNode {
            node: "app/service.ts".into(),
            kind: Some(SimNodeKindWire::File),
        },
        SimOpWire::AddEdge {
            from: "app/service.ts".into(),
            to: "domain/model.ts".into(),
        },
    ];

    let delta_reply = handler
        .simulate(Parameters(SimulateParams {
            ops: ops.clone(),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(delta_reply.len() <= tools::MAX_RESPONSE_BYTES);
    let delta: Value = serde_json::from_str(&delta_reply).unwrap();
    assert_eq!(delta["introduced_findings"], json!([]));

    let brief_reply = handler
        .simulate(Parameters(SimulateParams {
            ops,
            brief: Some(true),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(brief_reply.len() <= tools::MAX_RESPONSE_BYTES);
    let brief_page: Value = serde_json::from_str(&brief_reply).unwrap();
    let inv = brief_page["target_invariants"].clone();
    assert_eq!(
        inv["added_nodes"],
        json!([{"node": "app/service.ts", "kind": "file"}])
    );
    assert_eq!(
        inv["added_edges"],
        json!([{"from": "app/service.ts", "to": "domain/model.ts"}])
    );

    let before_reply = handler
        .verify_brief(Parameters(VerifyBriefParams {
            target_invariants: Some(inv.clone()),
            view_depth: Some(0),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(before_reply.len() <= tools::MAX_RESPONSE_BYTES);
    assert_eq!(
        serde_json::from_str::<Value>(&before_reply).unwrap()["status"],
        "fail"
    );

    std::fs::write(
        dir.path().join("src/app/service.ts"),
        "import { model } from '../domain/model';\nexport const svc = () => model();\n",
    )
    .unwrap();
    let after_reply = handler
        .verify_brief(Parameters(VerifyBriefParams {
            target_invariants: Some(inv),
            view_depth: Some(0),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert!(after_reply.len() <= tools::MAX_RESPONSE_BYTES);
    assert_eq!(
        serde_json::from_str::<Value>(&after_reply).unwrap()["status"],
        "pass"
    );
}
