//! Task-oriented discovery and exact, paginated architecture maps.
use crate::mcp::compact_wire;
use crate::mcp::engineering_tools::EngineeringParams;
use crate::mcp::profile::{McpProfile, McpResponseFormat};
use rmcp::{ErrorData, schemars};
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::{ArchitectureAtlas, core::DEVELOPMENT_PATHS};

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct DevelopmentGuideParams {
    #[serde(flatten)]
    pub page: EngineeringParams,
    /// graph, dsm, calls, services, architecture, assessment, quality or security.
    pub view: Option<String>,
    /// understand, improve or verify. Omit for all routes.
    pub mission: Option<String>,
}
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ArchitectureAtlasParams {
    #[serde(flatten)]
    pub page: EngineeringParams,
    /// Exact graph package/file name. Omit to skip single-package prefixes automatically.
    pub within: Option<String>,
    /// Revision from a previous atlas page. Rejects changed graph/scope; restart at offset 0.
    pub expected_revision: Option<String>,
}
fn routes() -> Vec<Value> {
    let mut list: Vec<Value> = serde_json::from_str(DEVELOPMENT_PATHS).expect("development routes");
    if let Some(dsm) = list.iter_mut().find(|r| r["view"] == "dsm")
        && let Some(tools) = dsm.get_mut("tools").and_then(Value::as_array_mut)
    {
        let pos = tools
            .iter()
            .position(|t| t["name"] == "simulate")
            .unwrap_or(tools.len());
        tools.insert(pos, json!({"name": "suggest_boundaries", "arguments": {}}));
    }
    if let Some(assessment) = list.iter_mut().find(|r| r["view"] == "assessment")
        && let Some(tools) = assessment.get_mut("tools").and_then(Value::as_array_mut)
    {
        tools.insert(
            0,
            json!({
                "name": "preflight",
                "arguments": {},
                "requires_one_of": ["targets", "base", "staged"],
            }),
        );
    }
    list
}
pub fn validate_guide(p: &DevelopmentGuideParams) -> Result<(), ErrorData> {
    crate::mcp::engineering_tools::validate(&p.page)?;
    if p.view
        .as_ref()
        .is_some_and(|view| !routes().iter().any(|r| r["view"] == *view))
    {
        return Err(crate::mcp::tools::invalid_params(
            "Unknown development view",
        ));
    }
    if p.mission
        .as_deref()
        .is_some_and(|m| !matches!(m, "understand" | "improve" | "verify"))
    {
        return Err(crate::mcp::tools::invalid_params(
            "mission must be understand, improve or verify",
        ));
    }
    Ok(())
}
pub fn validate_atlas(p: &ArchitectureAtlasParams) -> Result<(), ErrorData> {
    crate::mcp::engineering_tools::validate(&p.page)?;
    if p.within
        .as_ref()
        .is_some_and(|v| v.is_empty() || v.len() > 1024 || v.contains('\0'))
    {
        return Err(crate::mcp::tools::invalid_params(
            "within must be an exact name of 1..=1024 bytes without NUL",
        ));
    }
    if p.expected_revision
        .as_ref()
        .is_some_and(|v| v.len() != 64 || !v.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(crate::mcp::tools::invalid_params(
            "expected_revision must be 64 hexadecimal characters",
        ));
    }
    Ok(())
}
fn strip_compact_tool_paths(mut tools: Value) -> Value {
    if let Some(items) = tools.as_array_mut() {
        for tool in items {
            if let Some(args) = tool.get_mut("arguments").and_then(Value::as_object_mut) {
                args.remove("path");
                if args.is_empty() {
                    tool.as_object_mut().unwrap().remove("arguments");
                }
            }
        }
    }
    tools
}

