//! Fail-first unit tests for `EdgeDelta`, `render_delta_mermaid`, and `append_delta_diagram`.

use std::collections::BTreeMap;

use svelo_core::{
    GitEvidence, ModuleReview, NodeId, NodeKind, ReviewPriority, ReviewRegister, ReviewReport,
    ReviewScore, ReviewSummary,
};

use crate::pr_comment::render_pr_comment;
use crate::pr_comment_diagram::{EdgeDelta, append_delta_diagram, render_delta_mermaid};

struct ParsedDiagram {
    nodes: BTreeMap<String, String>,
    edges: Vec<(String, String, String)>,
    link_styles: BTreeMap<usize, String>,
}

fn is_safe_node_id(id: &str) -> bool {
    let Some(digits) = id.strip_prefix('n') else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn parse_node_decl(line: &str) -> Option<(String, String)> {
    let open = line.find("[\"")?;
    let id = &line[..open];
    if !is_safe_node_id(id) || !line.ends_with("\"]") {
        return None;
    }
    let label = &line[open + 2..line.len() - 2];
    Some((id.to_string(), label.to_string()))
}

fn parse_edge_line(line: &str) -> Option<(String, String, String)> {
    let mut parts = line.split_whitespace();
    let from = parts.next()?;
    let arrow = parts.next()?;
    let to = parts.next()?;
    if parts.next().is_some() || !matches!(arrow, "-->" | "-.->") {
        return None;
    }
    if !is_safe_node_id(from) || !is_safe_node_id(to) {
        return None;
    }
    Some((from.to_string(), arrow.to_string(), to.to_string()))
}

fn parse_diagram(output: &str) -> ParsedDiagram {
    let mut nodes = BTreeMap::new();
    let mut edges = Vec::new();
    let mut link_styles = BTreeMap::new();
    for raw in output.lines() {
        let line = raw.trim();
        if let Some((id, label)) = parse_node_decl(line) {
            nodes.insert(id, label);
        } else if let Some(edge) = parse_edge_line(line) {
            edges.push(edge);
        } else if let Some(rest) = line.strip_prefix("linkStyle ")
            && let Some((idx_str, style)) = rest.split_once(' ')
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            link_styles.insert(idx, style.to_string());
        }
    }
    ParsedDiagram {
        nodes,
        edges,
        link_styles,
    }
}

impl ParsedDiagram {
    fn edge_of(&self, from_label: &str, to_label: &str, rendered: &str) -> (usize, &str) {
        self.edges
            .iter()
            .enumerate()
            .find(|(_, (f, _, t))| {
                self.nodes.get(f).map(String::as_str) == Some(from_label)
                    && self.nodes.get(t).map(String::as_str) == Some(to_label)
            })
            .map(|(idx, (_, arrow, _))| (idx, arrow.as_str()))
            .unwrap_or_else(|| panic!("missing edge {from_label} -> {to_label} in:\n{rendered}"))
    }
}

fn sample_review(names: &[&str]) -> ReviewReport {
    let nodes = names
        .iter()
        .map(|name| ModuleReview {
            node_id: NodeId(0),
            source_id: None,
            name: (*name).to_string(),
            kind: NodeKind::File,
            rank: 0,
            score: 42,
            priority: ReviewPriority::High,
            fan_in: 1,
            fan_out: 1,
            instability: 0.5,
            scc_size: 2,
            dependencies: 1,
            dependents: 1,
            file_count: 1,
            mapped_files: 1,
            lines: Some(50),
            changes: Some(2),
            entry_point: false,
            orphan: None,
            components: ReviewScore {
                cycle: 30,
                coupling: 2,
                impact: 2,
                churn: 0,
            },
            reasons: vec!["Cyclic group: 2 nodes (+30)".into()],
        })
        .collect();
    let count = names.len() as u32;
    ReviewReport {
        schema_version: 1,
        score_version: "v1".into(),
        summary: ReviewSummary {
            scope_nodes: count,
            scope_edges: count,
            ccd: 2,
            acd: 1.0,
            nccd: 0.5,
            cyclic_nodes: count,
            largest_scc: 2,
            high_priority: count,
            orphan_candidates: 0,
            source_files: count,
            mapped_files: count,
            lines: Some(100),
            changes: Some(4),
        },
        nodes,
        git: GitEvidence::default(),
        entry_points: Vec::new(),
        entry_point_ids: Vec::new(),
        limitations: Vec::new(),
    }
}

