//! Markdown cells, table rows and JavaScript-like value text shared by
//! the export renderers (`exportMarkdownCell` in `viewer_export.js`).

use serde_json::Value;

/// Lines of a Markdown document under construction.
pub(super) type Lines = Vec<String>;

/// Key order of the calls snapshot's `filters` and `metrics`.
const CALLS_FILTERS: [&str; 10] = [
    "workspace",
    "call_view",
    "cycle_kind",
    "language",
    "package",
    "query",
    "resolution",
    "include_internal",
    "element",
    "selected_cycle",
];
const CALLS_METRICS: [&str; 4] = [
    "cyclic_groups",
    "shown_nodes",
    "shown_dependencies",
    "call_sites",
];

/// Key order of `filters` and `metrics` per kind, as the web viewer
/// builds the objects (serde_json keeps keys sorted).
fn key_order(kind: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match kind {
        "services" => (
            &[
                "workspace",
                "kind",
                "direction",
                "reference",
                "selected_project",
                "cycles_only",
                "focused_cycle",
            ],
            &[
                "scope_nodes",
                "scope_dependencies",
                "shown_nodes",
                "shown_dependencies",
                "cyclic_groups",
            ],
        ),
        "architecture" => (
            &["workspace", "only_violations", "query"],
            &[
                "source_files",
                "mapped_files",
                "forbidden_directions",
                "interface_violations",
                "coupling_violations",
                "unclassified_connections",
            ],
        ),
        "security" => (
            &["workspace", "query", "severity"],
            &[
                "packages_scanned",
                "affected_packages",
                "findings",
                "targets",
                "critical",
                "high",
                "medium",
                "low",
                "unknown",
                "matching_findings",
            ],
        ),
        "quality" => (&["workspace", "section", "target", "query"], &[]),
        "calls" => (&CALLS_FILTERS, &CALLS_METRICS),
        _ => (
            &[
                "workspace",
                "diagram",
                "reference",
                "direction",
                "show_files",
                "cycles_only",
                "search",
                "search_behavior",
            ],
            &[
                "scope_nodes",
                "scope_dependencies",
                "shown_nodes",
                "shown_dependencies",
                "cyclic_groups",
                "acd",
            ],
        ),
    }
}

/// The entries of `object` in `order`, then the remaining ones.
pub(super) fn ordered<'a>(
    object: &'a Value,
    kind: &str,
    metrics: bool,
) -> Vec<(&'a str, &'a Value)> {
    let Some(map) = object.as_object() else {
        return Vec::new();
    };
    let (filters, metric_keys) = key_order(kind);
    let order = if metrics { metric_keys } else { filters };
    let known = order.iter().filter_map(|k| map.get_key_value(*k));
    let rest = map.iter().filter(|(k, _)| !order.contains(&k.as_str()));
    known.chain(rest).map(|(k, v)| (k.as_str(), v)).collect()
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// `exportMarkdownCell`: escape Markdown and HTML, keep line breaks, and strip
/// C0/C1/DEL/BiDi control characters so untrusted values cannot inject lines or
/// misleading display sequences.
pub(super) fn cell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}' => out.push_str("<br>"),
            '|' | '`' | '\\' | '[' | ']' | '*' | '_' | '!' | '~' | '#' => {
                out.push_str(&format!("&#{};", c as u32))
            }
            c if c.is_control() || is_bidi_control(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// `String(value ?? '')` as JavaScript writes it.
pub(super) fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// `cell(String(value ?? ''))`.
pub(super) fn vcell(value: &Value) -> String {
    cell(&text(value))
}

/// A table row of escaped cells.
pub(super) fn row(cells: &[String]) -> String {
    format!("| {} |", cells.join(" | "))
}

/// `file:line:column · pointer` of one evidence record.
pub(super) fn location(ev: &Value) -> String {
    let mut out = text(&ev["file"]);
    for key in ["line", "column"] {
        if ev[key].as_u64().is_some_and(|n| n > 0) {
            out.push_str(&format!(":{}", text(&ev[key])));
        }
    }
    if let Some(p) = ev["pointer"].as_str().filter(|p| !p.is_empty()) {
        out.push_str(&format!(" · {p}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_escape_markdown_and_html() {
        assert_eq!(cell("a|b_c <x>\nnext"), "a&#124;b&#95;c &lt;x&gt;<br>next");
        assert_eq!(text(&serde_json::json!(2.0)), "2");
        assert_eq!(text(&serde_json::json!(2.5)), "2.5");
    }

    #[test]
    fn cells_strip_control_ansi_bidi_and_normalize_line_separators() {
        let raw = "ok\rline2\u{0085}line3\u{2028}line4\u{2029}line5\x1b[31m\u{0000}\u{007f}\u{202e}rl\u{2066}lri\u{200f}\u{061c}end";
        let escaped = cell(raw);
        assert!(!escaped.contains('\r'), "bare CR leaked: {escaped:?}");
        assert!(!escaped.contains('\x1b'), "ANSI ESC leaked: {escaped:?}");
        assert!(!escaped.contains('\u{0000}'), "NUL leaked: {escaped:?}");
        assert!(!escaped.contains('\u{007f}'), "DEL leaked: {escaped:?}");
        assert!(
            !escaped.contains('\u{202e}')
                && !escaped.contains('\u{2066}')
                && !escaped.contains('\u{200f}')
                && !escaped.contains('\u{061c}'),
            "BiDi control leaked: {escaped:?}"
        );
        assert!(
            !escaped.contains('\u{0085}')
                && !escaped.contains('\u{2028}')
                && !escaped.contains('\u{2029}'),
            "Unicode line separator leaked: {escaped:?}"
        );
        assert_eq!(
            escaped,
            "ok<br>line2<br>line3<br>line4<br>line5&#91;31mrllriend"
        );
        assert_eq!(vcell(&serde_json::json!("a\rb\u{202e}c")), "a<br>bc");
    }
}
