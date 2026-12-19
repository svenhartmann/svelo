//! The arc42 diagram catalogue (ADR 0006): every diagram the document can
//! show, with a stable id, and the shown ones written into their chapter
//! as Mermaid or PlantUML (`[arc42]` in `svelo.toml`).

mod context;
mod failures;
mod flows;
mod layers;
mod maps;
mod recorded;
mod render;
mod scenarios;
pub use scenarios::class_sequence;
mod sequences;
mod services;
#[cfg(test)]
mod services_growth_tests;

use svelo_core::{Arc42Config, Diagram, DiagramFormat};

use crate::arc42_blocks::{Arc42Inputs, Blocks};

pub(crate) use flows::kind as resilience_kind;
pub use render::{mermaid, plantuml};

/// The catalogue of `input`; shown diagrams are put at the start of
/// their chapter's text (`(number, markdown)`).
pub(crate) fn add<'c>(
    chapters: impl Iterator<Item = (u8, &'c mut String)>,
    input: &Arc42Inputs<'_>,
) -> Vec<Diagram> {
    let mut diagrams = catalogue(input);
    place(chapters, &mut diagrams, &input.config.arc42);
    diagrams
}

/// The one placement rule of every writer (CLI, desktop): the diagrams
/// `choice` shows open their chapter, in catalogue order; sections of the
/// `diagrams` a chapter already starts with are replaced, and each
/// diagram's `shown` follows `choice`.
pub fn place<'c>(
    chapters: impl Iterator<Item = (u8, &'c mut String)>,
    diagrams: &mut [Diagram],
    choice: &Arc42Config,
) {
    let format = choice.diagram_format;
    for (number, markdown) in chapters {
        let mine = || diagrams.iter().filter(|d| d.chapter == number);
        let text = strip(markdown, mine(), format);
        let mut prefix: String = mine()
            .filter(|d| choice.shows(&d.id))
            .map(|d| section(d, format))
            .collect();
        prefix.push_str(&text);
        *markdown = prefix;
    }
    for d in diagrams {
        d.shown = choice.shows(&d.id);
    }
}

/// `text` without the generated sections of the shown `diagrams`.
pub fn strip<'d>(
    text: &str,
    diagrams: impl IntoIterator<Item = &'d Diagram>,
    format: DiagramFormat,
) -> String {
    diagrams
        .into_iter()
        .filter(|d| d.shown)
        .fold(text.to_string(), |t, d| {
            t.replacen(&section(d, format), "", 1)
        })
}

/// One diagram as a Markdown section: heading, note, fenced source.
pub fn section(d: &Diagram, format: DiagramFormat) -> String {
    let (lang, source) = match format {
        DiagramFormat::Mermaid => ("mermaid", mermaid(d)),
        DiagramFormat::Plantuml => ("plantuml", plantuml(d)),
    };
    format!(
        "### {}\n\n{}\n\n```{lang}\n{source}```\n\n",
        d.title, d.note
    )
}

