//! Export of the views, as the web viewer's "Share & export" menu
//! (`viewer_export.js`): JSON data with evidence, Markdown with a Mermaid
//! graph, the arc42 document, an SVG diagram, a PNG image and the file
//! that holds them. Independent of Slint and of the views' state: every
//! function takes engine reports or the plain input structs below, so the
//! views can change without changing the export.
//!
//! ```ignore
//! let snapshot = export::graph_snapshot(&input);          // or services_snapshot, …
//! let name = export::file_name(View::Graph, Format::Markdown); // "svelo-graph.md"
//! export::write(&dir.join(name), snapshot.markdown().as_bytes())?;
//! ```
//!
//! The data a view shows maps onto the inputs as follows (by the
//! integrator, in the view's `*_ui.rs`):
//!
//! - Graph tab ([`GraphInput`]): one [`GraphNode`] per drawn row of the
//!   `TreeView` (`tree.nodes[row.node].name`, `kind` "file" or "module" from
//!   `TreeNode::file`), one [`GraphEdge`] per shown link (`view.shown(..)`:
//!   `weight` → `count`, `cyclic`, `refs` → `evidence`). The scope figures
//!   are those of the KPI row: `scope_rows().len()`, `links.len()`,
//!   `cycle_groups`, `acd(..)`. For the SVG see [`svg`].
//! - Matrix tab: the same input with `matrix: true` and every scope row
//!   and link (the web exports the complete matrix scope).
//! - Services tab: the document's `ServiceTopology` and [`ServiceFilters`].
//! - Security tab: the saved `SecurityReport` and [`SecurityFilters`].
//! - Quality tab: the reports of `quality_ui::inputs::Inputs` ([`QualityInput`]).
//! - Calls tab: `calls_ui::export_input` ([`CallsInput`]).
//! - Architecture tab: `svelo_engine::analyze_target_architecture`
//!   ([`architecture_snapshot`]) and the arc42 document ([`arc42`]).

mod architecture;
mod calls;
mod cells;
mod file;
mod graph;
mod image;
mod impact;
mod markdown;
mod quality;
mod security;
mod services;
mod snapshot;
mod svg;

pub use architecture::architecture_snapshot;
pub use calls::{CallCycle, CallEdge, CallRank, CallsInput, calls_snapshot};
pub use file::write;
pub use graph::{GraphEdge, GraphFilters, GraphInput, GraphNode, graph_snapshot};
pub use image::{Rect, png};
pub use impact::{impact_json, impact_markdown};
pub use quality::{QualityFilters, QualityInput, quality_snapshot};
pub use security::{SecurityFilters, security_snapshot};
pub use services::{ServiceFilters, services_snapshot};
pub use snapshot::Snapshot;
pub use svg::{Diagram, DiagramBox, DiagramEdge, EdgeKind, Theme, svg};

use std::path::Path;

use svelo_engine::AnalysisRun;

impl Snapshot {
    /// `exportMarkdown(snapshot)`: by kind, as the web viewer. It lives
    /// here because it dispatches to every view's renderer.
    pub fn markdown(&self) -> String {
        let lines = match self.kind() {
            "security" => security::markdown(&self.0),
            "quality" => quality::markdown(&self.0),
            _ => markdown::graph_like(&self.0),
        };
        lines.join("\n") + "\n"
    }
}

/// A view that can be exported; its name is the web viewer's workspace id
/// (`ui.workspace`), which the file name and the `workspace` filter use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Graph,
    Matrix,
    Services,
    Security,
    Quality,
    Architecture,
    Calls,
    Impact,
}

impl View {
    pub fn workspace(self) -> &'static str {
        match self {
            View::Graph => "graph",
            View::Matrix => "dsm",
            View::Services => "services",
            View::Security => "security",
            View::Quality => "quality",
            View::Architecture => "architecture",
            View::Calls => "calls",
            View::Impact => "impact",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Markdown,
    Json,
    Svg,
    Png,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Markdown => "md",
            Format::Json => "json",
            Format::Svg => "svg",
            Format::Png => "png",
        }
    }
}

/// `svelo-<workspace>.<ext>`, the web viewer's download name.
pub fn file_name(view: View, format: Format) -> String {
    format!("svelo-{}.{}", view.workspace(), format.extension())
}

/// The file type of the arc42 export (ADR 0013): the Markdown of
/// `doc --arc42`, or that Markdown as AsciiDoc or Word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arc42Format {
    Markdown,
    Asciidoc,
    Docx,
}

