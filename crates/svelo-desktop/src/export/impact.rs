//! Export of the on-demand Cross-Layer Impact Inspector (ADR 0028):
//! Markdown with embedded Mermaid flowchart and canonical JSON with evidence.

use svelo_engine::core::ImpactReport;
use svelo_engine::report::{to_impact_json, to_impact_mermaid, to_impact_text};

/// Markdown summary followed by the deterministic Mermaid flowchart.
pub fn impact_markdown(report: &ImpactReport) -> String {
    let text = to_impact_text(report);
    let mermaid = to_impact_mermaid(report);
    let mut out = String::with_capacity(text.len() + mermaid.len() + 64);
    out.push_str("# Cross-Layer Impact Analysis\n\n");
    out.push_str(&text);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("\n## Diagram\n\n```mermaid\n");
    out.push_str(&mermaid);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("```\n");
    out
}

/// Canonical pretty JSON of the `ImpactReport`.
pub fn impact_json(report: &ImpactReport) -> String {
    let mut json = to_impact_json(report, true);
    if !json.ends_with('\n') {
        json.push('\n');
    }
    json
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use svelo_engine::core::{
        EdgeProvenance, IMPACT_SCHEMA_VERSION, ImpactCoverage, ImpactDirection, ImpactEdge,
        ImpactEdgeRelation, ImpactEvidence, ImpactGap, ImpactGapKind, ImpactLayer, ImpactNode,
        ImpactNodeKind, ImpactQueryDirection, ImpactSelection, ImpactSummary,
    };

    fn sample_report() -> ImpactReport {
        let mut report = ImpactReport {
            schema_version: IMPACT_SCHEMA_VERSION,
            revision: "a".repeat(64),
            projects: Vec::new(),
            selection: ImpactSelection {
                requested: vec!["table:orders".into()],
                resolved: vec!["table:orders".into()],
                base: None,
                base_commit: None,
                direction: ImpactQueryDirection::Downstream,
                max_depth: 4,
                layers: Vec::new(),
            },
            summary: ImpactSummary::default(),
            coverage: ImpactCoverage {
                complete: false,
                analyzers: BTreeMap::from([("graph".into(), "ok".into())]),
                truncated_branches: 1,
                limitations: Vec::new(),
            },
            nodes: vec![
                ImpactNode {
                    id: "table:orders".into(),
                    kind: ImpactNodeKind::Table,
                    layer: ImpactLayer::Data,
                    label: "orders".into(),
                    depth: 0,
                    direction: ImpactDirection::Seed,
                    project: None,
                    file: Some("db/schema.sql".into()),
                    line: Some(1),
                    metadata: BTreeMap::new(),
                },
                ImpactNode {
                    id: "file:src/orders.ts".into(),
                    kind: ImpactNodeKind::File,
                    layer: ImpactLayer::Code,
                    label: "src/orders.ts".into(),
                    depth: 1,
                    direction: ImpactDirection::Downstream,
                    project: None,
                    file: Some("src/orders.ts".into()),
                    line: Some(12),
                    metadata: BTreeMap::new(),
                },
            ],
            edges: vec![ImpactEdge {
                from: "table:orders".into(),
                to: "file:src/orders.ts".into(),
                relation: ImpactEdgeRelation::Reads,
                provenance: EdgeProvenance::SqlLiteral,
                evidence: vec![ImpactEvidence {
                    file: "src/orders.ts".into(),
                    line: Some(12),
                    detail: "SELECT * FROM orders".into(),
                    project: None,
                }],
                evidence_total: 1,
            }],
            gaps: vec![ImpactGap {
                kind: ImpactGapKind::DynamicSql,
                node_id: Some("file:src/orders.ts".into()),
                layer: Some(ImpactLayer::Code),
                file: Some("src/orders.ts".into()),
                line: Some(25),
                message: "dynamic SQL string".into(),
                project: None,
            }],
        };
        report.canonicalize();
        report
    }

    #[test]
    fn markdown_and_json_preserve_nodes_provenance_and_gaps() {
        let report = sample_report();
        let md = impact_markdown(&report);
        assert!(md.contains("table:orders"));
        assert!(md.contains("```mermaid\nflowchart LR"));
        assert!(md.contains("sql_literal"));
        assert!(md.contains("dynamic_sql"));

        let json = impact_json(&report);
        let v: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["coverage"]["complete"], false);
        assert_eq!(v["edges"][0]["provenance"], "sql_literal");
    }
}
