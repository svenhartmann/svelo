//! MCP incremental `check{changed: [...]}` support (ADR 0031 T06).

use std::path::Path;

use rmcp::ErrorData;
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::core::Finding;
use svelo_engine::{
    IncrementalCheckOptions, IncrementalStatus, check_changed_files, gate_fails, view_notes,
};

use crate::mcp::tools;

/// Input of the `check` tool (Kap. 10.2: `{ path?, use_baseline?, changed?, fail_on_goal_findings? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct CheckParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Accept baseline-recorded cycles (like `svelo check --baseline`).
    pub use_baseline: Option<bool>,
    /// Optional changed source file paths inside the root for fast
    /// incremental checking (ADR 0031).
    pub changed: Option<Vec<String>>,
    /// Evaluate all declared `[[architecture.goals]]` in the gate (like `svelo check --fail-on-goal-findings`).
    pub fail_on_goal_findings: Option<bool>,
}

/// Run incremental `check` for caller-supplied `changed` paths, strictly
/// validating every path inside the server root (F02) before reading anything.
pub(crate) fn run_check_changed(
    server_root: &Path,
    path: Option<&str>,
    changed: &[String],
    use_baseline: bool,
) -> Result<String, ErrorData> {
    let root = tools::resolve_root(server_root, path)?;
    let mut resolved = Vec::with_capacity(changed.len());
    for raw in changed {
        if raw.trim().is_empty() {
            return Err(tools::invalid_params("changed file path must not be empty"));
        }
        let checked = tools::resolve_file_in_root(&root, Path::new(raw), false)?;
        resolved.push(checked);
    }
    let loaded = tools::load_config_at(&root)?;
    let baseline = use_baseline
        .then(|| {
            let bpath = tools::resolve_file_in_root(
                &root,
                Path::new(&loaded.config.rules.baseline),
                false,
            )?;
            tools::read_baseline(&bpath)
        })
        .transpose()?;
    let notes = view_notes(&root, &loaded.config).map_err(tools::invalid_params)?;
    let opts = IncrementalCheckOptions::default();
    let result = check_changed_files(&root, &loaded, &resolved, &opts).map_err(|err| {
        ErrorData::internal_error(format!("incremental check failed: {err}"), None)
    })?;

    let fails = match result.status {
        IncrementalStatus::ColdCacheSkipped | IncrementalStatus::BudgetExceeded => false,
        _ => gate_fails(&result.findings, baseline.as_ref(), &notes),
    };
    let status = match result.status {
        IncrementalStatus::ColdCacheSkipped => "cold_cache_skipped",
        IncrementalStatus::BudgetExceeded => "budget_exceeded",
        _ if fails => "fail",
        _ => "pass",
    };

    let answer = json!({
        "status": status,
        "scope": result.scope,
        "semantic_status": result.semantic_status,
        "changed_files": result.changed_files,
        "counts": {
            "findings": result.findings.len(),
            "new": result.new_findings.len(),
            "touched": result.touched_findings.len(),
            "resolved": result.resolved_findings.len(),
            "diagnostics": result.diagnostics.len(),
        },
        "findings": result.findings.iter().map(compact_finding).collect::<Vec<_>>(),
        "new_findings": result.new_findings.iter().map(compact_finding).collect::<Vec<_>>(),
        "resolved_findings": result.resolved_findings.iter().map(compact_finding).collect::<Vec<_>>(),
        "diagnostics": result.diagnostics,
        "hint": result.hint,
        "elapsed_ms": result.elapsed_ms,
    });
    Ok(tools::guarded(&answer).to_string())
}

