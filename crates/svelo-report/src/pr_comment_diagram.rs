//! 1-hop PR dependency delta model and safe Mermaid renderer (F2).
//!
//! [`EdgeDelta`] captures deterministic module-level edge additions, removals,
//! and violations between a base revision and the current working tree.
//! [`render_delta_mermaid`] formats a non-empty delta as a bounded Mermaid
//! `flowchart LR` diagram with safe `n0`, `n1`, ... node IDs and strictly
//! escaped labels so untrusted module names cannot inject Mermaid syntax,
//! `click` handlers, directives, HTML, or Markdown code fences.
//! [`append_delta_diagram`] appends the fenced diagram section to a PR comment
//! Markdown body only when the delta is non-empty.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Default maximum number of edges rendered in a PR delta diagram.
pub const DEFAULT_MAX_DELTA_EDGES: usize = 30;

/// Stroke style for newly added non-violating edges (green).
const ADDED_LINK_STYLE: &str = "stroke:#16a34a,stroke-width:2px";
/// Stroke style for violating / cyclic edges (red).
const VIOLATING_LINK_STYLE: &str = "stroke:#dc2626,stroke-width:2px";

/// Deterministic module-level edge delta between a base and current revision.
///
/// Each list holds `(from, to)` module name pairs in lexicographical order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeDelta {
    /// Newly introduced non-violating dependency edges.
    pub added: Vec<(String, String)>,
    /// Dependency edges present in base that were removed in current.
    pub removed: Vec<(String, String)>,
    /// Newly introduced dependency edges that violate a layer or cycle rule.
    pub violating: Vec<(String, String)>,
}

impl EdgeDelta {
    /// True when no edges were added, removed, or marked violating.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.violating.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeltaEdgeKind {
    Violating,
    Added,
    Removed,
}

/// Normalize, deduplicate (precedence: violating > added > removed), and order
/// edges deterministically for bounded rendering.
fn collect_ordered_edges(delta: &EdgeDelta) -> Vec<(&str, &str, DeltaEdgeKind)> {
    let violating: BTreeSet<(&str, &str)> = delta
        .violating
        .iter()
        .map(|(f, t)| (f.as_str(), t.as_str()))
        .collect();
    let added: BTreeSet<(&str, &str)> = delta
        .added
        .iter()
        .map(|(f, t)| (f.as_str(), t.as_str()))
        .filter(|pair| !violating.contains(pair))
        .collect();
    let removed: BTreeSet<(&str, &str)> = delta
        .removed
        .iter()
        .map(|(f, t)| (f.as_str(), t.as_str()))
        .filter(|pair| !violating.contains(pair) && !added.contains(pair))
        .collect();

    let mut ordered = Vec::with_capacity(violating.len() + added.len() + removed.len());
    ordered.extend(
        violating
            .into_iter()
            .map(|(f, t)| (f, t, DeltaEdgeKind::Violating)),
    );
    ordered.extend(added.into_iter().map(|(f, t)| (f, t, DeltaEdgeKind::Added)));
    ordered.extend(
        removed
            .into_iter()
            .map(|(f, t)| (f, t, DeltaEdgeKind::Removed)),
    );
    ordered
}

const MERMAID_ESCAPES: &[(char, &str)] = &[
    ('&', "&amp;"),
    ('"', "&quot;"),
    ('<', "&lt;"),
    ('>', "&gt;"),
    ('#', "&#35;"),
    ('%', "&#37;"),
    ('`', "&#96;"),
    ('[', "&#91;"),
    (']', "&#93;"),
    ('{', "&#123;"),
    ('}', "&#125;"),
];

/// Strictly escape an untrusted module name for a quoted Mermaid node label.
///
/// Neutralizes control characters (including CR/LF/TAB and Unicode line
/// separators), HTML tags (`<`, `>`), quotes (`"`), Mermaid arrows (`-->`),
/// directives/comments (`%`, `{`, `}`), shape brackets (`[`, `]`), `#`, `&`,
/// and Markdown backticks (`` ` ``).
fn escape_mermaid_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            out.push(' ');
        } else if let Some((_, entity)) = MERMAID_ESCAPES.iter().find(|&&(c, _)| c == ch) {
            out.push_str(entity);
        } else {
            out.push(ch);
        }
    }
    out
}

fn render_delta_with_omitted(delta: &EdgeDelta, max_edges: usize) -> Option<(String, usize)> {
    if delta.is_empty() {
        return None;
    }
    let ordered = collect_ordered_edges(delta);
    let total = ordered.len();
    let shown = &ordered[..total.min(max_edges)];
    let omitted = total.saturating_sub(shown.len());

    let unique_nodes: BTreeSet<&str> = shown.iter().flat_map(|(f, t, _)| [*f, *t]).collect();
    let mut ids: BTreeMap<&str, String> = BTreeMap::new();
    let mut out = String::with_capacity(unique_nodes.len() * 32 + shown.len() * 32 + 64);
    out.push_str("flowchart LR\n");
    for (idx, name) in unique_nodes.into_iter().enumerate() {
        let id = format!("n{idx}");
        let _ = writeln!(out, "  {id}[\"{}\"]", escape_mermaid_label(name));
        ids.insert(name, id);
    }

    let mut styles: Vec<(usize, &'static str)> = Vec::new();
    for (idx, (from, to, kind)) in shown.iter().enumerate() {
        let from_id = &ids[from];
        let to_id = &ids[to];
        match kind {
            DeltaEdgeKind::Violating => {
                let _ = writeln!(out, "  {from_id} --> {to_id}");
                styles.push((idx, VIOLATING_LINK_STYLE));
            }
            DeltaEdgeKind::Added => {
                let _ = writeln!(out, "  {from_id} --> {to_id}");
                styles.push((idx, ADDED_LINK_STYLE));
            }
            DeltaEdgeKind::Removed => {
                let _ = writeln!(out, "  {from_id} -.-> {to_id}");
            }
        }
    }
    for (idx, style) in styles {
        let _ = writeln!(out, "  linkStyle {idx} {style}");
    }
    if omitted > 0 {
        let _ = writeln!(
            out,
            "  %% {omitted} weitere Kanten ausgeblendet (Limit: {max_edges})"
        );
    }
    Some((out, omitted))
}

/// Render a non-empty [`EdgeDelta`] as a Mermaid `flowchart LR` diagram, capped
/// at `max_edges` edges (prioritizing violating, then added, then removed).
///
/// Returns `None` when `delta` is empty. When more than `max_edges` unique
/// edges exist, an explicit overflow comment line reports the omitted count.
pub fn render_delta_mermaid(delta: &EdgeDelta, max_edges: usize) -> Option<String> {
    render_delta_with_omitted(delta, max_edges).map(|(diagram, _)| diagram)
}

/// Append the optional `### Abhängigkeits-Delta` Mermaid diagram section to a
/// PR comment Markdown body. Leaves `out` byte-identical when `delta` is empty.
pub fn append_delta_diagram(out: &mut String, delta: &EdgeDelta) {
    let Some((diagram, omitted)) = render_delta_with_omitted(delta, DEFAULT_MAX_DELTA_EDGES) else {
        return;
    };
    out.push_str("\n### Abhängigkeits-Delta\n\n```mermaid\n");
    out.push_str(&diagram);
    out.push_str("```\n");
    if omitted > 0 {
        let _ = writeln!(
            out,
            "\n_{omitted} weitere Kanten ausgeblendet (Limit: {DEFAULT_MAX_DELTA_EDGES})._"
        );
    }
}