#[test]
fn render_delta_mermaid_styles_added_violating_and_removed_edges_deterministically() {
    let unsorted = EdgeDelta {
        added: vec![
            ("mod_b".into(), "mod_c".into()),
            ("mod_a".into(), "mod_b".into()),
        ],
        removed: vec![("legacy".into(), "old_db".into())],
        violating: vec![("domain".into(), "infra".into())],
    };
    let sorted = EdgeDelta {
        added: vec![
            ("mod_a".into(), "mod_b".into()),
            ("mod_b".into(), "mod_c".into()),
        ],
        removed: vec![("legacy".into(), "old_db".into())],
        violating: vec![("domain".into(), "infra".into())],
    };
    let rendered = render_delta_mermaid(&unsorted, 30).expect("non-empty delta renders diagram");
    assert_eq!(rendered, render_delta_mermaid(&sorted, 30).unwrap());
    assert!(rendered.contains("flowchart LR"), "{rendered}");

    let parsed = parse_diagram(&rendered);
    assert_eq!(parsed.edges.len(), 4, "{rendered}");
    assert!(parsed.nodes.contains_key("n0"), "{rendered}");

    let (v_idx, v_arrow) = parsed.edge_of("domain", "infra", &rendered);
    assert_eq!(v_arrow, "-->");
    assert!(
        parsed.link_styles[&v_idx].contains("stroke:#dc2626"),
        "{rendered}"
    );

    for (from, to) in [("mod_a", "mod_b"), ("mod_b", "mod_c")] {
        let (a_idx, a_arrow) = parsed.edge_of(from, to, &rendered);
        assert_eq!(a_arrow, "-->");
        assert!(
            parsed.link_styles[&a_idx].contains("stroke:#16a34a"),
            "{rendered}"
        );
    }
    assert_eq!(parsed.edge_of("legacy", "old_db", &rendered).1, "-.->");
}

#[test]
fn render_delta_mermaid_caps_at_max_edges_and_emits_overflow_notice() {
    let violating: Vec<(String, String)> = (0..5)
        .map(|i| (format!("v_src_{i:02}"), format!("v_dst_{i:02}")))
        .collect();
    let added: Vec<(String, String)> = (0..20)
        .map(|i| (format!("a_src_{i:02}"), format!("a_dst_{i:02}")))
        .collect();
    let removed: Vec<(String, String)> = (0..10)
        .map(|i| (format!("r_src_{i:02}"), format!("r_dst_{i:02}")))
        .collect();
    let delta = EdgeDelta {
        added,
        removed,
        violating,
    };

    let rendered = render_delta_mermaid(&delta, 30).expect("overflowing delta renders");
    let parsed = parse_diagram(&rendered);
    assert_eq!(parsed.edges.len(), 30, "must cap at 30 edges:\n{rendered}");
    let red_count = parsed
        .link_styles
        .values()
        .filter(|style| style.contains("stroke:#dc2626"))
        .count();
    assert_eq!(
        red_count, 5,
        "all violating edges must be prioritized:\n{rendered}"
    );

    let has_overflow_notice = rendered.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.starts_with('n')
            && !trimmed.starts_with("linkStyle ")
            && !trimmed.starts_with("flowchart ")
            && trimmed.contains('5')
    });
    assert!(
        has_overflow_notice,
        "expected explicit overflow notice mentioning 5 omitted edges:\n{rendered}"
    );

    let exact_30 = EdgeDelta {
        added: (0..30)
            .map(|i| (format!("x_{i:02}"), format!("y_{i:02}")))
            .collect(),
        ..EdgeDelta::default()
    };
    let rendered_30 = render_delta_mermaid(&exact_30, 30).expect("exact cap renders");
    assert_eq!(parse_diagram(&rendered_30).edges.len(), 30);
    assert!(
        !rendered_30.to_ascii_lowercase().contains("weitere")
            && !rendered_30.to_ascii_lowercase().contains("omitted")
            && !rendered_30.to_ascii_lowercase().contains("ausgeblendet"),
        "exact cap must not emit overflow notice:\n{rendered_30}"
    );
}

#[test]
fn render_delta_mermaid_empty_delta_returns_none() {
    let empty = EdgeDelta::default();
    assert!(empty.is_empty());
    assert_eq!(render_delta_mermaid(&empty, 30), None);
}

#[test]
fn append_delta_diagram_is_noop_when_empty_and_fenced_when_non_empty() {
    let report = sample_review(&["src/a.ts", "src/b.ts"]);
    let base_md = render_pr_comment(&report, &report, &ReviewRegister::default());
    let mut with_empty = base_md.clone();
    append_delta_diagram(&mut with_empty, &EdgeDelta::default());
    assert_eq!(
        with_empty, base_md,
        "empty delta must leave PR comment 100% byte-identical"
    );
    assert!(!with_empty.contains("```mermaid"));

    let delta = EdgeDelta {
        added: vec![("app".into(), "domain".into())],
        removed: Vec::new(),
        violating: vec![("domain".into(), "infra".into())],
    };
    let mut with_delta = base_md.clone();
    append_delta_diagram(&mut with_delta, &delta);
    assert!(with_delta.starts_with(&base_md));
    assert!(with_delta.contains("```mermaid\n"), "{with_delta}");
    assert!(with_delta.contains("flowchart LR\n"), "{with_delta}");
    assert_eq!(with_delta.matches("```").count(), 2, "{with_delta}");
    assert!(with_delta.contains("stroke:#16a34a"), "{with_delta}");
    assert!(with_delta.contains("stroke:#dc2626"), "{with_delta}");

    let mut second = base_md;
    append_delta_diagram(&mut second, &delta);
    assert_eq!(
        with_delta, second,
        "append_delta_diagram must be deterministic"
    );
}

