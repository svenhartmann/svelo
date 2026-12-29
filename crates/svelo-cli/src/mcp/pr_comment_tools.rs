//! PR-comment tool for the review dashboard (R32 skeleton, R35 tool).
//!
//! The `pr_comment` tool serves the Markdown body of
//! [`svelo_engine::report::render_pr_comment`] (R25) in pages: the same
//! engine calls the CLI makes for `svelo review --format pr-comment
//! --base <ref>` (R27) — the working-tree run through [`crate::mcp::tools::analyze_run`],
//! the base side through [`svelo_engine::compare_to_ref`] on an isolated
//! base checkout, the decisions through [`svelo_engine::load_register`] —
//! delivered as contiguous line blocks under the same 4 KiB guard as the
//! sibling tools. Read-only: unlike [`crate::mcp::review_decision_tools`] this
//! tool never writes anything; it reads the register, whose writing belongs
//! to R34.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ErrorData, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::report::{append_delta_diagram, render_pr_comment};
use svelo_engine::{collect_review_sources, compare_to_ref, load_register};

use crate::mcp::server::SveloTools;

/// Input of the `pr_comment` tool (R35 + F2: `{ path?, base?, offset?, limit?, include_diagram? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct PrCommentParams {
    /// Project directory inside the MCP server root.
    pub path: Option<String>,
    /// Git commit/ref the comment diffs against; required, like the CLI.
    pub base: Option<String>,
    /// First line block; follow next_offset.
    pub offset: Option<usize>,
    /// 1..=200 line blocks, further bounded by 4 KiB.
    pub limit: Option<usize>,
    /// Append the 1-hop dependency delta Mermaid diagram when non-empty (default: true).
    #[serde(default)]
    pub include_diagram: Option<bool>,
}

/// Consecutive source lines forming one block; blocks are the pagination
/// unit so a page boundary can only fall between rendered lines.
const BLOCK_LINES: usize = 20;

/// Reject out-of-range pages and unsafe Git refs before any analysis runs.
pub fn validate(params: &PrCommentParams) -> Result<(), ErrorData> {
    if !(1..=200).contains(&params.limit.unwrap_or(crate::mcp::server::DEFAULT_LIMIT)) {
        return Err(crate::mcp::tools::invalid_params("limit must be 1..=200"));
    }
    if let Some(base) = params.base.as_deref()
        && !base.is_empty()
        && (base.starts_with('-')
            || base.len() > 1024
            || base.chars().any(|ch| ch.is_whitespace() || ch.is_control()))
    {
        return Err(crate::mcp::tools::invalid_params(
            "base must be a valid Git ref <= 1024 bytes without leading '-', whitespace, or control chars",
        ));
    }
    Ok(())
}

/// Split the rendered Markdown into deterministic, contiguous line blocks:
/// the document is cut after each newline (kept in its line) and chunked into consecutive groups of
/// at most [`BLOCK_LINES`] lines, so concatenating the blocks of all pages
/// in order reproduces the renderer output byte for byte.
fn line_blocks(markdown: &str) -> Vec<String> {
    markdown
        .split_inclusive('\n')
        .collect::<Vec<&str>>()
        .chunks(BLOCK_LINES)
        .map(|chunk| chunk.concat())
        .collect()
}

/// The CLI command that renders the same document in one piece (R27).
fn source_command(params: &PrCommentParams, base: &str) -> String {
    let target = params.path.as_deref().unwrap_or("<pfad>");
    if params.include_diagram == Some(false) {
        format!("svelo review {target} --format pr-comment --base {base} --no-diagram --out")
    } else {
        format!("svelo review {target} --format pr-comment --base {base} --out")
    }
}

