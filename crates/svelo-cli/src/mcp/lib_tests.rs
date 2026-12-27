//! Unit and contract tests extracted from `mcp.rs`.

#[cfg(test)]
mod split_contract_tests {
    use std::path::Path;

    use crate::mcp::profile::COMPACT_TOOL_NAMES;
    use crate::mcp::server::SveloTools;

    #[test]
    fn lib_rs_is_split_under_500_lines_with_extracted_modules() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mcp_dir = src_dir.join("mcp");
        let lib_rs = std::fs::read_to_string(src_dir.join("mcp.rs")).expect("read mcp.rs");
        let line_count = lib_rs.lines().count();
        assert!(
            line_count < 500,
            "crates/svelo-cli/src/mcp.rs has {line_count} lines; must be < 500 after hotspot split"
        );
        for module_file in [
            "base_params.rs",
            "base_tools.rs",
            "db_router.rs",
            "lib_tests.rs",
        ] {
            assert!(
                mcp_dir.join(module_file).is_file(),
                "expected extracted module crates/svelo-cli/src/mcp/{module_file}"
            );
        }
        for required_decl in [
            "mod base_params;",
            "pub use base_params::*;",
            "mod base_tools;",
            "mod db_router;",
            "mod lib_tests;",
        ] {
            assert!(
                lib_rs.contains(required_decl),
                "mcp.rs must declare `{required_decl}`"
            );
        }
        assert!(
            !lib_rs.contains("#[tool_router"),
            "tool_router blocks must be extracted out of mcp.rs"
        );
        assert!(
            !lib_rs.contains("pub struct ScanParams"),
            "parameter structs must be extracted out of mcp.rs into base_params.rs"
        );
    }

    #[test]
    fn extracted_routers_preserve_full_and_compact_tool_surfaces() {
        let full = SveloTools::full_router().list_all();
        let full_names: Vec<&str> = full.iter().map(|tool| tool.name.as_ref()).collect();
        let expected_full = if cfg!(feature = "db") { 65 } else { 64 };
        assert_eq!(full.len(), expected_full, "full tools: {full_names:?}");
        for expected in [
            "scan",
            "cycles_list",
            "cycle_get",
            "check",
            "metrics",
            "module_neighborhood",
            "edge_evidence",
            "suggest_cuts",
            "baseline_diff",
            "config_view",
            "graph_expand",
            "dsm",
            "simulate",
            "trend",
            "staged_architecture_diff",
            "development_guide",
            "architecture_atlas",
            "architecture_world",
            "hotspots",
            "co_change",
            "ownership",
            "performance",
            "service_topology",
            "change_context",
            "preflight",
            "compare",
            "architecture_context",
            "architecture_document",
            "review_context",
            "architecture_patterns",
            "security_findings",
            "quality_findings",
            "workspace_context",
            "quality_metrics",
            "package_cohesion",
            "quality_history",
            "architecture_findings",
            "architecture_finding",
            "test_impact",
            "mutation_findings",
            "duplication_findings",
            "api_contracts",
            "test_coverage",
            "semantic_model",
        ] {
            assert!(
                full_names.contains(&expected),
                "full_router missing extracted tool `{expected}`"
            );
        }
        assert_eq!(full_names.contains(&"graph_query"), cfg!(feature = "db"));

        let compact = SveloTools::compact_router().list_all();
        let compact_names: Vec<&str> = compact.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(
            compact.len(),
            COMPACT_TOOL_NAMES.len(),
            "compact tools: {compact_names:?}"
        );
        for expected in COMPACT_TOOL_NAMES {
            assert!(
                compact_names.contains(expected),
                "compact_router missing `{expected}`"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use rmcp::ErrorData;
    use rmcp::handler::server::wrapper::Parameters;
    use serde_json::{Value, json};
    use svelo_engine::Level;
    use svelo_engine::core::{Finding, FindingKind, Graph, NodeKind, Report, Severity};

    use crate::mcp::base_params::*;
    use crate::mcp::base_tools::{cycle_summary, inside_module, scan_counts};
    use crate::mcp::engineering_tools::{EngineeringParams, TestImpactParams};
    use crate::mcp::incremental_tools::CheckParams;
    use crate::mcp::inspect_tools::service_topology_value;
    use crate::mcp::profile::McpProfile;
    use crate::mcp::quality_tools::QualityFindingsParams;
    use crate::mcp::server::{DEFAULT_LIMIT, SveloTools, parse_level};
    use crate::mcp::test_coverage_tools::TestCoverageParams;
    use crate::mcp::tools;
    use crate::mcp::workspace_tools::WorkspaceContextParams;
    use rmcp::model::ErrorCode;
    use svelo_engine::core::CanonicalPath;
    use svelo_engine::load_config;
    use tempfile::tempdir;

    /// Write the minimal two-module TS cycle (`app/one.ts` ↔ `lib/two.ts`,
    /// the F02 regression project in the style of `fixtures/ts-cyclic`).
    fn write_cyclic_project(dir: &Path) {
        std::fs::create_dir_all(dir.join("src/app")).expect("mkdir app");
        std::fs::create_dir_all(dir.join("src/lib")).expect("mkdir lib");
        std::fs::write(
            dir.join("src/app/one.ts"),
            "import { two } from \"../lib/two\";\nexport const one = (n: number): string => two(n + 1);\n",
        )
        .expect("write one.ts");
        std::fs::write(
            dir.join("src/lib/two.ts"),
            "import { one } from \"../app/one\";\nexport const two = (n: number): string => one(n);\n",
        )
        .expect("write two.ts");
    }

    /// Clients put the server instructions into every agent's system prompt,
    /// so agents learn the workflow before their first grep. Every tool named
    /// there must exist in the active profile, or the instructions send agents
    /// to a dead end.
    #[test]
    fn server_instructions_name_the_workflow_and_only_existing_tools() {
        use rmcp::ServerHandler;
        for (profile, required) in [
            (
                McpProfile::Full,
                vec![
                    "change_context",
                    "architecture_context",
                    "validate_plan",
                    "check",
                    "compare",
                ],
            ),
            (
                McpProfile::Compact,
                vec![
                    "change_context",
                    "inspect",
                    "validate_plan",
                    "check",
                    "compare",
                ],
            ),
        ] {
            let handler = SveloTools::with_profile(PathBuf::from("."), profile);
            let text = handler.get_info().instructions.expect("instructions set");
            let named: Vec<&str> = text
                .split('`')
                .skip(1)
                .step_by(2)
                .map(|span| span.split('(').next().unwrap_or(span))
                .collect();
            for tool in required {
                assert!(
                    named.contains(&tool),
                    "{profile:?} instructions miss `{tool}`"
                );
            }
            for tool in named {
                assert!(
                    handler.get_tool(tool).is_some(),
                    "{profile:?}: unknown tool `{tool}`"
                );
            }
        }
    }

    #[tokio::test]
    async fn cycles_list_zero_results_include_semantic_coverage() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("main.ts"), "export const answer = 42;\n").unwrap();
        let handler = SveloTools::new(dir.path().into());
        let answer = handler
            .cycles_list(Parameters(CyclesListParams::default()))
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(value["total"], 0);
        assert_eq!(value["semantic"]["status"], "unavailable");
        assert_eq!(value["semantic"]["absence_of_cycles_proven"], false);
        assert!(answer.len() <= tools::MAX_RESPONSE_BYTES);
    }

    /// `base/root` (the server root) and `base/outside` (a sibling project)
    /// inside one temp base directory; the caller keeps `base` alive.
    fn root_and_sibling() -> (PathBuf, PathBuf, tempfile::TempDir) {
        let base = tempdir().expect("temp base");
        let root = base.path().join("root");
        let outside = base.path().join("outside");
        write_cyclic_project(&root);
        write_cyclic_project(&outside);
        (root, outside, base)
    }

    const REVIEW_TOOLS: [&str; 8] = [
        "hotspots",
        "co_change",
        "ownership",
        "performance",
        "service_topology",
        "compare",
        "architecture_context",
        "architecture_document",
    ];

    #[tokio::test]
    async fn arc42_document_pages_are_lossless_bounded_and_read_only() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        let handler = SveloTools::new(dir.path().into());
        let mut offset = 0;
        let mut text = String::new();
        loop {
            let page = review_tool(
                &handler,
                "architecture_document",
                json!({"template":"arc42","chapter":5,"offset":offset,"limit":80}),
            )
            .await
            .unwrap();
            assert_eq!(page["template"], "arc42");
            assert!(page.to_string().len() <= tools::MAX_RESPONSE_BYTES);
            text.push_str(page["markdown"].as_str().unwrap());
            match page["next_offset"].as_u64() {
                Some(next) => {
                    assert!(next > offset);
                    offset = next;
                }
                None => break,
            }
        }
        assert!(text.contains("## 5. Building Block View"));
        assert!(text.contains("```mermaid"));
        assert!(!text.contains("## 6."));
        assert!(!dir.path().join("arc42.md").exists());
        for params in [
            json!({"template":"unknown"}),
            json!({"template":"arc42","chapter":13}),
            json!({"template":"arc42","limit":0}),
            json!({"chapter":5}),
        ] {
            assert!(
                review_tool(&handler, "architecture_document", params)
                    .await
                    .is_err()
            );
        }
    }

    /// ADR 0013: arc42 as AsciiDoc and the Structurizr workspace, paged as arc42.
    #[tokio::test]
    async fn architecture_document_exports_asciidoc_and_structurizr() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        let handler = SveloTools::new(dir.path().into());
        let adoc = review_tool(
            &handler,
            "architecture_document",
            json!({"template":"arc42","chapter":5,"format":"asciidoc","limit":2000}),
        )
        .await
        .unwrap();
        let text = adoc["asciidoc"].as_str().unwrap();
        assert!(text.starts_with("= arc42"), "{text}");
        assert!(text.contains("== 5. Building Block View"), "{text}");
        let catalogue = review_tool(
            &handler,
            "architecture_document",
            json!({"template":"arc42","chapter":5,"format":"catalogue","limit":2000}),
        )
        .await
        .unwrap();
        assert_eq!(catalogue["next_offset"], Value::Null, "{catalogue}");
        let diagrams: Value =
            serde_json::from_str(catalogue["catalogue"].as_str().unwrap()).unwrap();
        assert_eq!(diagrams[0]["id"], "building-blocks", "{diagrams}");
        assert_eq!(diagrams[0]["in_text"], true);
        let dsl = review_tool(
            &handler,
            "architecture_document",
            json!({"template":"structurizr","limit":2000}),
        )
        .await
        .unwrap();
        assert_eq!(dsl["template"], "structurizr");
        assert!(
            dsl["dsl"].as_str().unwrap().starts_with("workspace "),
            "{dsl}"
        );
        for params in [
            json!({"template":"arc42","format":"docx"}),
            json!({"template":"structurizr","chapter":5}),
            json!({"template":"arc42","service":"api"}),
            json!({"template":"structurizr","service":"nope"}),
        ] {
            assert!(
                review_tool(&handler, "architecture_document", params)
                    .await
                    .is_err()
            );
        }
    }

    /// Exercise the real handlers with deserialized wire parameters and JSON replies.
    async fn review_tool(
        handler: &SveloTools,
        name: &str,
        arguments: Value,
    ) -> Result<Value, ErrorData> {
        let answer = match name {
            "hotspots" => {
                handler
                    .hotspots(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            "co_change" => {
                handler
                    .co_change(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            "ownership" => {
                handler
                    .ownership(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            "performance" => {
                handler
                    .performance(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            "service_topology" => {
                handler
                    .service_topology(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            "compare" => {
                handler
                    .compare(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            "architecture_context" => {
                handler
                    .architecture_context(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            "architecture_document" => {
                handler
                    .architecture_document(Parameters(serde_json::from_value(arguments).unwrap()))
                    .await
            }
            _ => panic!("unknown test tool {name}"),
        }?;
        Ok(serde_json::from_str(&answer).expect("tool result must be JSON"))
    }

    fn review_config(root: &Path, extra: &str) {
        std::fs::write(root.join("svelo.toml"), format!(
            "derive_layers = false\n[project]\nsource_roots = ['src']\nlanguages = ['ts']\nexclude = []\n[modules]\ndepth = 1\n[rules]\ndeny_cycles = 'module'\nmax_scc_size = 100\n{extra}"
        )).unwrap();
        svelo_engine::load_config(None, root)
            .expect("review_config fixture must be valid svelo.toml");
    }

    fn git(root: &Path, arguments: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "-c",
                "user.name=MCP Test",
                "-c",
                "user.email=mcp@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(arguments)
            .output()
            .expect("git executable");
        assert!(
            output.status.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    #[tokio::test]
    async fn hotspots_returns_explained_scores_and_unknown_git_not_measured_zero() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        review_config(dir.path(), "");
        let handler = SveloTools::new(dir.path().into());
        let value = review_tool(&handler, "hotspots", json!({"level":"file", "top":1}))
            .await
            .unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["score_version"], "review-priority/v1");
        assert_eq!(value["total"], 2);
        assert_eq!(value["truncated"], true);
        assert_eq!(value["summary"]["largest_scc"], 2);
        assert_eq!(value["summary"]["ccd"], 4);
        assert_eq!(value["summary"]["acd"], 2.0);
        assert_eq!(value["git"]["status"], "unavailable");
        let row = &value["nodes"][0];
        assert_eq!(row["name"], "app/one.ts");
        assert_eq!(row["rank"], 1);
        assert_eq!(row["scc_size"], 2);
        assert_eq!(row["fan_in"], 1);
        assert_eq!(row["fan_out"], 1);
        assert_eq!(
            row["components"],
            json!({"cycle":32,"coupling":4,"impact":1,"churn":0})
        );
        assert_eq!(row["score"], 37);
        assert_eq!(row["priority"], "medium");
        assert!(row["changes"].is_null());
        assert!(!row["reasons"].as_array().unwrap().is_empty());
        assert!(!value["limitations"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn co_change_returns_real_commit_support_and_ratios() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        review_config(dir.path(), "");
        git(dir.path(), &["init", "--quiet", "--template="]);
        for change in 0..3 {
            for name in ["a", "b"] {
                std::fs::write(
                    dir.path().join(format!("src/{name}.ts")),
                    format!("export const {name} = {change};\n"),
                )
                .unwrap();
            }
            git(dir.path(), &["add", "src", "svelo.toml"]);
            git(
                dir.path(),
                &["commit", "--quiet", "-m", &format!("Change {change}")],
            );
        }
        let handler = SveloTools::new(dir.path().into());
        let value = review_tool(
            &handler,
            "co_change",
            json!({"since":"180.days", "min_shared":3, "min_ratio":1.0}),
        )
        .await
        .unwrap();
        assert_eq!(value["git"]["status"], "available");
        assert_eq!(value["considered_commits"], 3);
        assert_eq!(value["total_candidates"], 1);
        assert_eq!(value["results_truncated"], false);
        assert_eq!(value["pairs"].as_array().unwrap().len(), 1);
        let pair = &value["pairs"][0];
        assert_eq!(pair["left"]["path"], "src/a.ts");
        assert_eq!(pair["right"]["path"], "src/b.ts");
        assert_eq!(pair["shared_commits"], 3);
        assert_eq!(pair["left_to_right"], 1.0);
        assert_eq!(pair["right_to_left"], 1.0);
        assert_eq!(pair["jaccard"], 1.0);
        for commit in pair["evidence_commits"].as_array().unwrap() {
            assert_eq!(
                git(dir.path(), &["cat-file", "-t", commit.as_str().unwrap()]).trim(),
                "commit"
            );
        }
        assert_eq!(pair["evidence_commits"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn ownership_returns_owner_direction_and_source_backed_rule_finding() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        review_config(
            dir.path(),
            "[[ownership_rules]]\nfrom='@team/app'\nto='@team/lib'\nseverity='warning'\nmessage='Use the public contract'\n",
        );
        std::fs::write(
            dir.path().join("CODEOWNERS"),
            "/src/app/ @team/app\n/src/lib/ @team/lib\n",
        )
        .unwrap();
        let handler = SveloTools::new(dir.path().into());
        let value = review_tool(&handler, "ownership", json!({})).await.unwrap();
        assert_eq!(value["status"], "available");
        assert_eq!(value["complete"], true);
        assert_eq!(value["codeowners_path"], "CODEOWNERS");
        assert_eq!(value["owned_files"], 2);
        assert_eq!(value["unowned_files"], 0);
        assert_eq!(value["cross_owner_dependencies"], 2);
        let finding = &value["findings"][0];
        assert_eq!(value["findings"].as_array().unwrap().len(), 1);
        assert_eq!(finding["kind"], "ownership_rule");
        assert_eq!(finding["severity"], "warning");
        assert_eq!(finding["nodes"], json!(["app/one.ts", "lib/two.ts"]));
        assert_eq!(finding["message"], "Use the public contract");
        assert_eq!(finding["evidence"][0]["line"], 1);
        assert!(
            finding["evidence"][0]["raw"]
                .as_str()
                .unwrap()
                .contains("../lib/two")
        );
    }

    #[tokio::test]
    async fn performance_returns_entry_closure_cycles_and_source_import_evidence() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        review_config(dir.path(), "[review]\nentry_points=['main.ts']\n");
        std::fs::write(dir.path().join("src/main.ts"), "import './app/one';\n").unwrap();
        std::fs::write(dir.path().join("src/app/one.ts"), "import { two } from '../lib/two';\nimport * as tf from '@tensorflow/tfjs';\nexport const one = () => two(1);\n").unwrap();
        let handler = SveloTools::new(dir.path().into());
        let value = review_tool(&handler, "performance", json!({}))
            .await
            .unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["entries"].as_array().unwrap().len(), 1);
        assert_eq!(value["entries"][0]["name"], "main.ts");
        assert_eq!(value["entries"][0]["reachable_files"], 3);
        assert_eq!(value["entries"][0]["cyclic_components"], 1);
        assert_eq!(value["cyclic_groups"].as_array().unwrap().len(), 1);
        assert_eq!(value["cyclic_groups"][0]["source_files"], 2);
        let finding = value["source_findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|finding| finding["kind"] == "heavy_import")
            .unwrap();
        assert_eq!(finding["file"], "src/app/one.ts");
        assert_eq!(finding["line"], 2);
        assert_eq!(finding["library"], "@tensorflow/tfjs");
        assert!(
            finding["raw"]
                .as_str()
                .unwrap()
                .contains("@tensorflow/tfjs")
        );
        assert!(
            value["abstractions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|metric| metric["abstractness"].is_null() && metric["distance"].is_null())
        );
        assert!(!value["limitations"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn target_model_context_reports_exact_coverage_with_bounded_details() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        let mut model = String::from(
            "[architecture.model]\nname='Boundaries'\n[[architecture.model.components]]\nname='Application'\ninclude=['app/**']\n[[architecture.model.components]]\nname='Library'\ninclude=['lib/**']\n[[architecture.model.allowed_dependencies]]\nfrom='Application'\nto='Library'\n",
        );
        for i in 0..100 {
            model.push_str(&format!(
                "[[architecture.model.components]]\nname='Empty {i}'\ninclude=['none{i}/**']\n"
            ));
        }
        review_config(dir.path(), &model);
        let handler = SveloTools::new(dir.path().into());
        let value = review_tool(&handler, "architecture_context", json!({}))
            .await
            .unwrap();
        let target = &value["observed"]["target_model"];
        assert_eq!(target["source_nodes"], 2);
        assert_eq!(target["mapped_nodes"], 2);
        assert_eq!(target["violating_dependencies"], 1);
        assert_eq!(
            target["status"], "partial",
            "declared empty components are visible coverage gaps"
        );
        assert_eq!(value["truncated"], true);
        assert!(
            serde_json::to_vec(&value).unwrap().len() <= 4096,
            "nested model must respect MCP response budget"
        );
        assert!(
            value["omitted_arrays"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["total"] == 102)
        );
    }

    #[tokio::test]
    async fn goal_assessments_keep_every_goal_status_within_the_response_budget() {
        let dir = tempdir().unwrap();
        // Twelve independent two-module cycles: more goal findings than fit.
        for i in 0..12 {
            for (from, to) in [("a", "b"), ("b", "a")] {
                let path = dir.path().join(format!("src/m{i}{from}/x.ts"));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(
                    path,
                    format!("import {{ x }} from '../m{i}{to}/x';\nexport const y = x;\n"),
                )
                .unwrap();
            }
        }
        review_config(
            dir.path(),
            "[[architecture.goals]]\nname='Changeable'\nattribute='maintainability'\n[[architecture.goals]]\nname='Safe'\nattribute='security'\n[[architecture.goals]]\nname='Fast delivery'\n",
        );
        let handler = SveloTools::new(dir.path().into());
        let value = review_tool(&handler, "architecture_context", json!({}))
            .await
            .unwrap();
        assert!(serde_json::to_vec(&value).unwrap().len() <= tools::MAX_RESPONSE_BYTES);
        let goals = value["goal_assessment"].as_array().unwrap();
        let statuses: Vec<_> = goals.iter().map(|g| g["status"].clone()).collect();
        assert_eq!(
            statuses,
            [
                json!("findings"),
                json!("no_evidence"),
                json!("unclassified")
            ]
        );
        assert_eq!(value["truncated"], true);
        let omitted = value["omitted_arrays"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == "/goal_assessment/0/findings")
            .expect("shortened goal findings are counted");
        assert!(omitted["total"].as_u64().unwrap() >= 12);
        assert_eq!(
            omitted["returned"].as_u64().unwrap() as usize,
            goals[0]["findings"].as_array().unwrap().len()
        );
        assert!(value["questions"].as_array().unwrap().contains(&json!(
            "Which ISO 25010 characteristic does \"Fast delivery\" address?"
        )));
    }

    #[tokio::test]
    async fn goal_assessments_are_never_cut_to_a_prefix_of_the_goals() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        // A long scope makes goal_assessment the largest list of the context.
        let long = format!("app/{}/**", "x".repeat(900));
        review_config(
            dir.path(),
            &format!(
                "[[architecture.goals]]\nname='Changeable checkout'\npriority='first'\nattribute='maintainability'\nscope=['app', 'app/**', '{long}']\nscenario='A pricing change ships within one day'\n[[architecture.goals]]\nname='Safe dependencies'\nattribute='security'\n[[architecture.goals]]\nname='Fast delivery'\n"
            ),
        );
        let handler = SveloTools::new(dir.path().into());
        let value = review_tool(&handler, "architecture_context", json!({}))
            .await
            .unwrap();
        assert!(serde_json::to_vec(&value).unwrap().len() <= tools::MAX_RESPONSE_BYTES);
        let goals: Vec<_> = value["goal_assessment"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| (g["goal"].clone(), g["status"].clone()))
            .collect();
        assert_eq!(
            goals,
            [
                (json!("Changeable checkout"), json!("findings")),
                (json!("Safe dependencies"), json!("no_evidence")),
                (json!("Fast delivery"), json!("unclassified"))
            ]
        );
    }

    #[tokio::test]
    async fn architecture_tools_distinguish_declared_intent_from_missing_information() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        review_config(dir.path(), "");
        let handler = SveloTools::new(dir.path().into());
        let absent = review_tool(&handler, "architecture_context", json!({}))
            .await
            .unwrap();
        assert_eq!(absent["schema_version"], 1);
        assert_eq!(absent["intent"]["goals"], json!([]));
        assert_eq!(absent["intent"]["decisions"], json!([]));
        assert_eq!(absent["questions"].as_array().unwrap().len(), 3);
        assert_eq!(absent["observed"]["source_files"], 2);
        assert_eq!(absent["observed"]["summary"]["largest_scc"], 2);
        review_config(
            dir.path(),
            r#"
[[architecture.goals]]
name = "Fast delivery"
priority = "First"
rationale = "Weekly customer releases"
attribute = "maintainability"
[[architecture.constraints]]
name = "Offline operation"
rationale = "Customer environments have no network"
[[architecture.decisions]]
id = "ADR-1"
title = "Deployment model"
status = "Accepted"
chosen_option = "Single process"
alternatives = ["Separate services"]
trade_offs = ["Accept shared deployment"]
links = ["docs/adr/1.md"]
"#,
        );
        let declared = review_tool(&handler, "architecture_context", json!({}))
            .await
            .unwrap();
        assert_eq!(declared["intent"]["goals"][0]["priority"], "First");
        assert_eq!(
            declared["intent"]["constraints"][0]["name"],
            "Offline operation"
        );
        assert_eq!(
            declared["intent"]["decisions"][0]["chosen_option"],
            "Single process"
        );
        assert_eq!(
            declared["intent"]["decisions"][0]["trade_offs"],
            json!(["Accept shared deployment"])
        );
        assert_eq!(declared["questions"], json!([]));
        assert_eq!(declared["goal_assessment"][0]["status"], "findings");
        assert_eq!(declared["goal_assessment"][0]["priority"], "First");
        assert_eq!(
            declared["observed"]["summary"],
            absent["observed"]["summary"]
        );
        let document = review_tool(&handler, "architecture_document", json!({}))
            .await
            .unwrap();
        let again = review_tool(&handler, "architecture_document", json!({}))
            .await
            .unwrap();
        assert_eq!(document, again);
        let markdown = document["markdown"].as_str().unwrap();
        assert!(markdown.contains("Fast delivery"));
        assert!(
            markdown
                .contains("characteristic: maintainability; scope: whole system; status: findings")
        );
        assert!(markdown.contains("Accept shared deployment"));
        assert!(markdown.contains("| ACD | 2.000 |"));
        assert!(markdown.contains("Dependency structure matrix"));
        assert!(
            !dir.path().join("architecture.md").exists(),
            "MCP only returns content"
        );
    }

    #[tokio::test]
    async fn compare_returns_same_ref_then_new_cycle_without_modifying_worktree() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        review_config(dir.path(), "");
        let source = dir.path().join("src/lib/two.ts");
        std::fs::write(&source, "export const two = (n: number) => n;\n").unwrap();
        git(dir.path(), &["init", "--quiet", "--template="]);
        git(dir.path(), &["add", "src", "svelo.toml"]);
        git(dir.path(), &["commit", "--quiet", "-m", "Acyclic base"]);
        let commit = git(dir.path(), &["rev-parse", "HEAD"]);
        let handler = SveloTools::new(dir.path().into());
        let same = review_tool(&handler, "compare", json!({"base":"HEAD"}))
            .await
            .unwrap();
        assert_eq!(same["base_commit"], commit.trim());
        assert_eq!(same["new_findings"], json!([]));
        assert_eq!(same["resolved_findings"], json!([]));
        assert_eq!(same["acd_delta"], 0.0);
        let changed_source =
            "import { one } from '../app/one';\nexport const two = () => one(1);\n";
        std::fs::write(&source, changed_source).unwrap();
        let status = git(
            dir.path(),
            &["status", "--porcelain", "--untracked-files=no"],
        );
        let changed = review_tool(&handler, "compare", json!({"base":"HEAD"}))
            .await
            .unwrap();
        assert_eq!(changed["base_summary"]["status"], "pass");
        assert_eq!(changed["current_summary"]["status"], "fail");
        let cycle = changed["new_findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|finding| finding["kind"] == "cycle")
            .unwrap();
        assert_eq!(cycle["nodes"], json!(["app/one.ts", "lib/two.ts"]));
        assert_eq!(changed["resolved_findings"], json!([]));
        assert_eq!(changed["acd_delta"], 0.5);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), changed_source);
        assert_eq!(git(dir.path(), &["rev-parse", "HEAD"]), commit);
        assert_eq!(
            git(
                dir.path(),
                &["status", "--porcelain", "--untracked-files=no"]
            ),
            status
        );
    }

    #[tokio::test]
    async fn all_new_review_tools_reject_root_escapes_before_analysis() {
        let (root, outside, _base) = root_and_sibling();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut escaped_paths = vec!["../outside".to_string(), outside.display().to_string()];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
            escaped_paths.push("linked".into());
        }
        let handler = SveloTools::new(root);
        for name in REVIEW_TOOLS {
            for path in &escaped_paths {
                let error = review_tool(&handler, name, json!({"path":path,"base":"HEAD"}))
                    .await
                    .expect_err("root escape must fail before scanning");
                assert_eq!(error.code, ErrorCode::INVALID_PARAMS, "{name}: {error}");
                assert!(
                    error.message.contains("outside the server root"),
                    "{name}: {}",
                    error.message
                );
                assert!(
                    !outside.join(".svelo").exists(),
                    "{name} created a cache outside its root"
                );
            }
        }
    }

    #[tokio::test]
    async fn file_denial_checks_collapsed_files_and_can_inspect_the_finding() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("src/app");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("a.ts"), "import './b';").unwrap();
        std::fs::write(path.join("b.ts"), "import './a';").unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            "derive_layers = false\n[modules]\ndepth = 0\n[rules]\ndeny_cycles = 'file'",
        )
        .unwrap();
        let handler = SveloTools::new(dir.path().into());
        let result = handler
            .check(Parameters(CheckParams::default()))
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["status"], "fail");
        assert_eq!(value["summary"]["edges"], 0);
        let detail = handler
            .cycle_get(Parameters(CycleGetParams {
                path: None,
                cycle_id: Some("file-scc-1".into()),
                level: None,
            }))
            .await
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["edges"].as_array().unwrap().len(), 2);
    }

    /// Same gate as `svelo check`: a breached `[review]` KPI gate fails
    /// even when the cycle itself is tolerated.
    #[tokio::test]
    async fn check_applies_the_review_kpi_gates_like_the_cli() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.ts"), "import './b';\n").unwrap();
        std::fs::write(dir.path().join("src/b.ts"), "import './a';\n").unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            "[rules]\ndeny_cycles = 'off'\nmax_scc_size = 100\n[review]\nmax_tangledness = 0.0\n",
        )
        .unwrap();
        let handler = SveloTools::new(dir.path().into());
        let value: Value = serde_json::from_str(
            &handler
                .check(Parameters(CheckParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value["status"], "fail", "{value}");
        assert!(
            value["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["id"] == "metric-max-tangledness"),
            "{value}"
        );
    }

    /// `cycles_list{level:"file"}` ids are file-level ids: `cycle_get` and
    /// `suggest_cuts` must look them up at the level they came from.
    #[tokio::test]
    async fn cycle_get_and_suggest_cuts_follow_the_requested_level() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        std::fs::create_dir_all(dir.path().join("src/core")).unwrap();
        std::fs::write(dir.path().join("src/core/x.ts"), "import './y';\n").unwrap();
        std::fs::write(dir.path().join("src/core/y.ts"), "import './x';\n").unwrap();
        let handler = SveloTools::new(dir.path().into());
        let list: Value = serde_json::from_str(
            &handler
                .cycles_list(Parameters(CyclesListParams {
                    level: Some("file".into()),
                    ..Default::default()
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        // Every listed id resolves at its level, including the `module-`
        // gate ids the file-level report carries next to its `scc-N`.
        for cycle in list["cycles"].as_array().unwrap() {
            let detail: Value = serde_json::from_str(
                &handler
                    .cycle_get(Parameters(CycleGetParams {
                        path: None,
                        cycle_id: Some(cycle["id"].as_str().unwrap().into()),
                        level: Some("file".into()),
                    }))
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(detail["nodes"], cycle["sample_nodes"], "{detail}");
        }
        let id = list["cycles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| {
                c["id"].as_str().unwrap().starts_with("scc-")
                    && c["sample_nodes"].to_string().contains("x.ts")
            })
            .unwrap_or_else(|| panic!("file cycle x <-> y: {list}"))["id"]
            .as_str()
            .unwrap()
            .to_string();
        let cuts: Value = serde_json::from_str(
            &handler
                .suggest_cuts(Parameters(SuggestCutsParams {
                    path: None,
                    cycle_id: Some(id),
                    level: Some("file".into()),
                    max: None,
                    plans: Some(true),
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(cuts["cuts"].to_string().contains("x.ts"), "{cuts}");
        // x ⇄ y: one cut of either direction removes the cycle.
        let plan = &cuts["plans"]["plans"][0];
        assert_eq!(plan["complete"], true, "{cuts}");
        assert_eq!(plan["ops"].as_array().map(Vec::len), Some(1), "{cuts}");
    }

    /// A missing `node` is a parameter error before any scan: even an
    /// unreadable config is not touched.
    #[tokio::test]
    async fn graph_expand_validates_node_before_scanning() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("svelo.toml"), "not = [valid").unwrap();
        let handler = SveloTools::new(dir.path().into());
        let error = handler
            .graph_expand(Parameters(GraphExpandParams::default()))
            .await
            .expect_err("node is required");
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS, "{}", error.message);
        assert!(error.message.contains("`node`"), "{}", error.message);
    }

    /// Same gate as `svelo check` (ADR 0016): a denied licence in a
    /// lockfile fails the MCP check too.
    #[tokio::test]
    async fn check_applies_the_licence_policy_like_the_cli() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(
            dir.path().join("package-lock.json"),
            r#"{"packages":{"":{},"node_modules/gpl-thing":{"version":"2.0.0","license":"GPL-3.0-only"}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            "[licenses]\ndeny = ['GPL-3.0-only']\n",
        )
        .unwrap();
        let handler = SveloTools::new(dir.path().into());
        let value: Value = serde_json::from_str(
            &handler
                .check(Parameters(CheckParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value["status"], "fail", "{value}");
        assert_eq!(value["counts"]["license"], 1, "{value}");
    }

    /// Nothing analysed is no evidence of a clean architecture.
    #[tokio::test]
    async fn check_refuses_a_directory_without_sources() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "no code here\n").unwrap();
        let handler = SveloTools::new(dir.path().into());
        let error = handler
            .check(Parameters(CheckParams::default()))
            .await
            .expect_err("an empty analysis must not pass");
        assert!(
            error.message.contains("no source files found"),
            "{}",
            error.message
        );
    }

    #[test]
    fn mcp_agrees_with_shared_cli_run_on_derived_and_declared_views() {
        let dir = tempdir().unwrap();
        for i in 0..10 {
            let path = dir.path().join(format!("src/g{i:02}/nested"));
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("a.ts"), "import './b';").unwrap();
            std::fs::write(path.join("b.ts"), "import './a';").unwrap();
        }
        let handler = SveloTools::new(dir.path().into());
        for config in ["", "[modules]\ndepth = 3"] {
            std::fs::write(dir.path().join("svelo.toml"), config).unwrap();
            for level in [Level::Module, Level::File] {
                let (graph, report) = handler.analyze(None, level).unwrap();
                let root = dir.path().canonical().unwrap();
                let loaded = load_config(None, &root).unwrap();
                let shared = svelo_engine::analyze_run(&root, &loaded, level).unwrap();
                assert_eq!(graph, shared.graph);
                assert_eq!(report, shared.report);
                assert_eq!(handler.analyze(None, level).unwrap(), (graph, report));
            }
        }
    }

    /// F02 regression: a relative `path` override must resolve against the
    /// server root, not the process working directory.
    #[tokio::test]
    async fn scan_resolves_relative_overrides_against_the_server_root_not_the_cwd() {
        let (root, _outside, _base) = root_and_sibling();
        std::fs::create_dir_all(root.join("inner")).expect("mkdir inner");
        write_cyclic_project(&root.join("inner/proj"));
        let tools = SveloTools::new(root);
        let params = ScanParams {
            path: Some("inner/proj".to_string()),
            level: None,
        };
        let answer: Value = serde_json::from_str(
            &tools
                .scan(Parameters(params))
                .await
                .expect("relative path under the root must resolve against the root"),
        )
        .expect("scan answer is JSON");
        assert!(answer["nodes"].as_u64().unwrap() > 0, "{answer}");
    }

    /// F02 regression: an absolute path to a sibling root is rejected,
    /// and the rejected call must not create the analysis cache there.
    #[tokio::test]
    async fn scan_rejects_absolute_sibling_roots_without_touching_them() {
        let (root, outside, _base) = root_and_sibling();
        let tools = SveloTools::new(root);
        let params = ScanParams {
            path: Some(outside.display().to_string()),
            level: None,
        };
        let error = tools
            .scan(Parameters(params))
            .await
            .expect_err("absolute paths escaping the server root must be rejected");
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
        assert!(
            error.message.contains("outside the server root"),
            "{}",
            error.message
        );
        assert!(
            !outside.join(".svelo").exists(),
            "a rejected scan must not create {outside:?}/.svelo"
        );
    }

    /// F02 regression: `../` climbing out of the root and symlink escapes
    /// are rejected (the symlink is passed absolutely, where the old
    /// CWD-relative resolution happily followed it out of the root).
    #[tokio::test]
    async fn scan_rejects_parent_dir_and_symlink_escapes() {
        let (root, outside, _base) = root_and_sibling();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("linked")).expect("symlink");
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&outside, root.join("linked")).expect("symlink");
        let tools = SveloTools::new(root.clone());

        let escaped = tools
            .scan(Parameters(ScanParams {
                path: Some("../outside".to_string()),
                level: None,
            }))
            .await
            .expect_err("`../` out of the server root must be rejected");
        assert_eq!(escaped.code, ErrorCode::INVALID_PARAMS);
        assert!(
            escaped.message.contains("outside the server root"),
            "{}",
            escaped.message
        );

        let via_link = tools
            .scan(Parameters(ScanParams {
                path: Some(root.join("linked").display().to_string()),
                level: None,
            }))
            .await
            .expect_err("a symlink out of the server root must be rejected");
        assert_eq!(via_link.code, ErrorCode::INVALID_PARAMS);
        assert!(
            via_link.message.contains("outside the server root"),
            "{}",
            via_link.message
        );
        assert!(
            !outside.join(".svelo").exists(),
            "a rejected scan must not create {outside:?}/.svelo"
        );
    }

    /// F02 regression: a `[rules].baseline` path that escapes the server
    /// root (here `../outside/baseline.json`) is rejected before it is read.
    #[tokio::test]
    async fn check_rejects_configured_baselines_outside_the_server_root() {
        let (root, outside, _base) = root_and_sibling();
        let accepted: Vec<String> = Vec::new(); // empty: nothing pre-accepted
        let baseline = serde_json::json!({ "schema_version": 1, "hashes": accepted });
        std::fs::write(
            outside.join("baseline.json"),
            serde_json::to_string(&baseline).unwrap(),
        )
        .expect("write outside baseline");
        std::fs::write(
            root.join("svelo.toml"),
            "[rules]\nbaseline = \"../outside/baseline.json\"\n",
        )
        .expect("write config");
        let tools = SveloTools::new(root);
        let error = tools
            .check(Parameters(CheckParams {
                path: None,
                use_baseline: Some(true),
                changed: None,
                fail_on_goal_findings: None,
            }))
            .await
            .expect_err("a baseline outside the server root must be rejected");
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
        assert!(
            error.message.contains("outside the server root"),
            "{}",
            error.message
        );
    }

    /// F02 regression: the `baseline_diff` `file` parameter must not read
    /// absolute or escaping paths.
    #[tokio::test]
    async fn baseline_diff_rejects_escaping_file_parameters() {
        let (root, outside, _base) = root_and_sibling();
        let baseline = serde_json::json!({ "schema_version": 1, "hashes": [] });
        std::fs::write(
            outside.join("baseline.json"),
            serde_json::to_string(&baseline).unwrap(),
        )
        .expect("write outside baseline");
        let tools = SveloTools::new(root);

        let absolute = tools
            .baseline_diff(Parameters(BaselineDiffParams {
                path: None,
                file: Some(outside.join("baseline.json").display().to_string()),
            }))
            .await
            .expect_err("an absolute baseline outside the root must be rejected");
        assert_eq!(absolute.code, ErrorCode::INVALID_PARAMS);
        assert!(
            absolute.message.contains("outside the server root"),
            "{}",
            absolute.message
        );

        let climbing = tools
            .baseline_diff(Parameters(BaselineDiffParams {
                path: None,
                file: Some("../outside/baseline.json".to_string()),
            }))
            .await
            .expect_err("`../` baseline must be rejected");
        assert!(
            climbing.message.contains("outside the server root"),
            "{}",
            climbing.message
        );
    }

    /// F02 guard: everything that legitimately stays inside the root keeps
    /// working — a relative path override, the default in-root baseline and
    /// a `file` override inside the root.
    #[tokio::test]
    async fn internal_paths_keep_working_through_the_policy() {
        let (root, _outside, _base) = root_and_sibling();
        let tools = SveloTools::new(root.clone());

        let answer: Value = serde_json::from_str(
            &tools
                .scan(Parameters(ScanParams::default()))
                .await
                .expect("root scan"),
        )
        .expect("scan answer is JSON");
        assert_eq!(answer["largest_scc"], 2, "{answer}");

        // Default baseline location <root>/.svelo/baseline.json: the
        // cycle first shows up as new, then is accepted once recorded.
        std::fs::create_dir_all(root.join(".svelo")).expect("mkdir .svelo");
        let baseline = root.join(".svelo/baseline.json");
        std::fs::write(&baseline, r#"{"schema_version":1,"hashes":[]}"#).expect("write");
        let diff: Value = serde_json::from_str(
            &tools
                .baseline_diff(Parameters(BaselineDiffParams::default()))
                .await
                .expect("in-root baseline diff"),
        )
        .expect("diff answer is JSON");
        assert_eq!(diff["status"], "found", "{diff}");
        let hash = diff["new_cycles"][0]["hash"].as_str().expect("hash");
        std::fs::write(
            &baseline,
            format!(r#"{{"schema_version":1,"hashes":[{hash:?}]}}"#),
        )
        .expect("write accepted baseline");
        let check: Value = serde_json::from_str(
            &tools
                .check(Parameters(CheckParams {
                    path: None,
                    use_baseline: Some(true),
                    changed: None,
                    fail_on_goal_findings: None,
                }))
                .await
                .expect("in-root baseline check"),
        )
        .expect("check answer is JSON");
        assert_eq!(
            check["status"], "fail",
            "the independent SCC-size gate remains active: {check}"
        );
        assert_eq!(check["counts"]["metric_threshold"], 1);
        assert!(
            check["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["kind"] == "cycle" && f["accepted_by_baseline"] == true)
        );
    }

    /// Registration evidence for the T33 feature gate: in a `db` build the
    /// router holds the fourteen base tools (T27 + the T40 drill-down
    /// trio + the T41 history tool) plus `graph_query`, in a slim build
    /// the tool is absent from the router entirely (not merely failing).
    #[test]
    fn service_topology_tool_is_registered() {
        let tools = SveloTools::full_router().list_all();
        assert!(tools.iter().any(|tool| tool.name == "service_topology"));
    }

    #[test]
    fn semantic_model_tool_is_registered() {
        assert!(
            SveloTools::full_router()
                .list_all()
                .iter()
                .any(|tool| tool.name == "semantic_model")
        );
    }

    #[test]
    fn quality_findings_tool_is_registered() {
        let tools = SveloTools::full_router().list_all();
        let tool = tools
            .iter()
            .find(|t| t.name == "quality_findings")
            .expect("imported quality findings must be discoverable without executing a scanner");
        let schema = serde_json::to_value(&tool.input_schema).unwrap();
        for field in ["path", "query", "level", "offset", "limit"] {
            assert!(schema["properties"].get(field).is_some());
        }
    }

    #[test]
    fn engineering_tool_schemas_expose_flat_paging_and_test_targets() {
        let tools = SveloTools::full_router().list_all();
        for name in [
            "quality_metrics",
            "package_cohesion",
            "quality_history",
            "test_impact",
            "mutation_findings",
            "duplication_findings",
            "api_contracts",
        ] {
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            let schema = serde_json::to_value(&tool.input_schema).unwrap();
            for field in ["path", "query", "offset", "limit"] {
                assert!(schema["properties"].get(field).is_some(), "{name}: {field}");
            }
            if name == "test_impact" {
                assert!(schema["properties"].get("targets").is_some());
            }
        }
    }

    #[tokio::test]
    async fn engineering_tools_reject_root_escapes_and_never_create_imports() {
        let (root, outside, _base) = root_and_sibling();
        let handler = SveloTools::new(root.clone());
        for name in [
            "package_cohesion",
            "quality_history",
            "test_impact",
            "mutation_findings",
            "duplication_findings",
            "api_contracts",
        ] {
            let params = EngineeringParams {
                path: Some("../outside".into()),
                ..Default::default()
            };
            let result = match name {
                "package_cohesion" => handler.package_cohesion(Parameters(params)).await,
                "quality_history" => handler.quality_history(Parameters(params)).await,
                "test_impact" => {
                    handler
                        .test_impact(Parameters(TestImpactParams {
                            page: params,
                            ..Default::default()
                        }))
                        .await
                }
                "mutation_findings" => handler.mutation_findings(Parameters(params)).await,
                "duplication_findings" => handler.duplication_findings(Parameters(params)).await,
                _ => handler.api_contracts(Parameters(params)).await,
            };
            assert_eq!(
                result.unwrap_err().code,
                ErrorCode::INVALID_PARAMS,
                "{name}"
            );
            assert!(!outside.join(".svelo").exists());
        }
        std::fs::write(root.join("A.ts"), "export const a = 1;\n").unwrap();
        for (text, file) in [
            (
                handler
                    .test_impact(Parameters(TestImpactParams::default()))
                    .await
                    .unwrap(),
                "tests.json",
            ),
            (
                handler
                    .mutation_findings(Parameters(EngineeringParams::default()))
                    .await
                    .unwrap(),
                "mutation.json",
            ),
            (
                handler
                    .duplication_findings(Parameters(EngineeringParams::default()))
                    .await
                    .unwrap(),
                "duplicates.json",
            ),
            (
                handler
                    .api_contracts(Parameters(EngineeringParams::default()))
                    .await
                    .unwrap(),
                "contracts.json",
            ),
        ] {
            let v: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["status"], "not_imported");
            assert!(text.len() <= 4096);
            assert!(!root.join(".svelo").join(file).exists());
        }
        let h: Value = serde_json::from_str(
            &handler
                .quality_history(Parameters(EngineeringParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(h["status"], "not_recorded");
        assert!(!root.join(".svelo/quality-history").exists());
    }

    #[tokio::test]
    async fn engineering_tools_read_test_and_mutation_imports_without_rewriting_them() {
        let root = tempfile::tempdir().unwrap();
        let source = "export const a = 1;\n";
        std::fs::write(root.path().join("A.ts"), source).unwrap();
        let run = tools::analyze_run(root.path(), None).unwrap();
        std::fs::write(
            root.path().join("junit.xml"),
            "<testsuite name='unit'><testcase name='one' time='2.5'/></testsuite>",
        )
        .unwrap();
        std::fs::write(root.path().join("mapping.json"),r#"{"schema_version":1,"tests":[{"name":"one","sources":[{"path":"A.ts","lines":[1]}]}]}"#).unwrap();
        svelo_engine::import_test_evidence(
            root.path(),
            &run.loaded.config,
            &run.file_graph,
            Path::new("junit.xml"),
            Some(Path::new("mapping.json")),
            None,
        )
        .unwrap();
        std::fs::write(root.path().join("mutations.json"),json!({"schemaVersion":"2","thresholds":{"high":80,"low":60},"files":{"A.ts":{"language":"typescript","source":source,"mutants":[{"id":"m1","mutatorName":"NumberLiteral","status":"Survived","location":{"start":{"line":1,"column":18},"end":{"line":1,"column":19}}}]}}}).to_string()).unwrap();
        svelo_engine::import_mutations(
            root.path(),
            &run.loaded.config,
            &run.file_graph,
            Path::new("mutations.json"),
            None,
        )
        .unwrap();
        let tests = std::fs::read(root.path().join(".svelo/tests.json")).unwrap();
        let mutation = std::fs::read(root.path().join(".svelo/mutation.json")).unwrap();
        let handler = SveloTools::new(root.path().into());
        let t: Value = serde_json::from_str(
            &handler
                .test_impact(Parameters(TestImpactParams {
                    targets: Some(vec!["A.ts".into()]),
                    ..Default::default()
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(t["metadata"]["selected_tests"], 1);
        assert_eq!(t["items"][0]["duration_seconds"], 2.5);
        assert_eq!(t["items"][0]["recommendation"], "mapped_changed_source");
        let m: Value = serde_json::from_str(
            &handler
                .mutation_findings(Parameters(EngineeringParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(m["metadata"]["summary"]["survived"], 1);
        assert_eq!(m["status"], "ready");
        std::fs::write(root.path().join("A.ts"), "export const a = 2;\n").unwrap();
        let stale: Value = serde_json::from_str(
            &handler
                .mutation_findings(Parameters(EngineeringParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stale["status"], "stale");
        assert_eq!(stale["metadata"]["summary"]["killed_percent"], Value::Null);
        assert_eq!(
            std::fs::read(root.path().join(".svelo/tests.json")).unwrap(),
            tests
        );
        assert_eq!(
            std::fs::read(root.path().join(".svelo/mutation.json")).unwrap(),
            mutation
        );
    }

    #[tokio::test]
    async fn quality_findings_reads_saved_evidence_without_import_and_tracks_freshness() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("A.ts"), "export const a=1;\n").unwrap();
        let handler = SveloTools::new(root.path().into());
        let empty: Value = serde_json::from_str(
            &handler
                .quality_findings(Parameters(QualityFindingsParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(empty["status"], "not_imported");
        assert_eq!(empty["total"], 0);
        assert!(!root.path().join(".svelo/quality.json").exists());
        let run = tools::analyze_run(root.path(), None).unwrap();
        std::fs::write(root.path().join("lint.sarif"),serde_json::to_vec(&json!({"version":"2.1.0","runs":[{"tool":{"driver":{"name":"ExampleLint"}},"results":[{"ruleId":"sample/1","level":"error","message":{"text":"Source evidence <script>"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":"A.ts"},"region":{"startLine":1}}}]}]}]})).unwrap()).unwrap();
        svelo_engine::import_quality_findings(
            root.path(),
            &run.loaded.config,
            &run.file_graph,
            Path::new("lint.sarif"),
            None,
        )
        .unwrap();
        let saved = std::fs::read(root.path().join(".svelo/quality.json")).unwrap();
        let reply: Value = serde_json::from_str(
            &handler
                .quality_findings(Parameters(QualityFindingsParams {
                    query: Some("SAMPLE/1".into()),
                    level: Some("error".into()),
                    ..Default::default()
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(reply["total"], 1);
        assert_eq!(reply["status"], "ready");
        assert_eq!(reply["findings"][0]["rule_id"], "sample/1");
        assert_eq!(reply["findings"][0]["node"], "A.ts");
        assert_eq!(reply["findings"][0]["line"], 1);
        assert_eq!(reply["findings"][0]["message"], "Source evidence <script>");
        assert_eq!(reply["source_revision_verified"], false);
        std::fs::write(root.path().join("A.ts"), "export const a=2;\n").unwrap();
        let stale: Value = serde_json::from_str(
            &handler
                .quality_findings(Parameters(QualityFindingsParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stale["status"], "stale");
        assert_eq!(stale["findings"][0]["status"], "changed_since_import");
        assert_eq!(
            std::fs::read(root.path().join(".svelo/quality.json")).unwrap(),
            saved
        );
        assert!(
            handler
                .quality_findings(Parameters(QualityFindingsParams {
                    path: Some("../outside".into()),
                    ..Default::default()
                }))
                .await
                .is_err()
        );
    }

    #[test]
    fn test_coverage_tool_is_registered() {
        let tools = SveloTools::full_router().list_all();
        let tool = tools
            .iter()
            .find(|t| t.name == "test_coverage")
            .expect("saved test coverage and impact must be discoverable");
        let schema = serde_json::to_value(&tool.input_schema).unwrap();
        for field in ["path", "query", "offset", "limit"] {
            assert!(schema["properties"].get(field).is_some());
        }
    }

    #[tokio::test]
    async fn test_coverage_reads_imported_evidence_and_rechecks_source_freshness() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("A.ts"), "export const a=1;\n").unwrap();
        std::fs::write(root.path().join("B.ts"), "import {a} from './A';\n").unwrap();
        let handler = SveloTools::new(root.path().into());
        let empty: Value = serde_json::from_str(
            &handler
                .test_coverage(Parameters(TestCoverageParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(empty["status"], "not_imported");
        assert_eq!(empty["total"], 0);
        let run = tools::analyze_run(root.path(), None).unwrap();
        std::fs::write(root.path().join("coverage.xml"),r#"<coverage><packages><package><classes><class filename="A.ts"><lines><line number="1" hits="0"/></lines></class></classes></package></packages></coverage>"#).unwrap();
        svelo_engine::import_test_coverage(
            root.path(),
            &run.loaded.config,
            &run.file_graph,
            Path::new("coverage.xml"),
            None,
        )
        .unwrap();
        let saved = std::fs::read(root.path().join(".svelo/coverage.json")).unwrap();
        let reply: Value = serde_json::from_str(
            &handler
                .test_coverage(Parameters(TestCoverageParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(reply["files"][0]["dependents"], 1);
        assert_eq!(reply["files"][0]["score"], 2.0);
        assert!(reply["files"][0]["branches"].is_null());
        assert_eq!(reply["source_revision_verified"], false);
        std::fs::write(root.path().join("A.ts"), "export const a=2;\n").unwrap();
        let changed: Value = serde_json::from_str(
            &handler
                .test_coverage(Parameters(TestCoverageParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(changed["status"], "stale");
        assert!(changed["files"][0]["score"].is_null());
        assert_eq!(
            std::fs::read(root.path().join(".svelo/coverage.json")).unwrap(),
            saved,
            "MCP reads never rewrite imported measurements"
        );
    }

    #[test]
    fn change_context_tool_is_registered_with_bounded_selectors() {
        let registered = SveloTools::full_router().list_all();
        let tool = registered
            .iter()
            .find(|tool| tool.name == "change_context")
            .expect("change_context must be discoverable over MCP");
        let schema = serde_json::to_value(&tool.input_schema).unwrap();
        for parameter in [
            "path",
            "targets",
            "symbols",
            "base",
            "depth",
            "max_bytes",
            "offset",
            "limit",
            "expected_revision",
        ] {
            assert!(
                schema["properties"][parameter].is_object(),
                "missing {parameter}: {schema}"
            );
        }
    }

    #[tokio::test]
    async fn service_topology_works_without_import_sources_and_distinguishes_edge_kinds() {
        let dir = tempdir().unwrap();
        for context in ["api", "worker"] {
            std::fs::create_dir(dir.path().join(context)).unwrap();
        }
        std::fs::write(dir.path().join("compose.yaml"), "services:\n  api:\n    build: ./api\n    environment:\n      URL: http://worker:8080\n    depends_on: [worker]\n  worker:\n    build: ./worker\n    environment:\n      URL: http://api:8080\n").unwrap();
        std::fs::write(dir.path().join("svelo.toml"), "invalid TOML [").unwrap();
        let handler = SveloTools::new(dir.path().into());
        let text = handler
            .service_topology(Parameters(ServiceTopologyParams::default()))
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert!(text.len() <= tools::MAX_RESPONSE_BYTES);
        assert_eq!(value["monorepo"], true);
        assert_eq!(value["totals"]["services"], 2);
        assert_eq!(value["totals"]["dependencies"], 3);
        assert_eq!(value["cycle_groups"]["configured_http"], 1);
        assert_eq!(value["cycle_groups"]["startup"], 0);
        assert_eq!(value["truncated"], false);
        assert!(
            value["dependencies"]
                .as_array()
                .unwrap()
                .iter()
                .all(|edge| !edge["evidence"].as_array().unwrap().is_empty())
        );
        assert!(!dir.path().join(".svelo").exists());
    }

    #[tokio::test]
    async fn service_topology_large_reply_has_exact_totals_and_explicit_truncation() {
        let dir = tempdir().unwrap();
        let mut compose = String::from("services:\n");
        for index in 0..200 {
            compose.push_str(&format!("  app{index}:\n    image: test\n    environment:\n      NEXT_URL: http://app{}:8080\n", (index + 1) % 200));
        }
        std::fs::write(dir.path().join("compose.yaml"), compose).unwrap();
        let handler = SveloTools::new(dir.path().into());
        let text = handler
            .service_topology(Parameters(ServiceTopologyParams::default()))
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert!(
            text.len() <= tools::MAX_RESPONSE_BYTES,
            "reply size: {}",
            text.len()
        );
        assert_eq!(value["totals"]["services"], 200);
        assert_eq!(value["totals"]["dependencies"], 200);
        assert_eq!(value["totals"]["cycles"], 1);
        assert_eq!(value["cycle_groups"]["configured_http"], 1);
        assert_eq!(value["truncated"], true);
        assert!(value["sample_notice"].as_str().unwrap().contains("partial"));
        assert!(value["services"].as_array().unwrap().len() < 200);
    }

    #[test]
    fn service_topology_projects_have_exact_totals_and_bounded_evidence() {
        let projects:Vec<_>=(0..100).map(|i|json!({
            "id":format!("project:apps/{i}/pom.xml"),"name":format!("app-{i}"),
            "path":format!("apps/{i}"),"manifest":format!("apps/{i}/pom.xml"),
            "ecosystem":"maven","kind":"application","runtime":"azure-functions",
            "evidence":[{"file":format!("apps/{i}/pom.xml"),"pointer":"/project/build/plugins/plugin","line":5,"description":"Declared application runtime plugin"}]
        })).collect();
        let topology=serde_json::from_value(json!({"schema_version":1,"root":"/project","monorepo":true,"monorepo_reason":"Multiple manifest projects","compose_files":[],"projects":projects,"services":[],"dependencies":[],"cycles":[],"diagnostics":[],"complete":true})).unwrap();
        let value = service_topology_value(&topology);
        assert_eq!(value["totals"]["projects"], 100);
        assert_eq!(value["project_counts"]["application"], 100);
        assert_eq!(value["project_counts"]["tooling"], 0);
        assert_eq!(value["truncated"], true);
        assert!(value.to_string().len() <= tools::MAX_RESPONSE_BYTES);
        assert!(!value["projects"].as_array().unwrap().is_empty());
        assert!(value["projects"].as_array().unwrap().len() < 100);
        assert_eq!(value["projects"][0]["id"], "project:apps/0/pom.xml");
        assert_eq!(value["projects"][0]["evidence"][0]["line"], 5);
    }

    #[test]
    fn service_topology_elasticsearch_totals_counts_and_truncation() {
        let findings: Vec<_> = (0..300)
            .map(|i| json!({"kind":if i%3==0 {"undeclared_index"} else {"shared_write_index"},
                "subject":format!("index-{i}-{}","x".repeat(40)),"services":["a","b"],"evidence":[]}))
            .collect();
        let topology = serde_json::from_value(json!({"schema_version":1,"root":"/project","monorepo":false,"monorepo_reason":"","compose_files":[],"projects":[],"services":[],"dependencies":[],"cycles":[],"diagnostics":[],"complete":true,
            "elasticsearch":{"artifacts":[],"usages":[],"findings":findings}})).unwrap();
        let value = service_topology_value(&topology);
        assert_eq!(value["totals"]["elasticsearch_findings"], 300);
        assert_eq!(value["totals"]["elasticsearch_artifacts"], 0);
        assert_eq!(
            value["elasticsearch_finding_counts"]["undeclared_index"],
            100
        );
        assert_eq!(
            value["elasticsearch_finding_counts"]["shared_write_index"],
            200
        );
        assert_eq!(value["truncated"], true);
        assert!(value.to_string().len() <= tools::MAX_RESPONSE_BYTES);
        assert!(value["elasticsearch"]["findings"].as_array().unwrap().len() < 300);
    }

    #[test]
    fn service_topology_omits_the_elasticsearch_detail() {
        let topology: svelo_engine::core::ServiceTopology = serde_json::from_value(json!({"schema_version":1,"root":"/project","monorepo":false,"monorepo_reason":"","compose_files":[],"projects":[],"services":[],"dependencies":[],"cycles":[],"diagnostics":[],"complete":true,
            "elasticsearch":{"artifacts":[{"kind":"index","name":"a","address":"x","scope":"s","patterns":[],"references":[],"evidence":[],
                "detail":{"fields":[{"path":"a.b","kind":"keyword"}],"settings":{"number_of_shards":"1"}}}],"usages":[],"findings":[]}})).unwrap();
        assert!(topology.elasticsearch.artifacts[0].detail.is_some());
        let value = service_topology_value(&topology);
        assert_eq!(value["totals"]["elasticsearch_artifacts"], 1);
        assert!(!value.to_string().contains("\"detail\""));
    }

    #[test]
    fn service_topology_datastores_have_exact_totals_within_the_budget() {
        let evidence = json!([{"file":"compose.yaml","pointer":"/services/app/environment/DATABASE_URL","line":null,"description":"Literal datastore connection URL; host, port and database name only. Credentials and options omitted."}]);
        let usages: Vec<_> = (0..400)
            .map(|i| json!({"service":format!("compose.yaml::app{i}"),"datastore":"compose.yaml::db","database":"shop","evidence":evidence}))
            .collect();
        let services: Vec<_> = (0..400).map(|i| format!("compose.yaml::app{i}")).collect();
        let tables: Vec<_> = (0..400)
            .map(|i| json!({"service":format!("compose.yaml::app{i}"),"name":format!("t{i}"),"evidence":evidence}))
            .collect();
        let topology = serde_json::from_value(json!({"schema_version":1,"root":"/project","monorepo":false,"monorepo_reason":"","compose_files":["compose.yaml"],"projects":[],"services":[],"dependencies":[],"cycles":[],"diagnostics":[],"complete":true,
            "datastores":{"nodes":[{"id":"compose.yaml::db","engine":"postgresql","service":"compose.yaml::db","host":null,"port":null,"evidence":evidence}],
            "usages":usages,
            "shared":[{"datastore":"compose.yaml::db","scope":"database","database":"shop","services":services}],
            "note":"Datastore references come from static configuration.","tables":tables}})).unwrap();
        let value = service_topology_value(&topology);
        assert!(value.to_string().len() <= tools::MAX_RESPONSE_BYTES);
        assert_eq!(value["truncated"], true);
        assert_eq!(value["totals"]["datastore_usages"], 400);
        assert_eq!(value["totals"]["datastores"], 1);
        assert_eq!(value["totals"]["shared_datastores"], 1);
        assert_eq!(value["shared_datastore_counts"]["database"], 1);
        assert_eq!(value["shared_datastore_counts"]["server"], 0);
        assert_eq!(value["shared_datastore_counts"]["table"], 0);
        assert_eq!(value["totals"]["datastore_tables"], 400);
        assert!(value["datastores"]["usages"].as_array().unwrap().len() < 400);
        assert!(!value["datastores"]["note"].as_str().unwrap().is_empty());
    }

    #[test]
    fn service_topology_accesses_have_exact_totals_within_the_budget() {
        let evidence = json!([{"file":"a.cs","pointer":"SqlLiteral","line":1,"description":"SQL string literal names the table."}]);
        let accesses: Vec<_> = (0..50_000)
            .map(|i| json!({"service":"app","table":format!("t{i}"),"mode":"write","evidence":evidence}))
            .collect();
        let topology = serde_json::from_value(json!({"schema_version":1,"root":"/project","monorepo":false,"monorepo_reason":"","compose_files":[],"projects":[],"services":[],"dependencies":[],"cycles":[],"diagnostics":[],"complete":true,
            "datastores":{"nodes":[],"usages":[],"shared":[],"note":"n","accesses":accesses}})).unwrap();
        let value = service_topology_value(&topology);
        assert!(value.to_string().len() <= tools::MAX_RESPONSE_BYTES);
        assert_eq!(value["truncated"], true);
        assert_eq!(value["totals"]["datastore_accesses"], 50_000);
        assert!(
            value["datastores"]["accesses"]
                .as_array()
                .map_or(0, Vec::len)
                < 50_000
        );
    }

    #[test]
    fn service_topology_counts_sql_objects_and_foreign_keys_within_the_budget() {
        let evidence = json!([{"file":"a.sql","pointer":"line 1","line":1,"description":"CREATE"}]);
        let columns: Vec<_> = (0..2000)
            .map(|i| json!({"name":format!("c{i}"),"data_type":"int","nullable":true}))
            .collect();
        let fk = json!({"columns":["c0"],"referred_table":"o","referred_columns":["id"]});
        let tables = json!([{"service":"app","name":"wide","columns":columns,"foreign_keys":[fk, fk],"evidence":evidence},
            {"service":"app","name":"t2","foreign_keys":[fk],"evidence":evidence}]);
        let objects: Vec<_> = (0..5000)
            .map(|i| json!({"service":"app","kind":"view","name":format!("v{i}"),"evidence":evidence}))
            .collect();
        let topology = serde_json::from_value(json!({"schema_version":1,"root":"/project","monorepo":false,"monorepo_reason":"","compose_files":[],"projects":[],"services":[],"dependencies":[],"cycles":[],"diagnostics":[],"complete":true,
            "datastores":{"nodes":[],"usages":[],"shared":[],"note":"n","tables":tables,"objects":objects}})).unwrap();
        let value = service_topology_value(&topology);
        assert!(value.to_string().len() <= tools::MAX_RESPONSE_BYTES);
        assert_eq!(value["truncated"], true);
        assert_eq!(value["totals"]["datastore_objects"], 5000);
        assert_eq!(value["totals"]["datastore_foreign_keys"], 3);
        assert!(
            value["datastores"]["objects"]
                .as_array()
                .map_or(0, Vec::len)
                < 5000
        );
    }

    #[test]
    fn review_priorities_tool_is_registered() {
        let tools = SveloTools::full_router().list_all();
        for name in REVIEW_TOOLS {
            assert!(
                tools.iter().any(|tool| tool.name == name),
                "missing tool {name}"
            );
        }
    }

    #[test]
    fn workspace_context_is_registered_for_project_safe_repository_queries() {
        assert!(
            SveloTools::full_router()
                .list_all()
                .iter()
                .any(|tool| tool.name == "workspace_context")
        );
    }
    #[tokio::test]
    async fn workspace_context_respects_root_and_requires_explicit_source_analysis() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["app", "lib"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        std::fs::write(
            dir.path().join("app/package.json"),
            r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"file:../lib"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("lib/package.json"),
            r#"{"name":"lib","version":"1.0.0"}"#,
        )
        .unwrap();
        let handler = SveloTools::new(dir.path().to_path_buf());
        let value: Value = serde_json::from_str(
            &handler
                .workspace_context(Parameters(WorkspaceContextParams::default()))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value["metadata"]["dependencies"], 1);
        assert_eq!(value["metadata"]["sources_requested"], false);
        assert!(!dir.path().join(".svelo").exists());
        let outside = WorkspaceContextParams {
            page: EngineeringParams {
                path: Some("../outside".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(
            handler
                .workspace_context(Parameters(outside))
                .await
                .is_err()
        );
        let implicit = WorkspaceContextParams {
            targets: Some(vec!["app".into()]),
            ..Default::default()
        };
        assert!(
            handler
                .workspace_context(Parameters(implicit))
                .await
                .is_err()
        );
    }

    #[test]
    fn architecture_patterns_is_available_to_agents() {
        assert!(
            SveloTools::full_router()
                .list_all()
                .iter()
                .any(|tool| tool.name == "staged_architecture_diff")
        );
        assert!(
            SveloTools::full_router()
                .list_all()
                .iter()
                .any(|tool| tool.name == "architecture_patterns")
        );
    }

    #[test]
    fn review_context_is_available_to_agents() {
        let tools = SveloTools::full_router().list_all();
        assert!(tools.iter().any(|tool| tool.name == "review_context"));
    }
    #[test]
    fn graph_query_is_registered_only_with_the_db_feature() {
        let tools = SveloTools::full_router().list_all();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        let expected = if cfg!(feature = "db") { 65 } else { 64 };
        assert_eq!(tools.len(), expected, "registered tools: {names:?}");
        assert!(names.contains(&"preflight"), "preflight tool is missing");
        for deep in [
            "loop_depth",
            "dead_code",
            "hotspot_profiles",
            "service_coupling",
        ] {
            assert!(names.contains(&deep), "missing {deep}");
        }
        assert!(
            names.contains(&"validate_plan"),
            "validate_plan tool is missing"
        );
        assert!(
            names.contains(&"impact_analysis"),
            "missing impact_analysis"
        );
        assert!(names.contains(&"inspect"), "inspect tool is missing");
        assert!(
            names.contains(&"verify_brief"),
            "verify_brief tool is missing"
        );
        assert_eq!(names.contains(&"graph_query"), cfg!(feature = "db"));
        assert!(
            names.contains(&"suggest_boundaries"),
            "suggest_boundaries tool is missing"
        );
        for name in [
            "evaluation",
            "development_guide",
            "architecture_atlas",
            "architecture_world",
            "architecture_findings",
            "architecture_finding",
            "package_cohesion",
            "quality_history",
            "test_impact",
            "mutation_findings",
            "duplication_findings",
            "api_contracts",
        ] {
            assert!(names.contains(&name), "missing engineering tool {name}");
        }
        assert!(
            names.contains(&"test_coverage"),
            "test coverage tool is missing"
        );
        assert!(
            names.contains(&"runtime_profile"),
            "runtime profile tool is missing"
        );
        assert!(
            names.contains(&"quality_findings"),
            "quality findings tool is missing"
        );
        for t40 in ["graph_expand", "dsm", "simulate"] {
            assert!(names.contains(&t40), "T40 tool `{t40}` is missing");
        }
        assert!(names.contains(&"trend"), "T41 tool `trend` is missing");
        assert!(
            names.contains(&"security_findings"),
            "dependency security tool is missing"
        );
        assert!(names.contains(&"sbom"), "sbom tool is missing");
    }

    #[test]
    fn paginate_empty_input() {
        let items: Vec<u32> = Vec::new();
        assert_eq!(paginate(&items, 0, 20), (Vec::new(), false, None));
    }

    #[test]
    fn paginate_full_first_page_has_no_next() {
        let items = [1u32, 2];
        let (page, truncated, next) = paginate(&items, 0, 2);
        assert_eq!(page, vec![&1, &2]);
        assert!(!truncated);
        assert_eq!(next, None);
    }

    #[test]
    fn paginate_truncated_reports_next_offset() {
        let items: Vec<u32> = (0..5).collect();
        let (page, truncated, next) = paginate(&items, 0, 2);
        assert_eq!(page, vec![&0, &1]);
        assert!(truncated);
        assert_eq!(next, Some(2));
    }

    #[test]
    fn paginate_last_partial_page_is_not_truncated() {
        let items: Vec<u32> = (0..5).collect();
        let (page, truncated, next) = paginate(&items, 4, 20);
        assert_eq!(page, vec![&4]);
        assert!(!truncated);
        assert_eq!(next, None);
    }

    #[test]
    fn paginate_offset_past_end() {
        let items = [1u32, 2];
        let (page, truncated, next) = paginate(&items, 7, 5);
        assert!(page.is_empty());
        assert!(!truncated);
        assert_eq!(next, None);
    }

    #[test]
    fn paginate_zero_limit_never_returns_items() {
        let items = [1u32, 2];
        let (page, truncated, next) = paginate(&items, 0, 0);
        assert!(page.is_empty());
        assert!(truncated);
        assert_eq!(next, Some(0));
    }

    #[test]
    fn paginate_default_limit_pages_21_items() {
        let items: Vec<u32> = (1..=21).collect();
        let (first, truncated, next) = paginate(&items, 0, DEFAULT_LIMIT);
        assert_eq!(first.len(), 20);
        assert!(truncated);
        let (second, truncated, next) = paginate(&items, next.unwrap(), DEFAULT_LIMIT);
        assert_eq!(second, vec![&21]);
        assert!(!truncated);
        assert_eq!(next, None);
    }

    #[test]
    fn parse_level_defaults_to_module() {
        assert_eq!(parse_level(None).unwrap(), Level::Module);
        assert_eq!(parse_level(Some("module")).unwrap(), Level::Module);
        assert_eq!(parse_level(Some("file")).unwrap(), Level::File);
        assert!(parse_level(Some("graph")).is_err());
    }

    fn cycle(id: &str, nodes: &[&str]) -> Finding {
        Finding {
            message: None,
            evidence: Vec::new(),
            kind: FindingKind::Cycle,
            id: id.to_string(),
            severity: Severity::Error,
            nodes: nodes.iter().map(|n| (*n).to_string()).collect(),
            edge_count: nodes.len() as u32,
            cycles_sampled: 1,
            sampling: None,
            suggested_cuts: Vec::new(),
        }
    }

    #[test]
    fn scan_counts_are_counts_only() {
        let mut graph = Graph {
            semantic: None,
            review_kpis: None,
            schema_version: 1,
            root: ".".to_string(),
            nodes: Vec::new(),
            edges: Vec::new(),
        };
        graph.nodes.push(svelo_engine::core::Node {
            id: svelo_engine::core::NodeId(1),
            name: "a/x.ts".to_string(),
            kind: NodeKind::File,
            parent: None,
            lang: Some("ts".to_string()),
        });
        let report = Report {
            semantic: None,
            review_kpis: None,
            schema_version: 1,
            summary: svelo_engine::core::Summary {
                nodes: 1,
                edges: 0,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: svelo_engine::core::Status::Pass,
                ccd: 0,
                acd: 0.0,
                nccd: 0.0,
            },
            config: Default::default(),
            findings: vec![Finding {
                message: None,
                evidence: Vec::new(),
                kind: FindingKind::MetricThreshold,
                id: "m-1".to_string(),
                severity: Severity::Warning,
                nodes: Vec::new(),
                edge_count: 0,
                cycles_sampled: 0,
                sampling: None,
                suggested_cuts: Vec::new(),
            }],
            metrics: Default::default(),
        };
        let counts = scan_counts(&graph, &report);
        assert_eq!(counts["nodes"], 1);
        assert_eq!(counts["edges"], 0);
        assert_eq!(counts["languages"]["ts"], 1);
        assert_eq!(counts["sccs"], 0);
        assert_eq!(counts["largest_scc"], 0);
        assert_eq!(counts["warnings"], 1);
        assert!(counts.to_string().len() < 2048);
    }

    #[test]
    fn cycle_summary_caps_sample_nodes_at_five() {
        let finding = cycle("scc-1", &["a", "b", "c", "d", "e", "f"]);
        let summary = cycle_summary(&finding);
        assert_eq!(summary["id"], "scc-1");
        assert_eq!(summary["size"], 6);
        assert_eq!(summary["sample_nodes"].as_array().unwrap().len(), 5);
        assert_eq!(summary["edge_count"], 6);
    }

    #[test]
    fn inside_module_matches_module_and_descendants_only() {
        let finding = cycle("scc-1", &["app/tax", "domain/money"]);
        assert!(inside_module(&finding, "app"));
        assert!(inside_module(&finding, "app/tax"));
        assert!(!inside_module(&finding, "domain/x"));
        // Prefixes must end at a path separator, not mid-name.
        assert!(!inside_module(&finding, "ap"));
    }

    fn make_fitness_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/domain")).unwrap();
        std::fs::create_dir_all(dir.path().join("src/adapters")).unwrap();
        std::fs::write(
            dir.path().join("src/domain/order.ts"),
            "import { Db } from '../adapters/db';\nexport const x = new Db();\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/adapters/db.ts"),
            "export class Db {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            r#"[rules]
packs = ["clean-architecture@1"]
[rules.pack_mapping]
domain = ["domain/**"]
[rules.pack_overrides]
disabled = ["clean-architecture/domain-cohesion", "clean-architecture/ui-no-direct-sql"]
[[rules.custom]]
id = "no-adapter-leak"
kind = "forbid_dependency"
from = "domain/**"
to = "adapters/**"
severity = "warn"
message = "Keep adapters out of domain"
"#,
        )
        .unwrap();
        dir
    }

    #[tokio::test]
    async fn mcp_check_evaluates_fitness_rules_baseline_adr_and_4kib_budget() {
        let dir = make_fitness_repo();
        let tools = SveloTools::new(dir.path().to_path_buf());
        let raw = tools
            .check(Parameters(CheckParams {
                use_baseline: Some(false),
                path: None,
                changed: None,
                fail_on_goal_findings: None,
            }))
            .await
            .expect("check");
        assert!(raw.len() <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        let val: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["status"], "fail");
        assert!(val["counts"]["fitness_rule"].as_u64().unwrap() >= 2);

        let err_id = val["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["kind"] == "fitness_rule" && f["severity"] == "error")
            .expect("error fitness finding")["id"]
            .as_str()
            .unwrap()
            .to_string();

        std::fs::create_dir_all(dir.path().join(".svelo")).unwrap();
        std::fs::write(
            dir.path().join(".svelo/reviews.json"),
            serde_json::json!({
                "version": 1,
                "decisions": [{
                    "id": "d1",
                    "finding_ref": err_id,
                    "decision": "accept-risk",
                    "note": "missing adr",
                    "author": "alice",
                    "ts": "2026-12-08T12:00:00Z"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let still_fail: Value = serde_json::from_str(
            &tools
                .check(Parameters(CheckParams {
                    use_baseline: Some(false),
                    path: None,
                    changed: None,
                    fail_on_goal_findings: None,
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(still_fail["status"], "fail");

        std::fs::write(
            dir.path().join(".svelo/reviews.json"),
            serde_json::json!({
                "version": 1,
                "decisions": [{
                    "id": "d1",
                    "finding_ref": err_id,
                    "decision": "accept-risk",
                    "adr_link": "docs/adr/0032-waiver.md",
                    "note": "tracked",
                    "author": "alice",
                    "ts": "2026-12-08T12:00:00Z"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let passed: Value = serde_json::from_str(
            &tools
                .check(Parameters(CheckParams {
                    use_baseline: Some(false),
                    path: None,
                    changed: None,
                    fail_on_goal_findings: None,
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(passed["status"], "pass");

        std::fs::remove_file(dir.path().join(".svelo/reviews.json")).unwrap();
        std::fs::write(
            dir.path().join(".svelo/baseline.json"),
            serde_json::json!({
                "schema_version": 1,
                "hashes": [],
                "fitness_rules": [err_id]
            })
            .to_string(),
        )
        .unwrap();
        let baselined: Value = serde_json::from_str(
            &tools
                .check(Parameters(CheckParams {
                    use_baseline: Some(true),
                    path: None,
                    changed: None,
                    fail_on_goal_findings: None,
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(baselined["status"], "pass");
    }

    #[tokio::test]
    async fn mcp_config_view_exposes_fitness_only_when_configured() {
        let plain_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(plain_dir.path().join("src")).unwrap();
        std::fs::write(plain_dir.path().join("src/a.ts"), "export const a = 1;\n").unwrap();
        let plain_tools = SveloTools::new(plain_dir.path().to_path_buf());
        let plain_val: Value = serde_json::from_str(
            &plain_tools
                .config_view(Parameters(ConfigViewParams {
                    path: None,
                    section: None,
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        for key in ["packs", "pack_mapping", "pack_overrides", "custom_rules"] {
            assert!(plain_val.get(key).is_none(), "unexpected {key}");
        }

        let fit_dir = make_fitness_repo();
        let fit_tools = SveloTools::new(fit_dir.path().to_path_buf());
        let raw = fit_tools
            .config_view(Parameters(ConfigViewParams {
                path: None,
                section: Some("rules".into()),
            }))
            .await
            .unwrap();
        assert!(raw.len() <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        let fit_val: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            fit_val["packs"],
            serde_json::json!(["clean-architecture@1"])
        );
        assert!(fit_val["pack_mapping"]["clean-architecture"]["domain"].is_array());
        assert!(fit_val["pack_overrides"]["disabled"].is_array());
        assert_eq!(fit_val["custom_rules"][0]["id"], "no-adapter-leak");
    }

    #[test]
    fn mcp_pr_comment_paginates_fitness_section_within_4kib() {
        let md = "## Architektur-Review\n\n### Fitness-Functions\n\n- Neue Verstöße: 1\n- Neu: `fitness:r:abc` (Error) — violation\n";
        let reply = crate::mcp::pr_comment_tools::comment_value(
            md,
            "main",
            &crate::mcp::pr_comment_tools::PrCommentParams {
                base: Some("main".into()),
                path: None,
                offset: None,
                limit: None,
                include_diagram: None,
            },
        )
        .unwrap();
        let text = reply.to_string();
        assert!(text.len() <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        assert!(text.contains("Fitness-Functions"));
    }

    fn write_fitness_and_cycle_repo() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        std::fs::create_dir_all(dir.path().join("src/domain")).unwrap();
        std::fs::create_dir_all(dir.path().join("src/adapters")).unwrap();
        std::fs::write(
            dir.path().join("src/domain/order.ts"),
            "import { Db } from '../adapters/db';\nexport const x = new Db();\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/adapters/db.ts"),
            "export class Db {}\n",
        )
        .unwrap();
        review_config(
            dir.path(),
            r#"[[rules.custom]]
id = "no-adapter-leak"
kind = "forbid_dependency"
from = "domain/**"
to = "adapters/**"
severity = "warn"
message = "Keep adapters out of domain"
[[rules.custom]]
id = "needs-owners"
kind = "forbid_dependency"
from = "owner:@team/core"
to = "adapters/**"
severity = "warn"
"#,
        );
        dir
    }

    #[tokio::test]
    async fn architecture_findings_filters_fitness_rule_and_fetches_fitness_details() {
        use crate::mcp::finding_tools::{ArchitectureFindingParams, ArchitectureFindingsParams};

        let dir = write_fitness_and_cycle_repo();
        let handler = SveloTools::new(dir.path().to_path_buf());
        let raw = handler
            .architecture_findings(Parameters(ArchitectureFindingsParams {
                kind: Some("fitness_rule".into()),
                ..Default::default()
            }))
            .await
            .expect("architecture_findings(kind=fitness_rule) must succeed");
        let list: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(list["total"], 2, "{list}");
        let items = list["items"].as_array().unwrap();
        assert!(
            items.iter().all(|i| i["finding_kind"] == "fitness_rule"),
            "only fitness_rule findings may pass kind filter: {list}"
        );
        let fitness_id = items
            .iter()
            .find_map(|i| {
                let id = i["id"].as_str()?;
                id.starts_with("fitness:no-adapter-leak:")
                    .then(|| id.to_string())
            })
            .unwrap_or_else(|| panic!("expected fitness:no-adapter-leak:* id in {list}"));
        let unmeasured_id = "fitness-unmeasured:needs-owners:codeowners".to_string();
        assert!(
            items.iter().any(|i| i["id"] == unmeasured_id),
            "expected {unmeasured_id} in {list}"
        );

        for target_id in [&unmeasured_id, &fitness_id] {
            let detail_raw = handler
                .architecture_finding(Parameters(ArchitectureFindingParams {
                    finding_id: target_id.clone(),
                    ..Default::default()
                }))
                .await
                .unwrap_or_else(|e| panic!("architecture_finding({target_id}) failed: {e:?}"));
            let detail: Value = serde_json::from_str(&detail_raw).unwrap();
            assert_ne!(detail["status"], "not_found", "{detail}");
            assert_eq!(detail["metadata"]["finding_id"], *target_id);
            assert_eq!(detail["items"][0]["id"], *target_id);
            assert_eq!(detail["items"][0]["finding_kind"], "fitness_rule");
        }

        let bad = handler
            .architecture_finding(Parameters(ArchitectureFindingParams {
                finding_id: "fitness:../etc/passwd".into(),
                ..Default::default()
            }))
            .await
            .expect_err("traversal fitness finding_id must be rejected");
        assert_eq!(bad.code, ErrorCode::INVALID_PARAMS);
    }

    #[tokio::test]
    async fn performance_limitations_mention_rust_alongside_java_and_csharp() {
        let dir = tempdir().unwrap();
        write_cyclic_project(dir.path());
        review_config(dir.path(), "");
        let handler = SveloTools::new(dir.path().to_path_buf());
        let value = review_tool(&handler, "performance", json!({}))
            .await
            .unwrap();
        let limitations = value["limitations"].as_array().unwrap();
        let msd = limitations
            .iter()
            .filter_map(Value::as_str)
            .find(|line| line.contains("Main Sequence Distance"))
            .expect("performance report must include Main Sequence Distance limitation");
        for lang in ["Java", "C#", "Rust"] {
            assert!(
                msd.contains(lang),
                "Main Sequence Distance limitation misses {lang}: {msd}"
            );
        }
        assert!(
            !msd.contains("Java/C# types") && !msd.contains("Java/C# only"),
            "Main Sequence Distance limitation still restricts to Java/C#: {msd}"
        );
    }
}

#[cfg(test)]
mod path_param_tests {
    use std::path::{Path, PathBuf};

    use rmcp::handler::server::wrapper::Parameters;
    use rmcp::model::ErrorCode;
    use serde_json::{Value, json};
    use tempfile::tempdir;

    use crate::mcp::base_params::*;
    use crate::mcp::server::SveloTools;

    fn write_ts_subproject(
        dir: &Path,
        mod_a: &str,
        file_a: &str,
        mod_b: &str,
        file_b: &str,
        layer_a: &str,
        layer_b: &str,
    ) {
        std::fs::create_dir_all(dir.join("src").join(mod_a)).expect("mkdir mod_a");
        std::fs::create_dir_all(dir.join("src").join(mod_b)).expect("mkdir mod_b");
        std::fs::write(
            dir.join(format!("src/{mod_a}/{file_a}.ts")),
            format!(
                "import {{ {file_b} }} from \"../{mod_b}/{file_b}\";\nexport const {file_a} = (): number => {file_b}();\n"
            ),
        )
        .expect("write mod_a");
        std::fs::write(
            dir.join(format!("src/{mod_b}/{file_b}.ts")),
            format!(
                "import {{ {file_a} }} from \"../{mod_a}/{file_a}\";\nexport const {file_b} = (): number => {file_a}();\n"
            ),
        )
        .expect("write mod_b");
        std::fs::write(
            dir.join("svelo.toml"),
            format!(
                "derive_layers = false\n\
                 [project]\n\
                 source_roots = [\"src\"]\n\
                 languages = [\"ts\"]\n\
                 [modules]\n\
                 depth = 0\n\
                 [rules]\n\
                 deny_cycles = \"module\"\n\
                 [[layers]]\n\
                 name = \"{layer_a}\"\n\
                 contains = [\"{mod_a}\", \"{mod_a}/**\"]\n\
                 may_depend_on = [\"{layer_b}\"]\n\
                 [[layers]]\n\
                 name = \"{layer_b}\"\n\
                 contains = [\"{mod_b}\", \"{mod_b}/**\"]\n\
                 may_depend_on = []\n"
            ),
        )
        .expect("write svelo.toml");
    }

    fn write_snapshot_file(dir: &Path, timestamp: u64, sha: &str, tag: &str, edges: u32) {
        let history = dir.join(".svelo/history");
        std::fs::create_dir_all(&history).expect("mkdir history");
        let snapshot = svelo_engine::Snapshot {
            analysis_scope: None,
            schema_version: 1,
            timestamp,
            git_sha: sha.to_string(),
            tag: Some(tag.to_string()),
            nodes: 2,
            edges,
            sccs: 1,
            largest_scc: 2,
            acd: 2.0,
            nccd: 1.0,
            cycle_hashes: vec![],
            review_kpis: None,
            ..Default::default()
        };
        std::fs::write(
            history.join(format!("{timestamp}-{sha}.json")),
            serde_json::to_string(&snapshot).expect("serialize snapshot"),
        )
        .expect("write snapshot");
    }

    fn multi_project_root() -> (PathBuf, PathBuf, tempfile::TempDir) {
        let base = tempdir().expect("tempdir");
        let workspace = base.path().join("workspace");
        let outside = base.path().join("outside");
        let proj_a = workspace.join("proj-a");
        let proj_b = workspace.join("proj-b");
        write_ts_subproject(
            &proj_a,
            "alpha_app",
            "one",
            "alpha_lib",
            "two",
            "alpha-app",
            "alpha-lib",
        );
        write_ts_subproject(
            &proj_b,
            "beta_api",
            "entry",
            "beta_core",
            "helper",
            "beta-api",
            "beta-core",
        );
        write_ts_subproject(&outside, "out_a", "x", "out_b", "y", "out-a", "out-b");
        write_snapshot_file(&workspace, 50, "0000000", "root-snap", 9);
        write_snapshot_file(&proj_a, 100, "aaaa111", "proj-a-snap", 2);
        write_snapshot_file(&proj_b, 200, "bbbb222", "proj-b-snap", 5);
        write_snapshot_file(&outside, 300, "cccc333", "outside-snap", 7);
        (workspace, outside, base)
    }

    fn sorted_strings(values: &[Value]) -> Vec<&str> {
        let mut out: Vec<&str> = values.iter().map(|v| v.as_str().unwrap()).collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn base_param_structs_accept_path_field_and_expose_schema() {
        let tools = SveloTools::full_router().list_all();
        for name in [
            "cycles_list",
            "cycle_get",
            "metrics",
            "module_neighborhood",
            "edge_evidence",
            "suggest_cuts",
            "config_view",
            "graph_expand",
            "dsm",
            "trend",
        ] {
            let tool = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("missing tool {name}"));
            let schema = serde_json::to_value(&tool.input_schema).expect("tool schema json");
            assert!(
                schema["properties"].get("path").is_some(),
                "tool `{name}` schema must expose `path`: {schema}"
            );
        }
        let payload = json!({"path": "proj-b"});
        assert_eq!(
            serde_json::from_value::<CyclesListParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<CycleGetParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<MetricsParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<NeighborhoodParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<EdgeEvidenceParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<SuggestCutsParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<ConfigViewParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<GraphExpandParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<DsmParams>(payload.clone())
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
        assert_eq!(
            serde_json::from_value::<TrendParams>(payload)
                .unwrap()
                .path
                .as_deref(),
            Some("proj-b")
        );
    }

    #[tokio::test]
    async fn base_graph_tools_with_path_target_only_selected_subproject() {
        let (workspace, _outside, _base) = multi_project_root();
        let handler = SveloTools::new(workspace);

        let metrics: Value = serde_json::from_str(
            &handler
                .metrics(Parameters(MetricsParams {
                    path: Some("proj-b".into()),
                    module: None,
                    top: None,
                }))
                .await
                .expect("metrics(proj-b)"),
        )
        .unwrap();
        assert_eq!(metrics["total"], 2, "{metrics}");
        let mut modules: Vec<&str> = metrics["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["module"].as_str().unwrap())
            .collect();
        modules.sort_unstable();
        assert_eq!(modules, ["beta_api", "beta_core"], "{metrics}");
        assert!(
            handler
                .metrics(Parameters(MetricsParams {
                    path: Some("proj-b".into()),
                    module: Some("alpha_app".into()),
                    top: None,
                }))
                .await
                .is_err(),
            "proj-a modules must not be visible under path=proj-b"
        );

        let dsm: Value = serde_json::from_str(
            &handler
                .dsm(Parameters(DsmParams {
                    path: Some("proj-b".into()),
                    expanded: vec![],
                    within: None,
                }))
                .await
                .expect("dsm(proj-b)"),
        )
        .unwrap();
        assert_eq!(
            sorted_strings(dsm["order"].as_array().unwrap()),
            ["beta_api", "beta_core"],
            "{dsm}"
        );
        assert_eq!(dsm["cells"].as_array().unwrap().len(), 2, "{dsm}");

        let list: Value = serde_json::from_str(
            &handler
                .cycles_list(Parameters(CyclesListParams {
                    path: Some("proj-b".into()),
                    ..Default::default()
                }))
                .await
                .expect("cycles_list(proj-b)"),
        )
        .unwrap();
        assert_eq!(list["total"], 1, "{list}");
        let cycle = &list["cycles"][0];
        assert_eq!(
            sorted_strings(cycle["sample_nodes"].as_array().unwrap()),
            ["beta_api", "beta_core"],
            "{list}"
        );
        let cycle_id = cycle["id"].as_str().unwrap().to_string();

        let detail: Value = serde_json::from_str(
            &handler
                .cycle_get(Parameters(CycleGetParams {
                    path: Some("proj-b".into()),
                    cycle_id: Some(cycle_id.clone()),
                    level: None,
                }))
                .await
                .expect("cycle_get(proj-b)"),
        )
        .unwrap();
        assert_eq!(
            sorted_strings(detail["nodes"].as_array().unwrap()),
            ["beta_api", "beta_core"],
            "{detail}"
        );
        assert!(!detail.to_string().contains("alpha_app"), "{detail}");

        let cuts: Value = serde_json::from_str(
            &handler
                .suggest_cuts(Parameters(SuggestCutsParams {
                    path: Some("proj-b".into()),
                    cycle_id: Some(cycle_id),
                    level: None,
                    max: None,
                    plans: None,
                }))
                .await
                .expect("suggest_cuts(proj-b)"),
        )
        .unwrap();
        let cut_list = cuts["cuts"].as_array().unwrap();
        assert!(!cut_list.is_empty(), "{cuts}");
        for cut in cut_list {
            let from = cut["from"].as_str().unwrap();
            let to = cut["to"].as_str().unwrap();
            assert!(
                matches!(from, "beta_api" | "beta_core") && matches!(to, "beta_api" | "beta_core"),
                "unexpected cut endpoints outside proj-b: {cuts}"
            );
        }
    }

    #[tokio::test]
    async fn base_detail_config_and_trend_tools_with_path_target_only_selected_subproject() {
        let (workspace, _outside, _base) = multi_project_root();
        let handler = SveloTools::new(workspace);

        let neighborhood: Value = serde_json::from_str(
            &handler
                .module_neighborhood(Parameters(NeighborhoodParams {
                    path: Some("proj-b".into()),
                    module: Some("beta_api".into()),
                    depth: Some(1),
                    direction: Some("both".into()),
                }))
                .await
                .expect("module_neighborhood(proj-b)"),
        )
        .unwrap();
        assert_eq!(neighborhood["module"], "beta_api");
        assert_eq!(
            neighborhood["nodes"],
            json!(["beta_api", "beta_core"]),
            "{neighborhood}"
        );

        let evidence: Value = serde_json::from_str(
            &handler
                .edge_evidence(Parameters(EdgeEvidenceParams {
                    path: Some("proj-b".into()),
                    from: Some("beta_api".into()),
                    to: Some("beta_core".into()),
                }))
                .await
                .expect("edge_evidence(proj-b)"),
        )
        .unwrap();
        assert_eq!(
            evidence["refs"][0]["file"], "beta_api/entry.ts",
            "{evidence}"
        );
        assert!(
            evidence["refs"][0]["raw"]
                .as_str()
                .unwrap()
                .contains("../beta_core/helper"),
            "{evidence}"
        );

        let config: Value = serde_json::from_str(
            &handler
                .config_view(Parameters(ConfigViewParams {
                    path: Some("proj-b".into()),
                    section: Some("layers".into()),
                }))
                .await
                .expect("config_view(proj-b)"),
        )
        .unwrap();
        assert_eq!(config["derive_layers"], false, "{config}");
        let layers: Vec<&str> = config["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["name"].as_str().unwrap())
            .collect();
        assert_eq!(layers, ["beta-api", "beta-core"], "{config}");

        let expanded: Value = serde_json::from_str(
            &handler
                .graph_expand(Parameters(GraphExpandParams {
                    path: Some("proj-b".into()),
                    node: Some("beta_api".into()),
                    expanded: vec![],
                }))
                .await
                .expect("graph_expand(proj-b)"),
        )
        .unwrap();
        assert_eq!(expanded["node"], "beta_api", "{expanded}");
        assert_eq!(
            expanded["nodes"],
            json!(["beta_api/entry.ts"]),
            "{expanded}"
        );
        assert!(!expanded.to_string().contains("alpha_app"), "{expanded}");

        let trend: Value = serde_json::from_str(
            &handler
                .trend(Parameters(TrendParams {
                    path: Some("proj-b".into()),
                    last: None,
                }))
                .await
                .expect("trend(proj-b)"),
        )
        .unwrap();
        assert_eq!(trend["count"], 1, "{trend}");
        assert_eq!(trend["snapshots"][0]["tag"], "proj-b-snap", "{trend}");
        assert_eq!(trend["snapshots"][0]["edges"], 5, "{trend}");
    }

    #[tokio::test]
    async fn base_tools_with_path_reject_traversal_outside_server_root() {
        let (workspace, _outside, _base) = multi_project_root();
        let handler = SveloTools::new(workspace);
        let escape = Some("../outside".to_string());

        let results = [
            (
                "cycles_list",
                handler
                    .cycles_list(Parameters(CyclesListParams {
                        path: escape.clone(),
                        ..Default::default()
                    }))
                    .await,
            ),
            (
                "cycle_get",
                handler
                    .cycle_get(Parameters(CycleGetParams {
                        path: escape.clone(),
                        cycle_id: Some("scc-1".into()),
                        level: None,
                    }))
                    .await,
            ),
            (
                "metrics",
                handler
                    .metrics(Parameters(MetricsParams {
                        path: escape.clone(),
                        module: None,
                        top: None,
                    }))
                    .await,
            ),
            (
                "module_neighborhood",
                handler
                    .module_neighborhood(Parameters(NeighborhoodParams {
                        path: escape.clone(),
                        module: Some("out_a".into()),
                        depth: Some(1),
                        direction: None,
                    }))
                    .await,
            ),
            (
                "edge_evidence",
                handler
                    .edge_evidence(Parameters(EdgeEvidenceParams {
                        path: escape.clone(),
                        from: Some("out_a".into()),
                        to: Some("out_b".into()),
                    }))
                    .await,
            ),
            (
                "suggest_cuts",
                handler
                    .suggest_cuts(Parameters(SuggestCutsParams {
                        path: escape.clone(),
                        cycle_id: Some("scc-1".into()),
                        level: None,
                        max: None,
                        plans: None,
                    }))
                    .await,
            ),
            (
                "config_view",
                handler
                    .config_view(Parameters(ConfigViewParams {
                        path: escape.clone(),
                        section: None,
                    }))
                    .await,
            ),
            (
                "graph_expand",
                handler
                    .graph_expand(Parameters(GraphExpandParams {
                        path: escape.clone(),
                        node: Some("out_a".into()),
                        expanded: vec![],
                    }))
                    .await,
            ),
            (
                "dsm",
                handler
                    .dsm(Parameters(DsmParams {
                        path: escape.clone(),
                        expanded: vec![],
                        within: None,
                    }))
                    .await,
            ),
            (
                "trend",
                handler
                    .trend(Parameters(TrendParams {
                        path: escape,
                        last: None,
                    }))
                    .await,
            ),
        ];

        for (name, res) in results {
            let err = match res {
                Ok(val) => panic!("expected traversal error for {name}, got ok: {val}"),
                Err(err) => err,
            };
            assert_eq!(
                err.code,
                ErrorCode::INVALID_PARAMS,
                "{name}: {}",
                err.message
            );
            assert!(
                err.message.contains("outside the server root"),
                "{name}: {}",
                err.message
            );
        }
    }
}

#[cfg(test)]
mod preflight_tests {
    use std::path::Path;
    use std::process::Command;

    use rmcp::handler::server::wrapper::Parameters;
    use rmcp::model::ErrorCode;
    use serde_json::{Value, json};
    use svelo_engine::{PreflightRequest, build_preflight, load_config};
    use tempfile::tempdir;

    use crate::mcp::preflight_tools::PreflightParams;
    use crate::mcp::profile::McpProfile;
    use crate::mcp::server::SveloTools;
    use crate::mcp::tools;

    fn preflight_params(value: Value) -> PreflightParams {
        serde_json::from_value(value).expect("PreflightParams JSON")
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn write_preflight_fixture(dir: &Path) {
        for sub in ["src/app", "src/domain", "src/unrelated", ".github"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(
            dir.join("svelo.toml"),
            "derive_layers = false\n\
             [project]\nsource_roots = ['src']\nlanguages = ['ts']\n\
             [modules]\ndepth = 0\n\
             [rules]\ndeny_cycles = 'file'\n\
             [[layers]]\nname = 'app'\ncontains = ['app', 'app/**']\nmay_depend_on = ['domain']\n\
             [[layers]]\nname = 'domain'\ncontains = ['domain', 'domain/**']\nmay_depend_on = []\n\
             [[layers]]\nname = 'unrelated'\ncontains = ['unrelated', 'unrelated/**']\nmay_depend_on = []\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(".github/CODEOWNERS"),
            "src/domain/** @team-domain\nsrc/app/** @team-app\nsrc/unrelated/** @team-unrelated\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/app/feature.ts"),
            "import { model } from '../domain/model';\nexport const feature = () => model() + 1;\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/domain/model.ts"),
            "export const model = () => 1;\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/unrelated/quiet.ts"),
            "export const quiet = () => 0;\n",
        )
        .unwrap();
        load_config(None, dir).expect("preflight fixture svelo.toml must parse cleanly");
    }

    fn write_large_preflight_fixture(dir: &Path) {
        for sub in ["src/core", "src/consumers", ".github"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let mut toml = String::from(
            "derive_layers = false\n\
             [project]\nsource_roots = ['src']\nlanguages = ['ts']\n\
             [modules]\ndepth = 0\n\
             [[layers]]\nname = 'consumers'\ncontains = ['consumers', 'consumers/**']\nmay_depend_on = ['core']\n\
             [[layers]]\nname = 'core'\ncontains = ['core', 'core/**']\nmay_depend_on = []\n",
        );
        for i in 0..10 {
            toml.push_str(&format!(
                "[[dependency_rules]]\nname = 'rule-{i:02}-keep-core-isolated-from-consumers'\n\
                 from = ['core/**']\nto = ['consumers/**']\nseverity = 'error'\n"
            ));
        }
        std::fs::write(dir.join("svelo.toml"), &toml).unwrap();
        let owners: String = (0..20)
            .map(|i| format!("@team-core-platform-reviewer-{i:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        std::fs::write(
            dir.join(".github/CODEOWNERS"),
            format!("src/core/** {owners}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("src/core/target.ts"),
            "export const coreTarget = () => 1;\n",
        )
        .unwrap();
        for i in 0..100 {
            std::fs::write(
                dir.join(format!(
                    "src/consumers/consumer_{i:02}_long_feature_module_name.ts"
                )),
                format!(
                    "import {{ coreTarget }} from '../core/target';\nexport const c{i} = () => coreTarget() + {i};\n"
                ),
            )
            .unwrap();
        }
        let loaded = load_config(None, dir).expect("large fixture svelo.toml must parse");
        let raw = build_preflight(
            dir,
            &loaded.config,
            &PreflightRequest {
                targets: vec!["src/core/target.ts".into()],
                base: None,
                staged: false,
            },
        )
        .expect("raw engine preflight");
        let raw_len = serde_json::to_string(&raw).unwrap().len();
        assert!(
            raw_len > 8192,
            "large preflight fixture must exceed 8 KiB before MCP budgeting, got {raw_len} B"
        );
    }

    #[test]
    fn preflight_router_lives_in_preflight_tools_and_not_lib_rs() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let preflight_rs = std::fs::read_to_string(src.join("mcp/preflight_tools.rs"))
            .expect("read preflight_tools");
        let lib_rs = std::fs::read_to_string(src.join("mcp.rs")).expect("read mcp.rs");
        assert!(
            preflight_rs.contains("#[tool_router"),
            "preflight_tools.rs must define its own #[tool_router]"
        );
        assert!(
            !lib_rs.contains("#[tool_router"),
            "mcp.rs must remain free of #[tool_router]"
        );
    }

    fn setup_git_subproject(root: &Path) {
        let sub = root.join("sub");
        write_preflight_fixture(&sub);
        git_in(&sub, &["init", "--quiet", "--template="]);
        git_in(&sub, &["add", "--all"]);
        git_in(&sub, &["commit", "--quiet", "-m", "initial"]);
        std::fs::write(
            sub.join("src/domain/model.ts"),
            "export const model = () => 2;\n",
        )
        .unwrap();
        git_in(&sub, &["add", "src/domain/model.ts"]);
        git_in(&sub, &["commit", "--quiet", "-m", "update domain model"]);
        std::fs::write(
            sub.join("src/domain/model.ts"),
            "export const model = () => 3;\n",
        )
        .unwrap();
        git_in(&sub, &["add", "src/domain/model.ts"]);
        std::fs::write(
            sub.join("src/unrelated/quiet.ts"),
            "export const quiet = () => 99;\n",
        )
        .unwrap();
    }

    fn assert_targets_payload(val: &Value) {
        assert_eq!(val["scope"]["mode"], "targets");
        assert!(val["risk_level"].is_string());
        for section in [
            "layers_and_rules",
            "impact",
            "tests",
            "hotspots",
            "reviewers",
            "security",
        ] {
            assert!(
                val["evidence_status"].get(section).is_some(),
                "missing evidence_status.{section}: {val}"
            );
        }
        let impact_items = val["impact"]["items"].to_string();
        assert!(impact_items.contains("feature"), "impact: {impact_items}");
        assert!(!impact_items.contains("quiet"), "lookalike leaked: {val}");
        let reviewer_items = val["reviewers"]["items"].to_string();
        assert!(
            reviewer_items.contains("@team-domain"),
            "reviewers: {reviewer_items}"
        );
        assert!(
            !reviewer_items.contains("@team-unrelated"),
            "unrelated reviewer leaked: {reviewer_items}"
        );
    }

    #[tokio::test]
    async fn preflight_supports_targets_base_staged_and_subproject_path() {
        let root = tempdir().unwrap();
        setup_git_subproject(root.path());
        let handler = SveloTools::with_profile(root.path().to_path_buf(), McpProfile::Compact);

        let by_targets = handler
            .preflight(Parameters(preflight_params(json!({
                "path": "sub",
                "targets": ["src/domain/model.ts"],
            }))))
            .await
            .expect("preflight targets");
        assert!(by_targets.len() <= tools::MAX_RESPONSE_BYTES);
        assert_targets_payload(&serde_json::from_str(&by_targets).unwrap());

        let by_base = handler
            .preflight(Parameters(preflight_params(json!({
                "path": "sub",
                "base": "HEAD~1",
            }))))
            .await
            .expect("preflight base");
        assert!(by_base.len() <= tools::MAX_RESPONSE_BYTES);
        let b_val: Value = serde_json::from_str(&by_base).unwrap();
        assert_eq!(b_val["scope"]["mode"], "base");
        assert_eq!(b_val["scope"]["base"], "HEAD~1");
        assert!(
            b_val["scope"]["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "src/domain/model.ts"),
            "base scope missing model.ts: {b_val}"
        );

        let by_staged = handler
            .preflight(Parameters(preflight_params(json!({
                "path": "sub",
                "staged": true,
            }))))
            .await
            .expect("preflight staged");
        assert!(by_staged.len() <= tools::MAX_RESPONSE_BYTES);
        let s_val: Value = serde_json::from_str(&by_staged).unwrap();
        assert_eq!(s_val["scope"]["mode"], "staged");
        assert_eq!(s_val["scope"]["staged"], true);
        let staged_targets = s_val["scope"]["targets"].as_array().unwrap();
        assert!(staged_targets.iter().any(|v| v == "src/domain/model.ts"));
        assert!(!staged_targets.iter().any(|v| v == "src/unrelated/quiet.ts"));

        for invalid in [
            json!({"path": "sub"}),
            json!({"path": "sub", "targets": ["src/domain/model.ts"], "staged": true}),
        ] {
            let err = handler
                .preflight(Parameters(preflight_params(invalid)))
                .await
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        }
    }

    #[tokio::test]
    async fn preflight_counts_every_layer_violation_within_the_byte_budget() {
        let dir = tempdir().unwrap();
        for sub in ["src/ui", "src/db"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        std::fs::write(
            dir.path().join("svelo.toml"),
            "derive_layers = false\n\
             [project]\nsource_roots = ['src']\nlanguages = ['ts']\n\
             [modules]\ndepth = 5\n\
             [[layers]]\nname = 'ui'\ncontains = ['ui', 'ui/**']\nmay_depend_on = []\n\
             [[layers]]\nname = 'db'\ncontains = ['db', 'db/**']\nmay_depend_on = []\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/db/hub.ts"),
            "export const hub = () => 1;\n",
        )
        .unwrap();
        for i in 0..200 {
            std::fs::write(
                dir.path().join(format!("src/ui/screen_{i:03}.ts")),
                format!("import {{ hub }} from '../db/hub';\nexport const s{i} = () => hub();\n"),
            )
            .unwrap();
        }
        let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);
        let reply = handler
            .preflight(Parameters(preflight_params(json!({
                "targets": ["src/db/hub.ts"],
            }))))
            .await
            .expect("preflight with 200 violations");
        assert!(reply.len() <= tools::MAX_RESPONSE_BYTES, "{}", reply.len());
        let val: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(val["truncated"], true, "{val}");
        assert_eq!(val["risk_level"], "high", "{val}");
        assert_eq!(val["layers_and_rules"]["count"], 200, "{val}");
    }

    #[tokio::test]
    async fn preflight_enforces_strict_4096_byte_budget_with_explicit_truncation() {
        let dir = tempdir().unwrap();
        write_large_preflight_fixture(dir.path());
        let handler = SveloTools::with_profile(dir.path().to_path_buf(), McpProfile::Compact);

        let reply = handler
            .preflight(Parameters(preflight_params(json!({
                "targets": ["src/core/target.ts"],
            }))))
            .await
            .expect("large preflight must succeed within 4 KiB");
        assert!(
            reply.len() <= tools::MAX_RESPONSE_BYTES,
            "preflight exceeded 4096 UTF-8 bytes: {} B",
            reply.len()
        );
        let val: Value = serde_json::from_str(&reply).expect("valid truncated JSON");
        assert_eq!(
            val["truncated"],
            json!(true),
            "expected truncated=true: {val}"
        );
        let omitted = val["omitted_sections"]
            .as_array()
            .expect("omitted_sections must be an array");
        assert!(
            !omitted.is_empty(),
            "truncated preflight must report omitted_sections: {val}"
        );
        assert!(val["risk_level"].is_string());
        assert!(val["evidence_status"].is_object());

        let tighter = handler
            .preflight(Parameters(preflight_params(json!({
                "targets": ["src/core/target.ts"],
                "max_bytes": 1024,
            }))))
            .await
            .expect("preflight with max_bytes=1024");
        assert!(
            tighter.len() <= 1024,
            "preflight exceeded max_bytes=1024: {} B",
            tighter.len()
        );
        let t_val: Value = serde_json::from_str(&tighter).expect("valid 1024 B JSON");
        assert_eq!(t_val["truncated"], json!(true));
        assert!(
            t_val["omitted_sections"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
            "1024 B response must list omitted_sections: {t_val}"
        );

        let zero = handler
            .preflight(Parameters(preflight_params(json!({
                "targets": ["src/core/target.ts"],
                "max_bytes": 0,
            }))))
            .await
            .unwrap_err();
        assert_eq!(zero.code, ErrorCode::INVALID_PARAMS);

        match handler
            .preflight(Parameters(preflight_params(json!({
                "targets": ["src/core/target.ts"],
                "max_bytes": 8192,
            }))))
            .await
        {
            Err(err) => assert_eq!(err.code, ErrorCode::INVALID_PARAMS),
            Ok(capped) => assert!(
                capped.len() <= tools::MAX_RESPONSE_BYTES,
                "max_bytes above 4096 must not bypass 4 KiB cap: {} B",
                capped.len()
            ),
        }
    }

    #[tokio::test]
    async fn preflight_rejects_path_traversal_target_limits_and_git_flag_injection() {
        let base = tempdir().unwrap();
        let root = base.path().join("root");
        let outside = base.path().join("outside");
        write_preflight_fixture(&root);
        write_preflight_fixture(&outside);
        git_in(&root, &["init", "--quiet", "--template="]);
        git_in(&root, &["add", "--all"]);
        git_in(&root, &["commit", "--quiet", "-m", "initial"]);

        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("escape_link")).unwrap();

        let handler = SveloTools::with_profile(root.clone(), McpProfile::Compact);
        let too_many: Vec<String> = (0..257).map(|i| format!("src/f{i}.ts")).collect();
        let too_long = format!("src/{}.ts", "a".repeat(2048));
        let mut bad_cases = vec![
            (
                "path traversal",
                json!({"path": "../outside", "targets": ["src/domain/model.ts"]}),
            ),
            (
                "absolute outside path",
                json!({"path": outside.to_string_lossy(), "targets": ["src/domain/model.ts"]}),
            ),
            (
                "target parent traversal",
                json!({"targets": ["../outside/src/domain/model.ts"]}),
            ),
            (
                "nested target traversal",
                json!({"targets": ["src/../../outside/src/domain/model.ts"]}),
            ),
            ("absolute target", json!({"targets": ["/etc/passwd"]})),
            (
                "target NUL byte",
                json!({"targets": ["src/domain/model\0.ts"]}),
            ),
            ("too many targets", json!({"targets": too_many})),
            ("oversized target", json!({"targets": [too_long]})),
            (
                "git flag injection upload-pack",
                json!({"base": "--upload-pack=touch pwned"}),
            ),
            ("git leading dash", json!({"base": "-n1"})),
            ("git NUL byte", json!({"base": "HEAD\0--exec=id"})),
            ("oversized base", json!({"base": "a".repeat(2048)})),
        ];
        #[cfg(unix)]
        bad_cases.push((
            "symlink path escape",
            json!({"path": "escape_link", "targets": ["src/domain/model.ts"]}),
        ));

        for (label, payload) in bad_cases {
            let err = handler
                .preflight(Parameters(preflight_params(payload)))
                .await
                .unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::INVALID_PARAMS,
                "{label}: expected INVALID_PARAMS, got {err:?}"
            );
        }
        assert!(
            !root.join("pwned").exists(),
            "flag injection must never execute external commands"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preflight_rejects_symlink_target_escapes_and_dangling_links() {
        let base = tempdir().unwrap();
        let root = base.path().join("root");
        let outside = base.path().join("outside");
        write_preflight_fixture(&root);
        write_preflight_fixture(&outside);

        std::os::unix::fs::symlink(&outside, root.join("escape_link")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("src/domain/model.ts"),
            root.join("src/domain/escape_file.ts"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            outside.join("does_not_exist.ts"),
            root.join("dangling_link"),
        )
        .unwrap();
        std::os::unix::fs::symlink(root.join("src/domain"), root.join("in_root_link")).unwrap();

        let handler = SveloTools::with_profile(root.clone(), McpProfile::Compact);

        for (label, target) in [
            (
                "directory symlink escape to existing outside file",
                "escape_link/src/domain/model.ts",
            ),
            (
                "directory symlink escape to missing outside file",
                "escape_link/nonexistent.ts",
            ),
            ("nested file symlink escape", "src/domain/escape_file.ts"),
            (
                "in-root symlink chained to escaping symlink",
                "in_root_link/escape_file.ts",
            ),
            ("dangling symlink target", "dangling_link"),
            ("dangling symlink prefix", "dangling_link/sub.ts"),
        ] {
            let err = handler
                .preflight(Parameters(preflight_params(json!({
                    "targets": [target],
                }))))
                .await
                .unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::INVALID_PARAMS,
                "{label}: expected INVALID_PARAMS, got {err:?}"
            );
        }

        let in_root_ok = handler
            .preflight(Parameters(preflight_params(json!({
                "targets": ["in_root_link/model.ts"],
            }))))
            .await
            .expect("in-root symlink target must stay allowed");
        assert!(in_root_ok.len() <= tools::MAX_RESPONSE_BYTES);

        let missing_in_root = handler
            .preflight(Parameters(preflight_params(json!({
                "targets": ["src/domain/planned_new_file.ts"],
            }))))
            .await
            .expect("missing in-root target must remain allowed as unresolved");
        let val: Value = serde_json::from_str(&missing_in_root).unwrap();
        assert!(
            val["scope"]["unresolved_targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "src/domain/planned_new_file.ts"),
            "missing in-root target must be reported unresolved: {val}"
        );
    }
}

#[cfg(test)]
mod pr_comment_diagram_tests {
    use std::path::Path;

    use rmcp::handler::server::wrapper::Parameters;
    use rmcp::model::ErrorCode;
    use serde_json::{Value, json};
    use svelo_engine::load_config;
    use tempfile::tempdir;

    use crate::mcp::pr_comment_tools::PrCommentParams;
    use crate::mcp::server::SveloTools;
    use crate::mcp::tools;

    const DIAGRAM_CONFIG: &str = "\
derive_layers = false
[project]
source_roots = [\"src\"]
languages = [\"ts\"]
exclude = []
[modules]
depth = 0
[rules]
deny_cycles = \"module\"
max_scc_size = 100
";

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", dir)
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn diagram_repo_at(root: &Path) {
        std::fs::create_dir_all(root).expect("mkdir root");
        std::fs::write(root.join("svelo.toml"), DIAGRAM_CONFIG).expect("config");
        load_config(None, root).expect("fixture config parses cleanly");
        for module in ["app", "domain", "infra"] {
            std::fs::create_dir_all(root.join("src").join(module)).expect("mkdir module");
        }
        std::fs::write(
            root.join("src/app/index.ts"),
            "import { m } from '../domain/model';\nexport const run = () => m;\n",
        )
        .expect("app");
        std::fs::write(root.join("src/domain/model.ts"), "export const m = 1;\n").expect("domain");
        std::fs::write(root.join("src/infra/db.ts"), "export const db = 2;\n").expect("infra");
        git(root, &["init", "--quiet", "--template=", "."]);
        git(root, &["add", "-A"]);
        git(
            root,
            &[
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "base",
            ],
        );
    }

    fn add_infra_edge(root: &Path) {
        std::fs::write(
            root.join("src/app/index.ts"),
            "import { m } from '../domain/model';\nimport { db } from '../infra/db';\nexport const run = () => m + db;\n",
        )
        .expect("add app -> infra edge");
    }

    fn extract_mermaid_block(markdown: &str) -> Option<&str> {
        let marker = "```mermaid\n";
        let start = markdown.find(marker)? + marker.len();
        let rest = &markdown[start..];
        let end = rest.find("\n```")?;
        Some(&rest[..end])
    }

    fn mermaid_node_id<'a>(diagram: &'a str, label: &str) -> Option<&'a str> {
        let suffix = format!("[\"{label}\"]");
        diagram
            .lines()
            .find_map(|line| line.trim().strip_suffix(&suffix))
    }

    async fn collect_pr_comment_pages(
        handler: &SveloTools,
        base: &str,
        include_diagram: Option<bool>,
        limit: usize,
    ) -> (String, usize) {
        let mut offset = 0usize;
        let mut pages = 0usize;
        let mut combined = String::new();
        loop {
            let answer = handler
                .pr_comment(Parameters(PrCommentParams {
                    base: Some(base.to_string()),
                    offset: Some(offset),
                    limit: Some(limit),
                    include_diagram,
                    ..Default::default()
                }))
                .await
                .expect("pr_comment succeeds");
            assert!(
                answer.len() <= tools::MAX_RESPONSE_BYTES,
                "page {pages} exceeded 4 KiB budget: {} bytes",
                answer.len()
            );
            let value: Value = serde_json::from_str(&answer).expect("valid JSON");
            assert_eq!(value["status"], "ok");
            for block in value["blocks"].as_array().expect("blocks array") {
                combined.push_str(block.as_str().expect("string block"));
            }
            pages += 1;
            match value["next_offset"].as_u64() {
                Some(next) => {
                    assert!(next as usize > offset, "cursor must advance");
                    offset = next as usize;
                }
                None => break,
            }
        }
        (combined, pages)
    }

    #[test]
    fn pr_comment_schema_and_params_expose_include_diagram_with_default_true() {
        let tools_list = SveloTools::full_router().list_all();
        let tool = tools_list
            .iter()
            .find(|tool| tool.name == "pr_comment")
            .expect("pr_comment tool registered");
        let schema = serde_json::to_value(&tool.input_schema).expect("schema JSON");
        for field in ["path", "base", "offset", "limit", "include_diagram"] {
            assert!(
                schema["properties"].get(field).is_some(),
                "pr_comment schema missing `{field}`: {schema}"
            );
        }

        let default_params: PrCommentParams =
            serde_json::from_value(json!({"base": "HEAD"})).expect("default params");
        assert_eq!(default_params.include_diagram, None);

        let disabled: PrCommentParams =
            serde_json::from_value(json!({"base": "HEAD", "include_diagram": false}))
                .expect("disabled params");
        assert_eq!(disabled.include_diagram, Some(false));

        let explicit = PrCommentParams {
            base: Some("HEAD".into()),
            include_diagram: Some(true),
            ..Default::default()
        };
        assert_eq!(explicit.include_diagram, Some(true));
    }

    #[tokio::test]
    async fn pr_comment_includes_mermaid_diagram_for_new_edge_by_default_and_paginates() {
        let dir = tempdir().unwrap();
        diagram_repo_at(dir.path());
        add_infra_edge(dir.path());
        let handler = SveloTools::new(dir.path().to_path_buf());

        let (default_md, default_pages) = collect_pr_comment_pages(&handler, "HEAD", None, 1).await;
        let (explicit_md, _) = collect_pr_comment_pages(&handler, "HEAD", Some(true), 1).await;
        assert!(default_pages >= 1);
        assert_eq!(
            default_md, explicit_md,
            "omitted include_diagram must match include_diagram=true"
        );
        assert!(
            default_md.contains("### Abhängigkeits-Delta"),
            "{default_md}"
        );
        let diagram = extract_mermaid_block(&default_md)
            .unwrap_or_else(|| panic!("missing mermaid block:\n{default_md}"));
        assert!(diagram.starts_with("flowchart LR\n"), "{diagram}");
        let app_id = mermaid_node_id(diagram, "app").expect("app node");
        let infra_id = mermaid_node_id(diagram, "infra").expect("infra node");
        assert!(
            diagram.contains(&format!("  {app_id} --> {infra_id}")),
            "expected app -> infra edge in Mermaid diagram:\n{diagram}"
        );
        assert!(
            diagram.contains("stroke:#16a34a"),
            "new edge must be styled green:\n{diagram}"
        );
    }

    #[tokio::test]
    async fn pr_comment_include_diagram_false_omits_mermaid_block() {
        let dir = tempdir().unwrap();
        diagram_repo_at(dir.path());
        add_infra_edge(dir.path());
        let handler = SveloTools::new(dir.path().to_path_buf());

        let (with_diagram, _) = collect_pr_comment_pages(&handler, "HEAD", None, 20).await;
        assert!(
            with_diagram.contains("```mermaid"),
            "default pr_comment must include diagram:\n{with_diagram}"
        );

        let (without_diagram, _) =
            collect_pr_comment_pages(&handler, "HEAD", Some(false), 20).await;
        assert!(
            without_diagram.starts_with("## Architektur-Review"),
            "{without_diagram}"
        );
        assert!(
            !without_diagram.contains("```mermaid"),
            "include_diagram=false must omit Mermaid block:\n{without_diagram}"
        );
        assert!(
            !without_diagram.contains("### Abhängigkeits-Delta"),
            "include_diagram=false must omit delta heading:\n{without_diagram}"
        );
    }

    #[tokio::test]
    async fn pr_comment_zero_delta_commit_omits_mermaid_block() {
        let dir = tempdir().unwrap();
        diagram_repo_at(dir.path());
        add_infra_edge(dir.path());
        git(dir.path(), &["add", "-A"]);
        git(
            dir.path(),
            &[
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "add infra edge",
            ],
        );
        let handler = SveloTools::new(dir.path().to_path_buf());

        let (against_prev, _) = collect_pr_comment_pages(&handler, "HEAD~1", None, 20).await;
        assert!(
            against_prev.contains("```mermaid"),
            "non-empty commit delta against HEAD~1 must emit diagram:\n{against_prev}"
        );

        let (zero_delta, _) = collect_pr_comment_pages(&handler, "HEAD", None, 20).await;
        assert!(
            !zero_delta.contains("```mermaid"),
            "0-delta commit must not emit Mermaid block:\n{zero_delta}"
        );
        assert!(
            !zero_delta.contains("### Abhängigkeits-Delta"),
            "0-delta commit must not emit delta heading:\n{zero_delta}"
        );

        let (zero_delta_disabled, _) =
            collect_pr_comment_pages(&handler, "HEAD", Some(false), 20).await;
        assert_eq!(zero_delta, zero_delta_disabled);
    }

    fn write_large_delta_repo(root: &Path) {
        std::fs::write(root.join("svelo.toml"), DIAGRAM_CONFIG).expect("config");
        load_config(None, root).expect("fixture config parses cleanly");
        std::fs::create_dir_all(root.join("src/app")).expect("mkdir app");
        std::fs::write(root.join("src/app/index.ts"), "export const v = 0;\n").expect("app");
        for i in 0..35 {
            let mod_dir = root.join(format!("src/m{i:02}"));
            std::fs::create_dir_all(&mod_dir).expect("mkdir leaf");
            std::fs::write(
                mod_dir.join("leaf.ts"),
                format!("export const v{i} = {i};\n"),
            )
            .expect("leaf");
        }
        git(root, &["init", "--quiet", "--template=", "."]);
        git(root, &["add", "-A"]);
        git(
            root,
            &[
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "base",
            ],
        );
        let imports: String = (0..35)
            .map(|i| format!("import {{ v{i} }} from '../m{i:02}/leaf';\n"))
            .collect();
        let sum: String = (0..35)
            .map(|i| format!("v{i}"))
            .collect::<Vec<_>>()
            .join(" + ");
        std::fs::write(
            root.join("src/app/index.ts"),
            format!("{imports}export const total = {sum};\n"),
        )
        .expect("write 35 imports");
    }

    #[tokio::test]
    async fn pr_comment_large_edge_delta_paginates_within_4kib_and_caps_at_30() {
        let dir = tempdir().unwrap();
        write_large_delta_repo(dir.path());

        let handler = SveloTools::new(dir.path().to_path_buf());
        let (first, pages) = collect_pr_comment_pages(&handler, "HEAD", Some(true), 2).await;
        let (second, _) = collect_pr_comment_pages(&handler, "HEAD", Some(true), 20).await;
        assert_eq!(first, second, "paginated diagram must be deterministic");
        assert!(pages >= 2, "35-edge delta comment must span multiple pages");
        let diagram = extract_mermaid_block(&first)
            .unwrap_or_else(|| panic!("missing mermaid block:\n{first}"));
        let edge_count = diagram
            .lines()
            .filter(|line| line.contains(" --> ") || line.contains(" -.-> "))
            .count();
        assert_eq!(edge_count, 30, "diagram must cap at 30 edges:\n{diagram}");
        assert!(
            first.contains("5 weitere Kanten ausgeblendet (Limit: 30)"),
            "overflow notice missing:\n{first}"
        );
    }

    fn diagram_params(path: Option<&str>, base: &str) -> PrCommentParams {
        PrCommentParams {
            path: path.map(str::to_string),
            base: Some(base.to_string()),
            include_diagram: Some(true),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn pr_comment_rejects_adversarial_paths_symlinks_and_git_refs() {
        let base = tempdir().unwrap();
        let root = base.path().join("root");
        let outside = base.path().join("outside");
        diagram_repo_at(&root);
        diagram_repo_at(&outside);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("escape_link")).unwrap();
            std::os::unix::fs::symlink(outside.join("does_not_exist"), root.join("dangling_link"))
                .unwrap();
        }
        let handler = SveloTools::new(root.clone());
        let outside_str = outside.to_string_lossy().into_owned();
        let mut cases = vec![
            ("path traversal", diagram_params(Some("../outside"), "HEAD")),
            (
                "absolute outside path",
                diagram_params(Some(&outside_str), "HEAD"),
            ),
            (
                "git flag injection",
                diagram_params(None, "--upload-pack=touch pwned"),
            ),
            ("git leading dash", diagram_params(None, "-n1")),
        ];
        #[cfg(unix)]
        {
            cases.push((
                "escaping symlink path",
                diagram_params(Some("escape_link"), "HEAD"),
            ));
            cases.push((
                "dangling symlink path",
                diagram_params(Some("dangling_link"), "HEAD"),
            ));
        }

        for (label, params) in cases {
            let err = handler.pr_comment(Parameters(params)).await.unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::INVALID_PARAMS,
                "{label}: expected INVALID_PARAMS, got {err:?}"
            );
        }
        assert!(
            !root.join("pwned").exists(),
            "git flag injection must never execute external commands"
        );
    }
}