fn compact_tools_for_view(
    view: &str,
    root: &std::path::Path,
    format: McpResponseFormat,
) -> (Value, Option<&'static str>) {
    let p = json!(root);
    let tools = match view {
        "graph" => json!([
            {"name":"architecture_atlas","project_scope":"selected_project","arguments":{"path":p}},
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"cycle","path":p},"requires":["id"]},
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"edge","path":p},"requires":["from","to"]}
        ]),
        "dsm" => json!([
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"cuts","path":p},"requires":["id"]},
            {"name":"simulate","project_scope":"selected_project","arguments":{"path":p},"requires_one_of":["ops","cycle_id"]},
            {"name":"verify_brief","project_scope":"selected_project","arguments":{"path":p},"requires_one_of":["brief_path","target_invariants"]}
        ]),
        "calls" => json!([
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"semantic","semantic_kind":"classes","path":p}},
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"semantic","semantic_kind":"calls","path":p}},
            {"name":"change_context","project_scope":"selected_project","arguments":{"path":p},"requires_one_of":["targets","symbols","base"]}
        ]),
        "services" => json!([
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"services","path":p}}
        ]),
        "architecture" => json!([
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"context","path":p}},
            {"name":"validate_plan","project_scope":"selected_project","arguments":{"path":p},"requires":["ops"]}
        ]),
        "assessment" => json!([
            {"name":"preflight","project_scope":"selected_project","arguments":{"path":p},"requires_one_of":["targets","base","staged"]},
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"findings","path":p}},
            {"name":"inspect","project_scope":"selected_project","arguments":{"kind":"finding","path":p},"requires":["id"]},
            {"name":"compare","project_scope":"selected_project","arguments":{"path":p},"requires":["base"]}
        ]),
        "quality" => json!([
            {"name":"check","project_scope":"selected_project","arguments":{"path":p}}
        ]),
        _ => {
            return (
                json!([]),
                Some("Specialized view not in compact profile; use --profile full or the CLI."),
            );
        }
    };
    let tools = if format == McpResponseFormat::Compact {
        strip_compact_tool_paths(tools)
    } else {
        tools
    };
    (tools, None)
}

fn full_tools_for_route(route: &Value, root: &std::path::Path) -> Value {
    let mut tools = route["tools"].clone();
    for tool in tools.as_array_mut().unwrap() {
        tool["project_scope"] = json!("selected_project");
        if tool["arguments"].is_null() {
            tool["arguments"] = json!({});
        }
        tool["arguments"]["path"] = json!(root);
    }
    tools
}

fn guide_metadata(
    run: &crate::mcp::tools::Run,
    profile: McpProfile,
    format: McpResponseFormat,
) -> Value {
    let source_files = run
        .file_graph
        .nodes
        .iter()
        .filter(|n| n.kind == svelo_engine::core::NodeKind::File && !n.name.ends_with("/*"))
        .count();
    match profile {
        McpProfile::Full => json!({
            "profile": "full",
            "project": run.root,
            "source_files": source_files,
            "workflow": [
                {"step":"run bundled pre-edit/pre-PR risk check","tool":"preflight","requires_one_of":["targets","base","staged"]},
                {"step":"understand constraints","tool":"architecture_context"},
                {"step":"inspect a proposed change","tool":"change_context","requires_one_of":["targets","symbols","base"]},
                {"step":"validate planned files, modules and edges before coding","tool":"validate_plan","requires":["ops"]},
                {"step":"select relevant tests","tool":"test_impact","requires":["targets"]},
                {"step":"check after editing and running project tests","tool":"check"},
                {"step":"compare the result","tool":"compare","requires":["base"]}
            ],
            "limitations": "Guidance and static observations, not a successful build or test run. Read source evidence, use project tests, then re-analyze. Unknown or stale evidence is not a pass."
        }),
        McpProfile::Compact => {
            let limitations = if format == McpResponseFormat::Compact {
                "Compact profile; specialized views need --profile full or CLI. Static guidance only."
            } else {
                "Compact profile active: specialized views (sbom, ui_flow, domain_model, runtime_profile, security_findings) require --profile full or the CLI. Guidance and static observations do not replace project tests. Unknown or stale evidence is not a pass."
            };
            json!({
                "profile": "compact",
                "project": run.root,
                "source_files": source_files,
                "workflow": [
                    {"step":"run bundled pre-edit/pre-PR risk check","tool":"preflight","requires_one_of":["targets","base","staged"]},
                    {"step":"understand constraints","tool":"inspect","arguments":{"kind":"context"}},
                    {"step":"inspect a proposed change","tool":"change_context","requires_one_of":["targets","symbols","base"]},
                    {"step":"validate planned files, modules and edges before coding","tool":"validate_plan","requires":["ops"]},
                    {"step":"simulate virtual refactorings or build a brief","tool":"simulate","requires_one_of":["ops","cycle_id"]},
                    {"step":"verify brief invariants after editing","tool":"verify_brief","requires_one_of":["brief_path","target_invariants"]},
                    {"step":"check after editing and running project tests","tool":"check"},
                    {"step":"compare the result","tool":"compare","requires":["base"]}
                ],
                "limitations": limitations
            })
        }
    }
}

#[cfg(test)]
pub fn guide_value(
    run: &crate::mcp::tools::Run,
    p: &DevelopmentGuideParams,
    profile: McpProfile,
) -> Result<Value, ErrorData> {
    guide_value_with_format(run, p, profile, McpResponseFormat::Json)
}

