//! MCP router wiring, [`ServerHandler`] implementation, and self-instrumentation
//! (ADR 0004 & ADR 0031).
//!
//! Each tool call runs inside a root span named after the tool, with the engine's
//! phase spans below it. Without `SVELO_PROBE=1` the span is inert.

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use svelo_engine::self_trace::{entry_span, tracing::Instrument};

use crate::mcp::profile::{self, McpProfile};
use crate::mcp::server::SveloTools;

impl SveloTools {
    /// Complete Svelo tool surface (`--profile full`, default).
    pub(crate) fn full_router() -> ToolRouter<Self> {
        let mut router = Self::base_router();
        router.merge(Self::base_review_router());
        router.merge(Self::base_engineering_router());
        router.merge(Self::inspect_router());
        router.merge(Self::plan_router());
        router.merge(Self::preflight_router());
        router.merge(Self::brief_router());
        router.merge(Self::review_kpi_router());
        router.merge(Self::review_decision_router());
        router.merge(Self::pr_comment_router());
        router.merge(Self::evaluation_router());
        router.merge(Self::runtime_router());
        router.merge(Self::sbom_router());
        router.merge(Self::ui_flow_router());
        router.merge(Self::access_layers_router());
        router.merge(Self::domain_model_router());
        router.merge(Self::boundary_router());
        router.merge(Self::history_router());
        router.merge(Self::impact_router());
        router.merge(Self::deep_analysis_router());
        #[cfg(feature = "db")]
        router.merge(Self::db_router());
        router
    }

    /// Compact agent-loop tool surface (`--profile compact`, ADR 0031).
    pub(crate) fn compact_router() -> ToolRouter<Self> {
        let mut router = Self::base_router();
        router.merge(Self::base_review_router());
        router.merge(Self::base_engineering_router());
        router.merge(Self::inspect_router());
        router.merge(Self::plan_router());
        router.merge(Self::preflight_router());
        router.merge(Self::brief_router());
        profile::filter_compact_router(router)
    }

    pub(crate) fn active_router(&self) -> ToolRouter<Self> {
        match self.profile {
            McpProfile::Full => Self::full_router(),
            McpProfile::Compact => Self::compact_router(),
        }
    }
}

impl ServerHandler for SveloTools {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let router = self.active_router();
        let tcc = ToolCallContext::new(self, request, context);
        router.call(tcc).await
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.active_router().list_all(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.active_router().get(name).cloned()
    }

    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(profile::instructions(self.profile).into());
        info
    }
}

/// The served handler: [`SveloTools`] with a request span per tool call.
pub(crate) struct Traced(pub(crate) SveloTools);

impl ServerHandler for Traced {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let tools = self.0.clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let span = entry_span(&request.name);
            handle.block_on(tools.call_tool(request, context).instrument(span))
        })
        .await
        .map_err(|err| ErrorData::internal_error(format!("tool worker failed: {err}"), None))?
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.0.list_tools(request, context).await
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.0.get_tool(name)
    }

    fn get_info(&self) -> ServerConfig {
        self.0.get_info()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn traced_preserves_compact_profile_tools_and_instructions() {
        let traced = Traced(SveloTools::with_profile(
            PathBuf::from("."),
            McpProfile::Compact,
        ));
        assert!(traced.get_tool("inspect").is_some());
        assert!(traced.get_tool("preflight").is_some());
        assert!(traced.get_tool("validate_plan").is_some());
        assert!(traced.get_tool("sbom").is_none());
        let instructions = traced.get_info().instructions.expect("instructions");
        assert!(instructions.contains("--profile full"));
    }
}
