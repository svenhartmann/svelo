//! `svelo-report` — L1: serialization of `svelo_core::Report` and
//! `svelo_core::Graph` into all output formats. The canonical JSON
//! format (T18) lives in [`json`], the compact plain-text format (T19) in
//! [`text`], and the graph visualizations (T20) — a mermaid `flowchart`
//! and a Graphviz `digraph` — in [`mermaid`] and [`dot`]; the dependency
//! structure matrix (T38) lives in [`dsm`]; the interchange
//! formats (T34) — GraphML and GEXF — in [`graphml`] and [`gexf`]; the
//! architecture PR comment
//! renders in [`pr_comment`]; the remaining
//! formats land in later tasks.

mod arc42;
mod arc42_adr;
#[cfg(test)]
mod arc42_adr_tests;
mod arc42_blocks;
mod arc42_chapters;
mod arc42_data;
mod arc42_diagrams;
mod arc42_errors;
pub mod arc42_file;
mod arc42_goals;
mod arc42_quality;
mod arc42_security;
#[cfg(test)]
mod arc42_security_tests;
mod arc42_text;
mod architecture_doc;
pub mod ascii;
mod asciidoc;
mod docx;
mod dot;
mod dsm;
mod gexf;
mod graphml;
mod html_report;
mod html_report_payload;
#[cfg(test)]
mod html_report_tests;
mod impact;
#[cfg(test)]
mod impact_tests;
mod json;
mod mermaid;
pub mod package_map;
mod pr_comment;
mod pr_comment_diagram;
#[cfg(test)]
mod pr_comment_diagram_tests;
mod render;
mod share_report;
mod structurizr;
#[cfg(test)]
mod test_graphs;
mod text;
#[cfg(test)]
mod text_tests;

pub use arc42::{
    Arc42Blocks, Arc42Chapter, Arc42Context, Arc42Document, Arc42Inputs, render_arc42,
};
pub use arc42_diagrams::{
    class_sequence, mermaid as diagram_mermaid, place as diagram_place,
    plantuml as diagram_plantuml, section as diagram_section, strip as diagram_strip,
};
pub use architecture_doc::render_architecture_doc;
pub use asciidoc::markdown_to_asciidoc;
pub use docx::markdown_to_docx;
pub use dot::to_dot;
pub use dsm::{to_dsm_json, to_dsm_text};
pub use gexf::to_gexf;
pub use graphml::to_graphml;
pub use html_report::{
    escape_html_text, escape_json_for_script, render_html_report, render_html_report_with_budget,
    render_payload,
};
pub use html_report_payload::{
    HTML_REPORT_SCHEMA_VERSION, HtmlBudget, HtmlContractChange, HtmlContractsInput, HtmlCycle,
    HtmlDataContract, HtmlDatastore, HtmlDatastoreUsage, HtmlDsm, HtmlDsmCell, HtmlEvidenceGap,
    HtmlFinding, HtmlGraph, HtmlGraphEdge, HtmlGraphNode, HtmlGraphqlLink, HtmlGraphqlSummary,
    HtmlMeta, HtmlOpenApiSummary, HtmlQualityFinding, HtmlQualityScan, HtmlReportInput,
    HtmlReportPayload, HtmlReview, HtmlReviewPriority, HtmlScans, HtmlSecurityConfigFinding,
    HtmlSecurityScan, HtmlSecurityVuln, HtmlServiceDep, HtmlServiceItem, HtmlServiceProject,
    HtmlServiceTable, HtmlServices, HtmlTruncation, build_payload,
};
pub use impact::{to_impact_json, to_impact_mermaid, to_impact_text};
pub use json::to_json;
pub use mermaid::to_mermaid;
pub use pr_comment::{
    append_delta_diagram, append_fitness_section, append_quality_goal_section, render_pr_comment,
};
pub use pr_comment_diagram::{DEFAULT_MAX_DELTA_EDGES, EdgeDelta, render_delta_mermaid};
pub use share_report::{ShareReport, render_share_report};
pub use structurizr::{C4Components, to_structurizr};
pub use text::to_text;

#[cfg(test)]
mod reexport_tests {
    #[test]
    fn crate_root_reexports_append_quality_goal_section() {
        let _: fn(
            &mut String,
            &[svelo_core::Finding],
            &[svelo_core::Finding],
            &svelo_core::ReviewRegister,
        ) = super::append_quality_goal_section;
    }
}