pub fn guide_value_with_format(
    run: &crate::mcp::tools::Run,
    p: &DevelopmentGuideParams,
    profile: McpProfile,
    format: McpResponseFormat,
) -> Result<Value, ErrorData> {
    let q = p.page.query.as_deref().unwrap_or("").to_lowercase();
    let rows: Vec<_> = routes()
        .into_iter()
        .filter(|r| {
            p.view.as_ref().is_none_or(|v| r["view"] == *v)
                && p.mission
                    .as_ref()
                    .is_none_or(|m| r["missions"].as_array().unwrap().iter().any(|v| v == m))
        })
        .map(|r| {
            let view = r["view"].as_str().unwrap_or("");
            let (tools, note) = match profile {
                McpProfile::Full => (full_tools_for_route(&r, &run.root), None),
                McpProfile::Compact => compact_tools_for_view(view, &run.root, format),
            };
            let mut row = json!({
                "view": r["view"],
                "title": r["title"]["en"],
                "purpose": r["help"]["en"],
                "missions": r["missions"],
                "tools": tools,
            });
            if let Some(note) = note {
                row["note"] = json!(note);
            }
            row
        })
        .filter(|r| q.is_empty() || r.to_string().to_lowercase().contains(&q))
        .collect();
    let status = run
        .file_graph
        .semantic
        .as_ref()
        .map(|s| s.status.as_str())
        .unwrap_or("imports_only");
    crate::mcp::engineering_tools::page_with_format(
        status,
        guide_metadata(run, profile, format),
        rows.iter(),
        &p.page,
        Clone::clone,
        format,
    )
}
pub fn atlas_value_with_format(
    atlas: &ArchitectureAtlas,
    p: &ArchitectureAtlasParams,
    format: McpResponseFormat,
) -> Result<Value, ErrorData> {
    if p.expected_revision
        .as_ref()
        .is_some_and(|v| v != &atlas.revision)
    {
        return Err(crate::mcp::tools::invalid_params(
            "Atlas graph/scope changed. Restart at offset 0 without expected_revision.",
        ));
    }
    let mut rows = Vec::new();
    for area in &atlas.areas {
        let mut row = json!(area);
        row["kind"] = json!("area");
        row["node_kind"] = json!(area.kind);
        rows.push(row);
    }
    for edge in &atlas.connections {
        let mut row = json!(edge);
        row["kind"] = json!("connection");
        rows.push(row);
    }
    let q = p.page.query.as_deref().unwrap_or("").to_lowercase();
    let limitations = if format == McpResponseFormat::Compact {
        "Aggregation cycles may differ from file cycles; follow next_offset with revision."
    } else {
        "Cycles belong to this package/file aggregation, not necessarily to individual files. incoming/outgoing count visible area neighbors; external counts count original source connections crossing the selected scope. Unknown evidence counts remain null. No runtime or change-risk prediction. Follow all pages using the same query, scope and revision."
    };
    crate::mcp::engineering_tools::page_with_format(
        &atlas.status,
        json!({"definition":atlas.definition,"revision":atlas.revision,"scope":atlas.scope,"areas":atlas.areas.len(),"connections":atlas.connections.len(),"cycle_groups":atlas.cycle_groups,"external_connections":atlas.external_connections,"limitations":limitations}),
        rows.iter()
            .filter(|r| q.is_empty() || r.to_string().to_lowercase().contains(&q)),
        &p.page,
        |r| {
            let mut row = r.clone();
            if format == McpResponseFormat::Compact {
                compact_wire::compact_atlas_row(&mut row);
            }
            row
        },
        format,
    )
}

pub fn world_value(
    world: &svelo_engine::ArchitectureWorld,
    p: &ArchitectureAtlasParams,
) -> Result<Value, ErrorData> {
    if p.expected_revision
        .as_ref()
        .is_some_and(|r| r != &world.revision)
    {
        return Err(crate::mcp::tools::invalid_params(
            "World evidence changed. Restart at offset 0 without expected_revision.",
        ));
    }
    let query = p.page.query.as_deref().unwrap_or("").to_lowercase();
    crate::mcp::engineering_tools::page(
        &world.status,
        json!({"definition":world.definition,"revision":world.revision,"scope":p.within,"limitations":"Observed maximum source-method complexity, not a complete quality score. File coverage is not class coverage; report/source revision at import is unverified. Missing, stale and ambiguous measurements remain null. Use architecture_atlas for aggregation cycles and architecture_findings for repair evidence."}),
        world.entities.iter().filter(|row| {
            p.within.as_ref().is_none_or(|scope| {
                row.node == *scope
                    || row
                        .node
                        .strip_prefix(scope)
                        .is_some_and(|tail| tail.starts_with('/'))
            }) && (query.is_empty()
                || row.id.to_lowercase().contains(&query)
                || row.node.to_lowercase().contains(&query))
        }),
        &p.page,
        |row| json!(row),
    )
}