impl Arc42Format {
    pub fn extension(self) -> &'static str {
        match self {
            Arc42Format::Markdown => "md",
            Arc42Format::Asciidoc => "adoc",
            Arc42Format::Docx => "docx",
        }
    }

    /// The file content of the arc42 `markdown`.
    pub fn bytes(self, markdown: String) -> Vec<u8> {
        use svelo_engine::report::{markdown_to_asciidoc, markdown_to_docx};
        match self {
            Arc42Format::Markdown => markdown.into_bytes(),
            Arc42Format::Asciidoc => markdown_to_asciidoc(&markdown).into_bytes(),
            Arc42Format::Docx => markdown_to_docx(&markdown),
        }
    }
}

/// The arc42 file name: `arc42.md`, or `arc42-05.md` for one chapter.
pub fn arc42_file_name(chapter: Option<u8>, format: Arc42Format) -> String {
    let ext = format.extension();
    match chapter {
        Some(n) => format!("arc42-{n:02}.{ext}"),
        None => format!("arc42.{ext}"),
    }
}

/// The arc42 document as `svelo doc --arc42 --format …` exports it:
/// the project's arc42 text, found as the editor finds it, with current
/// generated blocks and diagrams (`Arc42Files::markdown`); the generated
/// document if the project has none.
pub fn arc42(
    root: &Path,
    run: &AnalysisRun,
    chapter: Option<u8>,
    lang: svelo_engine::core::DocLang,
) -> Result<String, String> {
    let mut config = run.config.clone();
    config.arc42.lang = lang;
    let doc = svelo_engine::arc42_document(root, &config, &run.graph, &run.report)
        .map_err(|e| e.to_string())?;
    svelo_engine::arc42_file::Arc42Files::open(root, config.arc42.diagram_format)?
        .markdown(&doc, chapter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_follow_the_web_viewer() {
        assert_eq!(file_name(View::Graph, Format::Markdown), "svelo-graph.md");
        assert_eq!(file_name(View::Matrix, Format::Json), "svelo-dsm.json");
        assert_eq!(file_name(View::Services, Format::Svg), "svelo-services.svg");
        assert_eq!(file_name(View::Quality, Format::Png), "svelo-quality.png");
        assert_eq!(arc42_file_name(None, Arc42Format::Markdown), "arc42.md");
        assert_eq!(
            arc42_file_name(Some(5), Arc42Format::Markdown),
            "arc42-05.md"
        );
        assert_eq!(arc42_file_name(None, Arc42Format::Asciidoc), "arc42.adoc");
        assert_eq!(arc42_file_name(None, Arc42Format::Docx), "arc42.docx");
    }

    /// The same text as the CLI export: the generated document for a
    /// project without arc42 text, else that text with its own words.
    #[test]
    fn arc42_matches_the_cli_document() {
        let fixture = crate::config_editor::tests::fixture("ts-cyclic");
        let root = fixture.path().to_path_buf();
        let loaded = svelo_engine::load_config(None, &root).expect("config");
        let run = svelo_engine::analyze_run_quiet(&root, &loaded, svelo_engine::Level::Module)
            .expect("analysis");
        let text = arc42(&root, &run, None, Default::default()).expect("arc42");
        let doc = svelo_engine::arc42_document(&root, &run.config, &run.graph, &run.report)
            .expect("document");
        assert_eq!(text, doc.markdown(None), "the fixture has no arc42 text");
        let chapter = arc42(&root, &run, Some(5), Default::default()).expect("chapter 5");
        assert!(chapter.len() < text.len());
        let adoc = Arc42Format::Asciidoc.bytes(text.clone());
        assert!(
            adoc.starts_with(b"= arc42"),
            "the AsciiDoc of the same text"
        );
        assert!(
            Arc42Format::Docx.bytes(text.clone()).starts_with(b"PK"),
            "a .docx package"
        );
        // A project of its own with its own arc42 text in docs/.
        let copy = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            copy.path().join("a.ts"),
            "import './b';
",
        )
        .expect("a.ts");
        std::fs::write(
            copy.path().join("b.ts"),
            "export const b=1;
",
        )
        .expect("b.ts");
        let loaded = svelo_engine::load_config(None, copy.path()).expect("config");
        let run =
            svelo_engine::analyze_run_quiet(copy.path(), &loaded, svelo_engine::Level::Module)
                .expect("analysis");
        let own = arc42(copy.path(), &run, None, Default::default())
            .expect("arc42")
            .replace(
                "<!-- Add your own explanations for chapter 5 here. -->",
                "Our own building blocks.",
            );
        std::fs::create_dir(copy.path().join("docs")).expect("docs");
        std::fs::write(copy.path().join("docs/arc42.md"), own).expect("write");
        let exported = arc42(copy.path(), &run, None, Default::default()).expect("arc42");
        assert!(exported.contains("Our own building blocks."), "{exported}");
    }
}
