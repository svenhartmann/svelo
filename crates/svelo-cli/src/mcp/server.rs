//! The MCP server handle every tool module implements methods on.

use std::collections::BTreeMap;
use std::path::PathBuf;

use rmcp::ErrorData;
use serde_json::{Value, json};

use crate::mcp::compact_wire;
use crate::mcp::profile::{McpProfile, McpResponseFormat};

/// Default page size for [`cycles_list`] (Kap. 10.1: „limit (Default 20)").
pub const DEFAULT_LIMIT: usize = 20;
/// The MCP tool handler bound to one project root, tool-surface profile, and response format.
#[derive(Debug, Clone)]
pub struct SveloTools {
    pub(crate) root: PathBuf,
    pub(crate) profile: McpProfile,
    pub(crate) response_format: McpResponseFormat,
}
impl SveloTools {
    /// Bind the tools to `root` using the backward-compatible [`McpProfile::Full`]
    /// surface (the project analysed when a tool does not override the path).
    #[cfg(test)]
    pub fn new(root: PathBuf) -> Self {
        Self::with_options(root, McpProfile::Full, McpResponseFormat::Json)
    }

    /// Bind the tools to `root` with an explicit [`McpProfile`] and its default response format.
    #[cfg(test)]
    pub fn with_profile(root: PathBuf, profile: McpProfile) -> Self {
        Self::with_options(root, profile, profile.default_response_format())
    }

    /// Bind the tools to `root` with explicit [`McpProfile`] and [`McpResponseFormat`].
    pub fn with_options(
        root: PathBuf,
        profile: McpProfile,
        response_format: McpResponseFormat,
    ) -> Self {
        Self {
            root,
            profile,
            response_format,
        }
    }

    /// The active MCP tool-surface profile.
    #[cfg(test)]
    pub fn profile(&self) -> McpProfile {
        self.profile
    }

    /// The active MCP response format.
    #[cfg(test)]
    pub fn response_format(&self) -> McpResponseFormat {
        self.response_format
    }

    /// Serialize a JSON response, applying compact wire stripping when enabled.
    pub(crate) fn finish_json(&self, mut value: Value) -> String {
        if self.response_format == McpResponseFormat::Compact {
            compact_wire::compact_value(&mut value);
        }
        value.to_string()
    }

    /// Compact an already-serialized JSON response string when compact mode is active.
    pub(crate) fn finish_json_str(&self, raw: String) -> String {
        if self.response_format != McpResponseFormat::Compact {
            return raw;
        }
        match serde_json::from_str::<Value>(&raw) {
            Ok(value) => self.finish_json(value),
            Err(_) => raw,
        }
    }
}

pub(crate) fn insight_error(error: impl std::fmt::Display) -> ErrorData {
    ErrorData::invalid_params(error.to_string(), None)
}

/// Attach `packs`, resolved `pack_mapping`, `pack_overrides`, and `custom_rules`
/// to an MCP `config_view` response when fitness rules or packs are configured.
pub(crate) fn attach_fitness_config(out: &mut Value, rules: &svelo_engine::core::RulesConfig) {
    if !rules.packs.is_empty() {
        out["packs"] = json!(rules.packs);
        let mut resolved = serde_json::Map::new();
        for spec in &rules.packs {
            if let Ok(pack) = svelo_engine::core::resolve_pack(spec) {
                let slots: BTreeMap<&str, Vec<String>> = pack
                    .slots
                    .iter()
                    .map(|s| {
                        (
                            s.name,
                            svelo_engine::effective_slot_globs(pack, s.name, &rules.pack_mapping),
                        )
                    })
                    .collect();
                resolved.insert(pack.name.to_string(), json!(slots));
            }
        }
        out["pack_mapping"] = Value::Object(resolved);
    }
    if !rules.pack_overrides.is_empty() {
        out["pack_overrides"] = json!(rules.pack_overrides);
    }
    if !rules.custom.is_empty() {
        let summaries: Vec<Value> = rules
            .custom
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "kind": r.kind.map_or("unknown", |k| k.as_str()),
                    "severity": format!("{:?}", r.severity).to_ascii_lowercase(),
                    "message": r.message,
                })
            })
            .collect();
        out["custom_rules"] = Value::Array(summaries);
    }
    if !rules.cypher.is_empty() {
        let cypher: Vec<Value> = rules
            .cypher
            .iter()
            .map(|r| {
                let on_unmeasured = r
                    .on_unmeasured
                    .map(|mode| format!("{mode:?}").to_ascii_lowercase())
                    .unwrap_or_else(|| "report".to_string());
                json!({
                    "id": r.id,
                    "severity": format!("{:?}", r.severity).to_ascii_lowercase(),
                    "message": r.message,
                    "query": r.query,
                    "rich_graph": r.rich_graph,
                    "on_unmeasured": on_unmeasured,
                })
            })
            .collect();
        out["cypher_rules"] = Value::Array(cypher);
    }
}

/// Attach deep-analysis configuration details (`store`, `review.hotspot_thresholds`,
/// and `services`) to an MCP `config_view` response when configured or selected.
pub(crate) fn attach_deep_config(
    out: &mut Value,
    config: &svelo_engine::core::Config,
    report: &svelo_engine::core::Report,
    section: Option<&str>,
) {
    let store_declared =
        report.config.get("store") == Some(&svelo_engine::core::ConfigSource::Declared);
    if matches!(section, Some("store"))
        || (section.is_none()
            && (config.store.rich_sync || config.store.sync_on_check || store_declared))
    {
        out["store"] = json!({
            "db": config.store.db,
            "sync_on_check": config.store.sync_on_check,
            "rich_sync": config.store.rich_sync,
        });
    }
    if matches!(section, None | Some("review"))
        && let Some(thresholds) = &config.review.hotspot_thresholds
    {
        out["hotspot_thresholds"] = json!(thresholds);
    }
    if matches!(section, Some("services")) || (section.is_none() && !config.services.is_empty()) {
        out["services"] = json!({
            "shared_libraries": config.services.shared_libraries,
            "module_mappings": config.services.module_mappings,
        });
    }
}

/// Map the optional `level` string to an engine [`svelo_engine::Level`].
pub(crate) fn parse_level(level: Option<&str>) -> Result<svelo_engine::Level, ErrorData> {
    match level.unwrap_or("module") {
        "module" => Ok(svelo_engine::Level::Module),
        "file" => Ok(svelo_engine::Level::File),
        other => Err(ErrorData::invalid_params(
            format!("unknown level {other:?}: expected \"module\" or \"file\""),
            None,
        )),
    }
}