/// Build the paginated `pr_comment` answer for one rendered document.
/// Blocks are strings of contiguous lines; a block that cannot fit the
/// 4 KiB budget is replaced by an explicit omission marker on its own page
/// and the cursor still advances past it.
pub fn comment_value(
    markdown: &str,
    base: &str,
    params: &PrCommentParams,
) -> Result<Value, ErrorData> {
    validate(params)?;
    let blocks = line_blocks(markdown);
    let total = blocks.len();
    let offset = params.offset.unwrap_or(0).min(total);
    let mut reply = json!({
        "status": "ok",
        "base": base,
        "source": source_command(params, base),
        "coverage_scope": "Markdown comes from render_pr_comment (R25) over the current working-tree analysis and the compare_to_ref base report computed on an isolated base checkout under the current effective policy — the same engine calls as the CLI (R27). Findings are the High/Medium priority review entries diffed by node name. A missing register is an empty register: 'Keine akzeptierten Risiken registriert.' is a fact, not an error, and nothing is invented for it. The base snapshot carries no git history, so base-side churn evidence is absent. Blocks are contiguous groups of up to 20 lines; concatenating page blocks in order reproduces the document byte for byte (each line keeps its newline).",
        "total_blocks": total, "offset": offset, "returned": 0, "processed": 0,
        "next_offset": null, "truncated": false, "blocks": [],
    });
    let mut processed = 0;
    let mut returned = 0;
    let mut omitted = false;
    for block in blocks
        .into_iter()
        .skip(offset)
        .take(params.limit.unwrap_or(crate::mcp::server::DEFAULT_LIMIT))
    {
        reply["blocks"]
            .as_array_mut()
            .unwrap()
            .push(block.clone().into());
        // Reserve cursor/count space even on the final, largest page.
        if reply.to_string().len() > crate::mcp::tools::MAX_RESPONSE_BYTES - 100 {
            reply["blocks"].as_array_mut().unwrap().pop();
            if processed > 0 {
                break;
            }
            reply["blocks"].as_array_mut().unwrap().push(json!({
                "omitted": true, "index": offset + processed,
                "reason": "Block exceeds response byte budget; run the source command (--out writes .svelo/reports/pr-comment.md) for the complete Markdown"
            }));
            processed += 1;
            omitted = true;
            break;
        }
        returned += 1;
        processed += 1;
    }
    reply["returned"] = returned.into();
    reply["processed"] = processed.into();
    reply["next_offset"] = if offset + processed < total {
        (offset + processed).into()
    } else {
        Value::Null
    };
    reply["truncated"] = (offset > 0 || offset + processed < total || omitted).into();
    Ok(reply)
}