fn compact_finding(f: &Finding) -> Value {
    json!({
        "id": f.id,
        "kind": f.kind,
        "severity": f.severity,
        "nodes": f.nodes,
        "edge_count": f.edge_count,
        "message": f.message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::ErrorCode;

    #[test]
    fn check_changed_detects_new_cycle_and_enforces_f02() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
        std::fs::create_dir_all(dir.path().join("src/lib")).unwrap();
        std::fs::write(
            dir.path().join("src/app/one.ts"),
            "import { two } from '../lib/two';\nexport const one = two;\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("src/lib/two.ts"), "export const two = 2;\n").unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            "[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 0\n",
        )
        .unwrap();

        // Warm cache via first incremental check (cold fallback).
        let clean = run_check_changed(dir.path(), None, &["src/lib/two.ts".into()], false).unwrap();
        assert!(clean.len() <= tools::MAX_RESPONSE_BYTES);
        let clean_v: Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(clean_v["status"], "pass");

        // Introduce cycle and re-check incrementally.
        std::fs::write(
            dir.path().join("src/lib/two.ts"),
            "import { one } from '../app/one';\nexport const two = one;\n",
        )
        .unwrap();
        let cyclic =
            run_check_changed(dir.path(), None, &["src/lib/two.ts".into()], false).unwrap();
        assert!(cyclic.len() <= tools::MAX_RESPONSE_BYTES);
        let v: Value = serde_json::from_str(&cyclic).unwrap();
        assert_eq!(v["status"], "fail");
        assert_eq!(v["scope"], "incremental_imports_only");
        assert_eq!(v["semantic_status"], "skipped_fast_hook");
        assert!(v["counts"]["new"].as_u64().unwrap() >= 1);

        // F02: path outside server root is rejected with INVALID_PARAMS.
        let err = run_check_changed(dir.path(), None, &["../escape.ts".into()], false).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }
}

#[cfg(test)]
mod goal_gate_tests {
    use super::*;
    use crate::mcp::profile::McpProfile;
    use crate::mcp::server::SveloTools;
    use rmcp::handler::server::wrapper::Parameters;
    use rmcp::model::ListToolsResult;

    fn goal_mcp_fixture(goals_toml: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
        std::fs::create_dir_all(dir.path().join("src/lib")).unwrap();
        std::fs::write(
            dir.path().join("src/app/a.ts"),
            "import { b } from '../lib/b';\nexport const a = () => b();\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/lib/b.ts"),
            "import { a } from '../app/a';\nexport const b = () => a();\n",
        )
        .unwrap();
        let config = format!(
            "derive_layers = false\n\
             [project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n\
             [modules]\ndepth = 0\n\
             [rules]\ndeny_cycles = \"off\"\nmax_scc_size = 100\n\
             [[dependency_rules]]\nname = \"app-to-lib\"\nfrom = [\"app/**\"]\nto = [\"lib/**\"]\nseverity = \"warning\"\n\
             {goals_toml}"
        );
        std::fs::write(dir.path().join("svelo.toml"), config).unwrap();
        svelo_engine::load_config(None, dir.path()).expect("fixture svelo.toml must parse");
        dir
    }

    async fn call_check(
        handler: &SveloTools,
        fail_on_goal_findings: Option<bool>,
        use_baseline: Option<bool>,
    ) -> Value {
        let reply = handler
            .check(Parameters(CheckParams {
                use_baseline,
                fail_on_goal_findings,
                ..Default::default()
            }))
            .await
            .unwrap();
        assert!(
            reply.len() <= tools::MAX_RESPONSE_BYTES,
            "MCP check exceeded 4 KiB: {} bytes",
            reply.len()
        );
        serde_json::from_str(&reply).unwrap()
    }

    #[tokio::test]
    async fn mcp_check_fail_on_goal_findings_true_vs_false_and_baseline() {
        let dir = goal_mcp_fixture(
            "[[architecture.goals]]\n\
             name = \"Low Coupling\"\n\
             attribute = \"maintainability\"\n\
             [architecture.goals.thresholds]\n\
             max_tangledness = 0.2\n",
        );
        let handler = SveloTools::new(dir.path().to_path_buf());

        for flag in [None, Some(false)] {
            let doc = call_check(&handler, flag, None).await;
            assert_eq!(doc["status"], "pass", "flag={flag:?}: {doc}");
            assert!(doc["counts"].get("quality_goal").is_none(), "{doc}");
        }

        let doc = call_check(&handler, Some(true), None).await;
        assert_eq!(doc["status"], "fail", "{doc}");
        assert!(
            doc["counts"]["quality_goal"].as_u64().unwrap_or(0) >= 2,
            "{doc}"
        );
        let ids: Vec<String> = doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "quality_goal")
            .map(|f| f["id"].as_str().unwrap().to_string())
            .collect();
        assert!(ids.iter().any(|id| id == "goal:low-coupling:tangledness"));

        std::fs::create_dir_all(dir.path().join(".svelo")).unwrap();
        std::fs::write(
            dir.path().join(".svelo/baseline.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "hashes": [],
                "quality_goals": ids,
            }))
            .unwrap(),
        )
        .unwrap();
        let baselined = call_check(&handler, Some(true), Some(true)).await;
        assert_eq!(baselined["status"], "pass", "{baselined}");
    }

    #[tokio::test]
    async fn mcp_check_enforces_4kib_budget_with_many_goal_findings() {
        let mut goals = String::new();
        for i in 0..40 {
            goals.push_str(&format!(
                "[[architecture.goals]]\n\
                 name = \"Maintainability Goal Number {i:02} With Detailed Description\"\n\
                 attribute = \"maintainability\"\n\
                 [architecture.goals.thresholds]\n\
                 max_tangledness = 0.2\n"
            ));
        }
        let dir = goal_mcp_fixture(&goals);
        for profile in [McpProfile::Full, McpProfile::Compact] {
            let handler = SveloTools::with_profile(dir.path().to_path_buf(), profile);
            let reply = handler
                .check(Parameters(CheckParams {
                    fail_on_goal_findings: Some(true),
                    ..Default::default()
                }))
                .await
                .unwrap();
            assert!(
                reply.len() <= tools::MAX_RESPONSE_BYTES,
                "{profile:?} exceeded 4 KiB: {} bytes",
                reply.len()
            );
            let doc: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(doc["status"], "fail", "{profile:?}: {doc}");
            assert_eq!(doc["truncated"], true, "{profile:?}: {doc}");
            assert!(
                doc["counts"]["quality_goal"].as_u64().unwrap_or(0) >= 40,
                "{profile:?}: {doc}"
            );
        }
    }

    #[test]
    fn mcp_check_compact_schema_exposes_flag_within_budget() {
        let compact_list = ListToolsResult::with_all_items(SveloTools::compact_router().list_all());
        let compact_bytes = serde_json::to_vec(&compact_list).unwrap().len();
        assert!(
            compact_bytes <= 10 * 1024,
            "compact schema payload exceeded 10 KiB: {compact_bytes} bytes"
        );
        for (label, tools_list) in [
            ("compact", compact_list.tools),
            ("full", SveloTools::full_router().list_all()),
        ] {
            let check_tool = tools_list
                .iter()
                .find(|t| t.name == "check")
                .unwrap_or_else(|| panic!("{label} router missing `check`"));
            let schema = serde_json::to_value(&check_tool.input_schema).unwrap();
            assert!(
                schema["properties"].get("fail_on_goal_findings").is_some(),
                "{label} check schema missing `fail_on_goal_findings`: {schema}"
            );
        }
    }

    #[tokio::test]
    async fn mcp_check_adversarial_goal_names_stay_sanitized_and_bounded() {
        let mut goals = String::new();
        for i in 0..25 {
            goals.push_str(&format!(
                "[[architecture.goals]]\n\
                 name = \"Evil{i:02}\\nGoal\\r\\u2028\\u2029\\u001b[31m:\\\"inject\\\"\"\n\
                 attribute = \"maintainability\"\n\
                 [architecture.goals.thresholds]\n\
                 max_tangledness = 0.2\n"
            ));
        }
        let dir = goal_mcp_fixture(&goals);
        let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);
        let reply = handler
            .check(Parameters(CheckParams {
                fail_on_goal_findings: Some(true),
                ..Default::default()
            }))
            .await
            .unwrap();
        assert!(reply.len() <= tools::MAX_RESPONSE_BYTES);
        let doc: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(doc["status"], "fail");
        for finding in doc["findings"].as_array().unwrap() {
            for s in [finding["id"].as_str(), finding["message"].as_str()]
                .into_iter()
                .flatten()
            {
                assert!(
                    !s.contains('\n')
                        && !s.contains('\r')
                        && !s.contains('\u{2028}')
                        && !s.contains('\u{2029}')
                        && !s.contains('\x1b'),
                    "unsanitized control/separator in {s:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn mcp_check_rejects_changed_with_fail_on_goal_findings() {
        let dir = goal_mcp_fixture(
            "[[architecture.goals]]\n\
             name = \"Low Coupling\"\n\
             attribute = \"maintainability\"\n\
             [architecture.goals.thresholds]\n\
             max_tangledness = 0.2\n",
        );
        let handler = SveloTools::new(dir.path().to_path_buf());

        let err = handler
            .check(Parameters(CheckParams {
                changed: Some(vec!["src/app/a.ts".into()]),
                fail_on_goal_findings: Some(true),
                ..Default::default()
            }))
            .await
            .expect_err("changed + fail_on_goal_findings: true must fail closed");
        assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("changed") && err.message.contains("fail_on_goal_findings"),
            "error message must name conflicting params: {}",
            err.message
        );

        for flag in [None, Some(false)] {
            let reply = handler
                .check(Parameters(CheckParams {
                    changed: Some(vec!["src/app/a.ts".into()]),
                    fail_on_goal_findings: flag,
                    ..Default::default()
                }))
                .await
                .unwrap_or_else(|e| panic!("changed with flag={flag:?} must succeed: {e:?}"));
            assert!(reply.len() <= tools::MAX_RESPONSE_BYTES);
            let doc: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(doc["status"], "pass", "flag={flag:?}: {doc}");
        }
    }
}