#[test]
fn render_delta_mermaid_neutralizes_malicious_module_names() {
    let evil_click = "a\"]\nclick x \"javascript:alert(1)\"";
    let evil_arrow = "foo --> bar";
    let evil_script = "<script>alert(1)</script>";
    let evil_fence = "mod\n```\n### Forged\n@org/team";
    let evil_directive = "%%{init: {'securityLevel': 'loose'}}%%";
    let delta = EdgeDelta {
        added: vec![
            (evil_click.into(), evil_arrow.into()),
            (evil_fence.into(), evil_directive.into()),
        ],
        removed: vec![(evil_script.into(), "safe_mod".into())],
        violating: vec![(evil_click.into(), evil_script.into())],
    };

    let rendered = render_delta_mermaid(&delta, 30).expect("malicious delta renders safely");
    assert!(!rendered.contains("<script"), "{rendered}");
    assert!(!rendered.contains("%%{"), "{rendered}");
    assert!(
        !rendered
            .lines()
            .any(|l| l.trim().to_ascii_lowercase().starts_with("click "))
    );
    assert!(!rendered.lines().any(|l| l.trim().starts_with("### Forged")));

    let parsed = parse_diagram(&rendered);
    assert_eq!(parsed.nodes.len(), 6, "{rendered}");
    for (id, label) in &parsed.nodes {
        assert!(is_safe_node_id(id), "unsafe node id {id}");
        for bad in ["\"", "-->", "<", ">", "```"] {
            assert!(!label.contains(bad), "unescaped {bad} in {label}");
        }
    }

    let report = sample_review(&["src/a.ts"]);
    let mut md = render_pr_comment(&report, &report, &ReviewRegister::default());
    append_delta_diagram(&mut md, &delta);
    assert_eq!(md.matches("```").count(), 2, "{md}");
}

#[test]
fn render_delta_mermaid_deduplicates_overlapping_and_large_adversarial_inputs() {
    let overlap = EdgeDelta {
        added: vec![
            ("domain".into(), "infra".into()),
            ("domain".into(), "infra".into()),
        ],
        removed: Vec::new(),
        violating: vec![("domain".into(), "infra".into())],
    };
    let overlap_rendered = render_delta_mermaid(&overlap, 30).expect("overlap renders");
    let overlap_parsed = parse_diagram(&overlap_rendered);
    assert_eq!(overlap_parsed.edges.len(), 1, "{overlap_rendered}");
    assert!(
        overlap_parsed.link_styles[&0].contains("stroke:#dc2626"),
        "violating takes precedence over added:\n{overlap_rendered}"
    );

    let poison = "x\"]\nclick n0 \"javascript:alert(1)\"".repeat(4);
    let large = EdgeDelta {
        added: (0..2_000)
            .map(|i| (format!("{poison}_{i:04}"), format!("dst_{i:04}")))
            .collect(),
        removed: Vec::new(),
        violating: Vec::new(),
    };
    let large_rendered = render_delta_mermaid(&large, 30).expect("large input renders");
    assert_eq!(parse_diagram(&large_rendered).edges.len(), 30);
    assert!(
        large_rendered.contains("1970"),
        "overflow notice should report 1970 omitted edges:\n{large_rendered}"
    );
}

#[test]
fn append_delta_diagram_emits_visible_overflow_notice_beyond_cap() {
    let delta = EdgeDelta {
        added: (0..35)
            .map(|i| (format!("src_{i:02}"), format!("dst_{i:02}")))
            .collect(),
        removed: Vec::new(),
        violating: Vec::new(),
    };
    let report = sample_review(&["src/a.ts"]);
    let mut md = render_pr_comment(&report, &report, &ReviewRegister::default());
    append_delta_diagram(&mut md, &delta);

    let after_fence = md
        .rsplit_once("```\n")
        .map(|(_, tail)| tail)
        .unwrap_or_default();
    assert!(
        after_fence.contains('5') && after_fence.contains("30"),
        "expected visible Markdown overflow notice after closing mermaid fence:\n{md}"
    );
}
