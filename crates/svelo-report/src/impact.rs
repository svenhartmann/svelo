//! Deterministic Text, JSON, and Mermaid renderers for [`ImpactReport`] (ADR 0028, Ticket 06).
use std::collections::BTreeMap;
use std::fmt::Write as _;
use svelo_core::{ImpactDirection, ImpactEdge, ImpactGap, ImpactLayer, ImpactNode, ImpactReport};

/// Renders `report` as structured plain text grouped by the seven ordered
/// layers, always ending with an explicit **Gaps & truncated branches** section
/// whenever gaps or incomplete coverage exist.
pub fn to_impact_text(report: &ImpactReport) -> String {
    let mut out = String::new();
    write_text_header(&mut out, report);
    let edges_by_node = index_edges_by_node(&report.edges);
    let multi_project = !report.projects.is_empty();
    for layer in ImpactLayer::ALL {
        let nodes: Vec<&ImpactNode> = report.nodes.iter().filter(|n| n.layer == layer).collect();
        if nodes.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n## {} ({})", layer_title(layer), nodes.len());
        for node in nodes {
            write_text_node(&mut out, node, multi_project, &edges_by_node);
        }
    }
    write_text_gaps(&mut out, report, multi_project);
    out
}

/// Renders `report` as canonical, deterministic JSON (`pretty = true` for 2-space indent).
pub fn to_impact_json(report: &ImpactReport, pretty: bool) -> String {
    let serialized = if pretty {
        serde_json::to_string_pretty(report)
    } else {
        serde_json::to_string(report)
    };
    serialized.expect("ImpactReport is plain data and always serializable")
}

/// Renders `report` as a layered Mermaid `flowchart LR` with one `subgraph` per
/// represented layer, styled seed nodes, provenance-labeled edges, and dashed
/// gap / truncated-branch nodes.
pub fn to_impact_mermaid(report: &ImpactReport) -> String {
    let mut out = String::from("flowchart LR\n");
    let multi_project = !report.projects.is_empty();
    let mut id_map = BTreeMap::<&str, String>::new();
    let mut seed_ids = Vec::new();
    for (i, node) in report.nodes.iter().enumerate() {
        let mid = format!("n{i}");
        if node.direction == ImpactDirection::Seed {
            seed_ids.push(mid.clone());
        }
        id_map.insert(node.id.as_str(), mid);
    }
    write_mermaid_layers(&mut out, report, &id_map, multi_project);
    write_mermaid_edges(&mut out, report, &id_map);
    let gap_ids = write_mermaid_gaps(&mut out, report, &id_map, multi_project);
    write_mermaid_styles(&mut out, &seed_ids, &gap_ids);
    out
}

fn write_text_header(out: &mut String, report: &ImpactReport) {
    let targets = if report.selection.resolved.is_empty() {
        report.selection.requested.join(", ")
    } else {
        report.selection.resolved.join(", ")
    };
    let status = if report.coverage.complete {
        "complete"
    } else {
        "partial"
    };
    let _ = writeln!(out, "Cross-Layer Impact Analysis");
    let _ = writeln!(out, "Targets: {targets}");
    if let Some(base) = &report.selection.base {
        match &report.selection.base_commit {
            Some(commit) => {
                let short = &commit[..commit.len().min(12)];
                let _ = writeln!(out, "Base: {base} ({short})");
            }
            None => {
                let _ = writeln!(out, "Base: {base}");
            }
        }
    }
    if !report.projects.is_empty() {
        let _ = writeln!(out, "Projects: {}", report.projects.join(", "));
    }
    let _ = writeln!(
        out,
        "Direction: {} | Max depth: {} | Status: {status}",
        serde_name(report.selection.direction),
        report.selection.max_depth
    );
    let _ = writeln!(
        out,
        "Summary: {} nodes ({} seeds), {} edges, {} gaps, {} truncated branches",
        report.summary.nodes,
        report.summary.seeds,
        report.summary.edges,
        report.summary.gaps,
        report.coverage.truncated_branches
    );
}

fn write_text_node(
    out: &mut String,
    node: &ImpactNode,
    multi_project: bool,
    edges_by_node: &BTreeMap<&str, Vec<&ImpactEdge>>,
) {
    let prefix = project_prefix(node.project.as_deref(), multi_project, &node.id);
    let loc = format_location(node.file.as_deref(), node.line);
    let _ = writeln!(
        out,
        "- [d{}, {}] {prefix}{} ({}){loc}",
        node.depth,
        serde_name(node.direction),
        node.id,
        node.label
    );
    if let Some(edges) = edges_by_node.get(node.id.as_str()) {
        for edge in edges {
            let ev_str = format_edge_evidence(edge);
            let _ = writeln!(
                out,
                "    {} {} -> {} [{}]{ev_str}",
                serde_name(edge.relation),
                edge.from,
                edge.to,
                serde_name(edge.provenance)
            );
        }
    }
}

fn write_text_gaps(out: &mut String, report: &ImpactReport, multi_project: bool) {
    if report.gaps.is_empty() && report.coverage.complete {
        return;
    }
    let _ = writeln!(
        out,
        "\n## Gaps & truncated branches ({})",
        report.gaps.len()
    );
    if report.gaps.is_empty() {
        let _ = writeln!(out, "- [partial] Analysis coverage is incomplete.");
        return;
    }
    for gap in &report.gaps {
        let proj = project_prefix(gap.project.as_deref(), multi_project, "");
        let node = gap
            .node_id
            .as_deref()
            .map(|id| format!(" ({id})"))
            .unwrap_or_default();
        let loc = format_location(gap.file.as_deref(), gap.line);
        let _ = writeln!(
            out,
            "- [{}] {proj}{}{node}{loc}",
            serde_name(gap.kind),
            gap.message
        );
    }
}

