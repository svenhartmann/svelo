//! Self-contained, offline interactive HTML report renderer (ADR 0030).
//!
//! Security model:
//! - Dynamic analysis data lives in `<script type="application/json" id="svelo-data">`
//!   escaped via [`escape_json_for_script`].
//! - Static JS assets are embedded via `include_str!` and protected by a strict
//!   Content-Security-Policy with the SHA-256 digest of the exact script bytes.
//! - Zero external runtime dependencies, zero `SystemTime::now()`, byte-identical output.

use sha2::{Digest, Sha256};
use svelo_core::Status;

use crate::html_report_payload::{HtmlBudget, HtmlReportInput, HtmlReportPayload, build_payload};

const TEMPLATE_HTML: &str = include_str!("html_assets/template.html");
const LOGO_SVG: &str = include_str!("html_assets/logo.svg");
const REPORT_CSS: &str = include_str!("html_assets/report.css");
const I18N_JS: &str = include_str!("html_assets/i18n.js");
const CORE_JS: &str = include_str!("html_assets/core.js");
const OVERVIEW_JS: &str = include_str!("html_assets/overview.js");
const GRAPH_JS: &str = include_str!("html_assets/graph.js");
const DSM_JS: &str = include_str!("html_assets/dsm.js");
const SERVICES_JS: &str = include_str!("html_assets/services.js");
const DEEP_ANALYSIS_JS: &str = include_str!("html_assets/deep_analysis.js");
const APP_JS: &str = include_str!("html_assets/app.js");

/// All embedded asset files with their repository-relative labels (for static lint tests).
#[cfg(test)]
pub(crate) const ALL_ASSETS: &[(&str, &str)] = &[
    ("template.html", TEMPLATE_HTML),
    ("report.css", REPORT_CSS),
    ("i18n.js", I18N_JS),
    ("core.js", CORE_JS),
    ("overview.js", OVERVIEW_JS),
    ("graph.js", GRAPH_JS),
    ("dsm.js", DSM_JS),
    ("services.js", SERVICES_JS),
    ("deep_analysis.js", DEEP_ANALYSIS_JS),
    ("app.js", APP_JS),
];

#[cfg(test)]
pub(crate) const I18N_SOURCE: &str = I18N_JS;

#[cfg(test)]
pub(crate) const CSS_SOURCE: &str = REPORT_CSS;

/// Render the self-contained interactive HTML report using [`HtmlBudget::default`].
#[tracing::instrument(skip_all)]
pub fn render_html_report(input: &HtmlReportInput<'_>) -> String {
    render_html_report_with_budget(input, &HtmlBudget::default())
}

/// Render the self-contained interactive HTML report with a caller-supplied [`HtmlBudget`].
#[tracing::instrument(skip_all)]
pub fn render_html_report_with_budget(input: &HtmlReportInput<'_>, budget: &HtmlBudget) -> String {
    let payload = build_payload(input, budget);
    render_payload(&payload)
}

/// Render an already-built [`HtmlReportPayload`] into the complete HTML5 document.
pub fn render_payload(payload: &HtmlReportPayload) -> String {
    let raw_json =
        serde_json::to_string(payload).expect("HtmlReportPayload is always serializable");
    let escaped_json = escape_json_for_script(&raw_json);
    let script = script_bundle();
    let csp = build_csp(&script);
    let lang = escape_html_text(&payload.meta.initial_lang);
    let title = escape_html_text(&format!("Svelo Report — {}", payload.meta.project));
    let noscript = noscript_summary(payload);
    let favicon_b64 = base64_encode(LOGO_SVG.as_bytes());
    assemble_template(
        TEMPLATE_HTML,
        &[
            ("{{LANG}}", &lang),
            ("{{CSP}}", &csp),
            ("{{FAVICON_B64}}", &favicon_b64),
            ("{{TITLE}}", &title),
            ("{{CSS}}", REPORT_CSS),
            ("{{NOSCRIPT_SUMMARY}}", &noscript),
            ("{{DATA_JSON}}", &escaped_json),
            ("{{SCRIPT}}", &script),
        ],
    )
}

/// Single-pass placeholder substitution over `template` only: values written
/// for earlier slots are never re-scanned for later placeholder tokens.
fn assemble_template(template: &str, slots: &[(&str, &str)]) -> String {
    let extra: usize = slots.iter().map(|(_, v)| v.len()).sum();
    let mut out = String::with_capacity(template.len() + extra);
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            out.push_str(&rest[open..]);
            return out;
        };
        let token = &rest[open..open + 2 + close + 2];
        match slots.iter().find(|(k, _)| *k == token) {
            Some((_, value)) => out.push_str(value),
            None => out.push_str(token),
        }
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);
    out
}

/// Concatenated static JS bundle whose exact bytes are hashed into the CSP header.
pub(crate) fn script_bundle() -> String {
    let mut out = String::new();
    for chunk in [
        I18N_JS,
        CORE_JS,
        OVERVIEW_JS,
        GRAPH_JS,
        DSM_JS,
        SERVICES_JS,
        DEEP_ANALYSIS_JS,
        APP_JS,
    ] {
        out.push_str(chunk);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Strict Content-Security-Policy header value with the SHA-256 hash of `script`.
pub(crate) fn build_csp(script: &str) -> String {
    let digest = Sha256::digest(script.as_bytes());
    let b64 = base64_encode(&digest);
    format!(
        "default-src 'none'; script-src 'sha256-{b64}'; style-src 'unsafe-inline'; \
         img-src data:; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';"
    )
}

/// Lossless JSON escaping for embedding inside `<script type="application/json">`.
///
/// Replaces `<`, `>`, `&`, U+2028, and U+2029 with `\uXXXX` escapes so script
/// tag breakouts (`</script>`, `<!--`, `-->`) are structurally impossible while
/// `JSON.parse` / `serde_json::from_str` recover the exact original strings.
pub fn escape_json_for_script(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

/// HTML text escaping for `<title>` and `<noscript>` content.
pub fn escape_html_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Minimal standard Base64 encoder for the 32-byte SHA-256 CSP digest.
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn noscript_summary(payload: &HtmlReportPayload) -> String {
    let status = match payload.summary.status {
        Status::Pass => "pass",
        Status::Fail => "fail",
    };
    let rev = payload.meta.revision.as_deref().unwrap_or("n/a");
    escape_html_text(&format!(
        "Svelo report for {} (rev {}, gate: {}): {} modules, {} dependencies, {} cycles, {} layer violations. Enable JavaScript to use the interactive views.",
        payload.meta.project,
        rev,
        status,
        payload.summary.nodes,
        payload.summary.edges,
        payload.summary.sccs,
        payload.summary.layer_violations
    ))
}
