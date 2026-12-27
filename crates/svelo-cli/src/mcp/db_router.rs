//! `db`-feature-gated MCP router for `graph_query` (Kap. 8/10.2, T33).
//!
//! rmcp's `#[tool_router]` references every `#[tool]` fn of its impl block
//! unconditionally, so a `cfg`-ed method would break the generated router; a
//! dedicated `#[cfg(feature = "db")]` module and `ToolRouter::merge` in
//! `SveloTools::full_router` keep the tool genuinely unregistered in slim
//! builds.

use rmcp::ErrorData;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

use crate::mcp::db_tools;
use crate::mcp::server::SveloTools;

#[tool_router(router = db_router, vis = "pub(crate)")]
impl SveloTools {
    /// Read-only openCypher query against the graph-DB mirror
    /// (Kap. 8/10.2 `graph_query`).
    #[tool(
        description = "Run one read-only openCypher statement (MATCH/RETURN) against the graph-DB mirror written by `svelo db sync`, through the query guard; {path?, cypher, limit?, db?}, db defaults to <path>/.svelo/graph.db. Example: {\"cypher\": \"MATCH (m:module) RETURN m.name LIMIT 5\"}."
    )]
    pub(crate) async fn graph_query(
        &self,
        Parameters(params): Parameters<db_tools::GraphQueryParams>,
    ) -> Result<String, ErrorData> {
        db_tools::graph_query(&self.root, params)
    }
}