/// All diagrams of the project, in chapter order.
fn catalogue(input: &Arc42Inputs<'_>) -> Vec<Diagram> {
    let blocks = Blocks::new(
        input.source_graph,
        input.config,
        input.services,
        input.source_paths,
        input.blocks,
        input.lang,
    );
    let l = input.lang;
    let maps = maps::Maps::new(input);
    let mut out = maps.overview();
    if !blocks.labels.is_empty() {
        // Service flows describe a service system's runtime; method-level
        // scenarios only where there are none.
        let flows = flows::diagrams(l, input.services);
        if flows.is_empty() {
            out.extend(scenarios::diagrams(
                l,
                &blocks,
                input.source_graph,
                input.calls,
            ));
        }
        out.extend(flows);
        out.extend(failures::diagrams(l, input.services));
        out.extend(layers::diagram(l, &blocks, input.config, input.blocks));
    }
    let system = std::path::Path::new(&input.view.root)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("System");
    out.extend(context::diagram(
        l,
        system,
        &input.blocks.context,
        input.services,
    ));
    out.extend(services::diagrams(l, input.services));
    out.extend(sequences::diagrams(l, input.services));
    if let Some(runtime) = &input.blocks.runtime {
        out.extend(recorded::diagrams(l, runtime));
    }
    out.extend(maps.levels());
    out.sort_by_key(|d| d.chapter);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc42_blocks::Arc42Blocks;
    use std::collections::BTreeMap;
    use svelo_core::{CallAnalysis, Config, Report, ServiceTopology};

    /// p0 ↔ p1 (a cycle) and p1 → p2.
    /// The catalogue and the 12 chapter texts it opens.
    fn render(config: &Config) -> (Vec<Diagram>, Vec<String>) {
        let mut builder = svelo_core::GraphBuilder::new();
        let f: Vec<_> = (0..3)
            .map(|i| builder.ensure_path(&format!("org/demo/p{i}/S.java"), Some("java")))
            .collect();
        for (a, b) in [(0, 1), (1, 0), (1, 2)] {
            let r = svelo_core::Ref {
                file: "x".into(),
                line: 1,
                raw: "import".into(),
            };
            builder.edge(f[a], f[b], r).unwrap();
        }
        let graph = builder.build("test".into());
        let report: Report = serde_json::from_value(serde_json::json!({
            "schema_version":1,"summary":{"nodes":0,"edges":0,"sccs":0,"largest_scc":0,"layer_violations":0,"status":"pass"},
            "findings":[],"metrics":{}
        }))
        .unwrap();
        let mut chapters = vec![String::new(); 12];
        let text = chapters
            .iter_mut()
            .enumerate()
            .map(|(i, m)| (i as u8 + 1, m));
        let diagrams = add(
            text,
            &Arc42Inputs {
                source_graph: &graph,
                view: &graph,
                report: &report,
                config,
                calls: &CallAnalysis::default(),
                services: &ServiceTopology::default(),
                insights: &serde_json::json!({}),
                source_paths: &BTreeMap::new(),
                blocks: &Arc42Blocks::default(),
                goals: &[],
                lang: svelo_core::DocLang::De,
            },
        );
        (diagrams, chapters)
    }

    #[test]
    fn shown_diagrams_open_their_chapter_and_cycles_reach_chapter_11() {
        let (diagrams, chapters) = render(&Config::default());
        let ids: Vec<&str> = diagrams.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["building-blocks", "cycles"]);
        assert!(chapters[4].starts_with("### Paketübersicht\n"));
        let cycles = &diagrams[1];
        assert_eq!(cycles.relations.len(), 2, "only the cycle p0 ↔ p1");
        assert!(chapters[10].contains("```mermaid\nflowchart LR"));
        assert!(chapters[10].contains("class e"));
    }

    #[test]
    fn hidden_ids_stay_in_the_catalogue_but_leave_the_document() {
        let mut config = Config::default();
        config.arc42.hidden_diagrams = vec!["building-blocks".into(), "unknown".into()];
        let (diagrams, chapters) = render(&config);
        assert!(!diagrams[0].shown && diagrams[1].shown);
        assert!(!chapters[4].contains("```mermaid"));
        assert!(chapters[10].contains("```mermaid"));
    }

    #[test]
    fn listed_package_map_levels_join_their_chapter() {
        let mut config = Config::default();
        config.arc42.shown_diagrams = vec![
            "building-blocks@org/demo".into(),
            "cycles@org/demo".into(),
            "cycles@nope".into(),
        ];
        let (diagrams, chapters) = render(&config);
        let ids: Vec<&str> = diagrams.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "building-blocks",
                "building-blocks@org/demo",
                "cycles",
                "cycles@org/demo"
            ]
        );
        let level = &diagrams[1];
        let names: Vec<&str> = level.elements.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["p0", "p1", "p2"], "the packages inside org/demo");
        assert_eq!(level.relations.len(), 3);
        assert!(level.shown && level.title.ends_with("org/demo"));
        assert_eq!(diagrams[3].relations.len(), 2, "only the cycle p0 ↔ p1");
        assert!(chapters[4].contains(&section(level, DiagramFormat::Mermaid)));
    }

    #[test]
    fn plantuml_format_writes_plantuml_blocks() {
        let mut config = Config::default();
        config.arc42.diagram_format = DiagramFormat::Plantuml;
        let md = &render(&config).1[4];
        assert!(md.contains("```plantuml\n@startuml\n"), "{md}");
        assert!(md.contains("-[#d33]-> e1 : 1 Quellverbindung"), "{md}");
        assert!(!md.contains("```mermaid"));
    }
}