fn write_mermaid_layers(
    out: &mut String,
    report: &ImpactReport,
    id_map: &BTreeMap<&str, String>,
    multi_project: bool,
) {
    for layer in ImpactLayer::ALL {
        let nodes: Vec<&ImpactNode> = report.nodes.iter().filter(|n| n.layer == layer).collect();
        if nodes.is_empty() {
            continue;
        }
        let _ = writeln!(
            out,
            "  subgraph layer_{}[\"{}\"]",
            layer.as_str(),
            layer_title(layer)
        );
        for node in nodes {
            let mid = &id_map[node.id.as_str()];
            let label = mermaid_node_label(node, multi_project);
            let _ = writeln!(out, "    {mid}[\"{}\"]", escape_mermaid(&label));
        }
        out.push_str("  end\n");
    }
}

fn write_mermaid_edges(out: &mut String, report: &ImpactReport, id_map: &BTreeMap<&str, String>) {
    for edge in &report.edges {
        let (Some(from), Some(to)) = (id_map.get(edge.from.as_str()), id_map.get(edge.to.as_str()))
        else {
            continue;
        };
        let label = format!(
            "{} [{}]",
            serde_name(edge.relation),
            serde_name(edge.provenance)
        );
        let _ = writeln!(out, "  {from} -->|\"{}\"| {to}", escape_mermaid(&label));
    }
}

fn write_mermaid_gaps(
    out: &mut String,
    report: &ImpactReport,
    id_map: &BTreeMap<&str, String>,
    multi_project: bool,
) -> Vec<String> {
    if report.gaps.is_empty() {
        return Vec::new();
    }
    let mut gap_ids = Vec::with_capacity(report.gaps.len());
    out.push_str("  subgraph gaps[\"Gaps & truncated branches\"]\n");
    for (i, gap) in report.gaps.iter().enumerate() {
        let gid = format!("g{i}");
        let label = mermaid_gap_label(gap, multi_project);
        let _ = writeln!(out, "    {gid}[\"{}\"]", escape_mermaid(&label));
        gap_ids.push(gid);
    }
    out.push_str("  end\n");
    for (i, gap) in report.gaps.iter().enumerate() {
        if let Some(nid) = gap.node_id.as_deref()
            && let Some(src) = id_map.get(nid)
        {
            let _ = writeln!(out, "  {src} -.-> g{i}");
        }
    }
    gap_ids
}

fn write_mermaid_styles(out: &mut String, seed_ids: &[String], gap_ids: &[String]) {
    if !seed_ids.is_empty() {
        out.push_str(
            "  classDef seed fill:#fef3c7,stroke:#d97706,stroke-width:2px,color:#111827;\n",
        );
        let _ = writeln!(out, "  class {} seed;", seed_ids.join(","));
    }
    if !gap_ids.is_empty() {
        out.push_str(
            "  classDef gap fill:#fff7ed,stroke:#c2410c,stroke-dasharray:5 5,color:#7c2d12;\n",
        );
        let _ = writeln!(out, "  class {} gap;", gap_ids.join(","));
    }
}

fn index_edges_by_node(edges: &[ImpactEdge]) -> BTreeMap<&str, Vec<&ImpactEdge>> {
    let mut map = BTreeMap::<&str, Vec<&ImpactEdge>>::new();
    for edge in edges {
        map.entry(edge.from.as_str()).or_default().push(edge);
    }
    map
}

fn format_edge_evidence(edge: &ImpactEdge) -> String {
    let Some(first) = edge.evidence.first() else {
        return String::new();
    };
    let loc = format_location(Some(&first.file), first.line);
    let extra = edge.evidence_total.saturating_sub(1);
    if extra > 0 {
        format!("{loc} (+{extra} more)")
    } else {
        loc
    }
}

fn format_location(file: Option<&str>, line: Option<u32>) -> String {
    match (file.filter(|f| !f.is_empty()), line) {
        (Some(f), Some(l)) => format!(" @ {f}:{l}"),
        (Some(f), None) => format!(" @ {f}"),
        (None, _) => String::new(),
    }
}

fn project_prefix(project: Option<&str>, multi_project: bool, id: &str) -> String {
    if !multi_project {
        return String::new();
    }
    match project.filter(|p| !p.is_empty()) {
        Some(p) if !id.starts_with(&format!("{p}::")) => format!("[{p}] "),
        _ => String::new(),
    }
}

fn mermaid_node_label(node: &ImpactNode, multi_project: bool) -> String {
    let proj = if multi_project {
        node.project
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(|p| format!("[{p}] "))
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!("{proj}{} (d{})", node.label, node.depth)
}

fn mermaid_gap_label(gap: &ImpactGap, multi_project: bool) -> String {
    let proj = if multi_project {
        gap.project
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(|p| format!("[{p}] "))
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!("{proj}{}: {}", serde_name(gap.kind), gap.message)
}

fn escape_mermaid(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_percent = false;
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '#' => out.push_str("&#35;"),
            '`' => out.push('\''),
            '\n' | '\r' | '\t' => out.push(' '),
            '%' if prev_percent => out.push_str("&#37;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
        prev_percent = ch == '%';
    }
    out
}

fn layer_title(layer: ImpactLayer) -> &'static str {
    match layer {
        ImpactLayer::Data => "Data",
        ImpactLayer::Code => "Code",
        ImpactLayer::Domain => "Domain",
        ImpactLayer::Service => "Service",
        ImpactLayer::Contract => "Contract",
        ImpactLayer::Ui => "UI",
        ImpactLayer::Test => "Test",
    }
}

fn serde_name<T: serde::Serialize>(val: T) -> String {
    serde_json::to_value(val)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
}