#[tool_router(router = pr_comment_router, vis = "pub(crate)")]
impl SveloTools {
    /// The architecture PR comment against a Git base, paginated (R35).
    #[tool(
        description = "Render the architecture PR comment (R25 renderer) comparing a Git base against the working tree: KPI deltas, High/Medium priority findings new since base and fixed since base, accepted risks from the decision register, and (when include_diagram is omitted or true and module edges changed) a bounded 1-hop Mermaid dependency delta diagram — delivered as contiguous line blocks whose concatenation reproduces the Markdown byte for byte. base is required (a Git commit/ref, like the CLI --base); an unknown ref is rejected as invalid params. Read-only: unlike review_decisions this tool never writes, it only reads the register — a missing register renders as no accepted risks, a fact, not an error, and nothing is invented for it. The base side is analysed on an isolated checkout under the current effective policy (R27), so base-side git churn evidence is absent. Blocks page with offset/limit within 4 KiB; an oversized block is omitted explicitly and the cursor advances. source names the equivalent CLI command for the whole document."
    )]
    pub(crate) async fn pr_comment(
        &self,
        Parameters(params): Parameters<PrCommentParams>,
    ) -> Result<String, ErrorData> {
        validate(&params)?;
        let base = crate::mcp::tools::required_str(&params.base, "base")?;
        let run = crate::mcp::tools::analyze_run(&self.root, params.path.as_deref())?;
        let config = &run.loaded.config;
        // The same pipeline the CLI pr_comment command runs (R27): current
        // priorities over the working tree, base priorities from the
        // isolated comparison checkout, register as annotation only.
        let sources =
            collect_review_sources(&run.root, config, &run.file_graph, &config.review.git_since)
                .map_err(|err| ErrorData::internal_error(format!("review sources: {err}"), None))?;
        let current = svelo_engine::analysis::analyze_review(
            &run.file_graph,
            &run.view,
            &sources,
            &config.review.entry_points,
        )
        .map_err(|err| ErrorData::internal_error(format!("review analysis: {err}"), None))?;
        // User-input problems (unknown ref, no repository) surface as -32602
        // naming the base; the engine already classes them as config errors.
        let comparison = compare_to_ref(&run.root, &run.loaded, &run.file_graph, &run.report, base)
            .map_err(|err| {
                crate::mcp::tools::invalid_params(format!("base comparison for `{base}`: {err}"))
            })?;
        let base_report = comparison.base_review.ok_or_else(|| {
            ErrorData::internal_error(
                "comparison returned no base review report".to_string(),
                None,
            )
        })?;
        let register = load_register(&run.root)
            .map_err(|err| ErrorData::internal_error(format!("review register: {err}"), None))?;
        let mut markdown = render_pr_comment(&base_report, &current, &register);
        if config.rules.has_fitness_rules() {
            let current_fitness = svelo_engine::evaluate_fitness_rules(
                &run.root,
                config,
                &run.file_graph,
                &run.report,
            )
            .map_err(|err| ErrorData::internal_error(format!("fitness rules: {err}"), None))?;
            svelo_engine::report::append_fitness_section(
                &mut markdown,
                &comparison.base_fitness,
                &current_fitness,
                &register,
            );
        }
        if params.include_diagram.unwrap_or(true) && !comparison.edge_delta.is_empty() {
            append_delta_diagram(&mut markdown, &comparison.edge_delta);
        }
        comment_value(&markdown, base, &params).map(|value| value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::server::SveloTools;
    use rmcp::handler::server::wrapper::Parameters;
    use rmcp::model::ErrorCode;

    fn params(offset: Option<usize>, limit: Option<usize>) -> PrCommentParams {
        PrCommentParams {
            offset,
            limit,
            ..Default::default()
        }
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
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

    /// The CLI fixture (R27): base commit with the a/b cycle; the caller
    /// adds the c/d cycle uncommitted so it shows up as new.
    fn repo_with_base_cycle() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("svelo.toml"), "").expect("config");
        std::fs::create_dir(dir.path().join("src")).expect("src");
        std::fs::write(dir.path().join("src/a.ts"), "import './b';\n").expect("a");
        std::fs::write(dir.path().join("src/b.ts"), "import './a';\n").expect("b");
        git(dir.path(), &["init", "--quiet", "--template=", "."]);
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
                "base",
            ],
        );
        dir
    }

    fn add_new_cycle(dir: &std::path::Path) {
        std::fs::write(dir.join("src/c.ts"), "import './d';\n").expect("c");
        std::fs::write(dir.join("src/d.ts"), "import './c';\n").expect("d");
    }

    async fn page(handler: &SveloTools, offset: Option<usize>, limit: Option<usize>) -> Value {
        let answer = handler
            .pr_comment(Parameters(PrCommentParams {
                base: Some("HEAD".into()),
                offset,
                limit,
                ..Default::default()
            }))
            .await
            .unwrap();
        assert!(
            answer.len() <= crate::mcp::tools::MAX_RESPONSE_BYTES,
            "every page must fit the budget"
        );
        let value: Value = serde_json::from_str(&answer).expect("valid JSON");
        assert_eq!(value["status"], "ok");
        assert_eq!(value["base"], "HEAD");
        assert!(
            value["source"]
                .as_str()
                .unwrap()
                .contains("svelo review <pfad> --format pr-comment --base HEAD"),
            "the render command hint must be exact: {}",
            value["source"]
        );
        value
    }

    #[test]
    fn pr_comment_tool_is_registered() {
        let tools = SveloTools::full_router().list_all();
        let tool = tools
            .iter()
            .find(|tool| tool.name == "pr_comment")
            .expect("the PR comment must be discoverable over MCP");
        let schema = serde_json::to_value(&tool.input_schema).unwrap();
        for field in ["path", "base", "offset", "limit", "include_diagram"] {
            assert!(schema["properties"].get(field).is_some(), "missing {field}");
        }
        // No query parameter sneaked in beyond the five spec fields.
        assert_eq!(schema["properties"].as_object().unwrap().len(), 5);
        let description = tool.description.as_deref().unwrap();
        assert!(
            description.to_lowercase().contains("read-only"),
            "the read-only promise must be visible: {description}"
        );
        assert!(
            description.contains("base is required"),
            "the mandatory base must be visible: {description}"
        );
    }

    #[tokio::test]
    async fn missing_base_is_invalid_params_naming_it() {
        let root = tempfile::tempdir().unwrap();
        let handler = SveloTools::new(root.path().into());
        let err = handler
            .pr_comment(Parameters(PrCommentParams::default()))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(err.message.contains("base"), "{err:?}");
        // An empty base is the same user-input error.
        let err = handler
            .pr_comment(Parameters(PrCommentParams {
                base: Some(String::new()),
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        for bad in [params(None, Some(0)), params(None, Some(201))] {
            assert!(validate(&bad).is_err(), "must reject: {bad:?}");
        }
    }

    #[tokio::test]
    async fn unknown_base_is_invalid_params_naming_the_ref() {
        let root = repo_with_base_cycle();
        add_new_cycle(root.path());
        let handler = SveloTools::new(root.path().into());
        let err = handler
            .pr_comment(Parameters(PrCommentParams {
                base: Some("this-ref-does-not-exist".into()),
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS, "{err:?}");
        assert!(err.message.contains("this-ref-does-not-exist"), "{err:?}");
    }

    #[tokio::test]
    async fn diffs_the_new_cycle_and_paginates_within_the_byte_budget() {
        let root = repo_with_base_cycle();
        add_new_cycle(root.path());
        let handler = SveloTools::new(root.path().into());
        let first = page(&handler, None, None).await;
        let total = first["total_blocks"].as_u64().unwrap() as usize;
        assert!(total >= 1);
        assert_eq!(first["returned"], total as u64, "fixture fits one page");
        assert_eq!(first["next_offset"], Value::Null);
        assert_eq!(first["truncated"], false);
        let full = first["blocks"].as_array().unwrap().clone();

        // Page through with one block per page: every page is within the
        // budget (asserted in `page`), the cursor advances to the end, no
        // block repeats and the concatenation is the whole document.
        let mut offset = 0;
        let mut seen = Vec::new();
        let mut unique = std::collections::BTreeSet::new();
        loop {
            let page = page(&handler, Some(offset), Some(1)).await;
            assert_eq!(page["total_blocks"], total as u64);
            assert_eq!(page["returned"], 1);
            let block = page["blocks"][0].as_str().expect("plain block");
            assert!(unique.insert(block.to_string()), "block repeated: {block}");
            seen.push(block.to_string());
            if let Some(next) = page["next_offset"].as_u64() {
                assert!(next as usize > offset, "cursor must advance");
                offset = next as usize;
            } else {
                assert_eq!(offset + 1, total, "last page is the last block");
                break;
            }
        }
        assert_eq!(seen.len(), total);
        assert_eq!(unique.len(), total, "every block appears exactly once");
        let joined = seen.concat();
        assert_eq!(
            joined,
            full.iter().map(|b| b.as_str().unwrap()).collect::<String>(),
            "paging must reproduce the whole document"
        );
        // The R25 renderer sections the CLI golden asserts are present.
        assert!(joined.contains("## Architektur-Review"), "{joined}");
        assert!(
            joined.contains("### Neue Befunde seit base"),
            "the new-finding section is the PR payload: {joined}"
        );
        assert!(
            !joined.contains("Keine neuen Befunde gegenüber base."),
            "the uncommitted c/d cycle must show up as new: {joined}"
        );
        assert!(
            joined.contains("c.ts") && joined.contains("d.ts"),
            "{joined}"
        );

        // A path escaping the server root is rejected before any access.
        let err = handler
            .pr_comment(Parameters(PrCommentParams {
                path: Some("../outside".into()),
                base: Some("HEAD".into()),
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }

    #[tokio::test]
    async fn missing_register_renders_without_accepted_risks() {
        let root = repo_with_base_cycle();
        assert!(
            !root.path().join(".svelo/reviews.json").exists(),
            "fixture has no register"
        );
        let handler = SveloTools::new(root.path().into());
        let value = page(&handler, None, None).await;
        let joined = value["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("### Akzeptierte Risiken"), "{joined}");
        assert!(
            joined.contains("Keine akzeptierten Risiken registriert."),
            "a missing register is an empty register, not an error: {joined}"
        );
    }

    #[test]
    fn concatenated_blocks_reproduce_the_markdown_byte_for_byte() {
        for markdown in [
            (0..45).map(|i| format!("line {i}\n")).collect::<String>(),
            (0..BLOCK_LINES)
                .map(|i| format!("l{i}\n"))
                .collect::<String>(),
            "## a\n\n- b\n\nno trailing newline".to_string(),
        ] {
            let page = comment_value(&markdown, "HEAD", &params(None, Some(200))).unwrap();
            let blocks = page["blocks"].as_array().unwrap();
            assert_eq!(
                page["total_blocks"],
                markdown.lines().count().div_ceil(BLOCK_LINES)
            );
            let joined: String = blocks.iter().map(|b| b.as_str().unwrap()).collect();
            assert_eq!(joined, markdown);
        }
    }

    #[test]
    fn oversized_blocks_omit_explicitly_and_the_cursor_advances() {
        let big = "x".repeat(10_000);
        // A single oversized document: the block is omitted explicitly and
        // as the only record the cursor is exhausted (Null, honestly).
        let page = comment_value(&big, "HEAD", &params(None, Some(1))).unwrap();
        assert!(page.to_string().len() <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        assert_eq!(page["returned"], 0);
        assert_eq!(page["processed"], 1);
        assert_eq!(page["next_offset"], Value::Null);
        assert_eq!(page["truncated"], true);
        assert_eq!(page["blocks"][0]["omitted"], true);
        assert_eq!(page["blocks"][0]["index"], 0);
        assert!(
            page["blocks"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("byte budget")
        );
        // Oversized first, small sibling after: the omitted stub occupies its
        // own page and advances the cursor to the small sibling on the next
        // page. The big line sits inside the first 20-line block, `klein`
        // forms block two.
        let mut first_block = vec![big.clone()];
        first_block.extend((1..BLOCK_LINES).map(|i| format!("z{i}")));
        let doc = format!("{}\nklein", first_block.join("\n"));
        let page = comment_value(&doc, "HEAD", &params(None, Some(2))).unwrap();
        assert!(page.to_string().len() <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        assert_eq!(page["total_blocks"], 2);
        assert_eq!(page["blocks"].as_array().unwrap().len(), 1);
        assert_eq!(page["blocks"][0]["omitted"], true);
        assert_eq!(page["returned"], 0);
        assert_eq!(page["processed"], 1);
        assert_eq!(page["next_offset"], 1);
        assert_eq!(page["truncated"], true);
        let next = comment_value(&doc, "HEAD", &params(Some(1), Some(2))).unwrap();
        assert_eq!(next["blocks"][0], "klein");
        assert_eq!(next["returned"], 1);
        assert_eq!(next["processed"], 1);
        assert_eq!(next["next_offset"], Value::Null);
        // Small first, oversized second: the page ends after what fits and
        // points at the oversized block instead of losing it.
        let small_block = (0..BLOCK_LINES)
            .map(|i| format!("s{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let doc = format!("{small_block}\n{big}");
        let page = comment_value(&doc, "HEAD", &params(None, Some(2))).unwrap();
        assert!(page.to_string().len() <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        assert_eq!(page["returned"], 1);
        assert_eq!(page["processed"], 1);
        assert_eq!(page["blocks"][0], format!("{small_block}\n"));
        assert_eq!(page["next_offset"], 1);
        assert_eq!(page["truncated"], true);
        // Offsets beyond the document clamp to the end without error. The
        // two lines form ONE block (blocks group up to BLOCK_LINES lines),
        // so the end is offset 1.
        let page = comment_value("a\nb", "HEAD", &params(Some(99), Some(1))).unwrap();
        assert_eq!(page["offset"], 1);
        assert_eq!(page["returned"], 0);
        assert_eq!(page["next_offset"], Value::Null);
    }

    #[test]
    fn consecutive_oversized_blocks_stay_within_budget() {
        let block = (0..BLOCK_LINES)
            .map(|i| {
                if i == 0 {
                    "x".repeat(10_000)
                } else {
                    format!("z{i}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let doc = (0..30)
            .map(|_| block.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let page = comment_value(&doc, "HEAD", &params(Some(0), Some(50))).unwrap();
        assert!(page.to_string().len() <= crate::mcp::tools::MAX_RESPONSE_BYTES);
        assert_eq!(page["blocks"].as_array().unwrap().len(), 1);
        assert_eq!(page["blocks"][0]["omitted"], true);
        assert_eq!(page["returned"], 0);
        assert_eq!(page["processed"], 1);
        assert_eq!(page["next_offset"], 1);
        assert_eq!(page["truncated"], true);
    }
}
