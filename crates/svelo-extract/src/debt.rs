//! Technical-debt marker scan (R11): TODO / FIXME / HACK / XXX.
//!
//! Markers are counted where a comment starts in the language's syntax;
//! the scan is a documented line heuristic, not a parser — a marker
//! inside a string literal can match (see the tests).
//!
//! [`DebtMarker`] and [`MarkerKind`] are shared vocabulary and live in
//! `svelo-core` (the engine aggregates them into `DebtDensity`);
//! they are re-exported here as the producing module's interface.

use crate::lex::{Flavor, Token, tokens};
use crate::walk::Lang;

pub use svelo_core::{DebtMarker, MarkerKind};

/// Every marker occurrence in `content` of file `rel_path`, line by line.
///
/// Documented heuristic (deliberately not a parser):
/// * A line is treated as comment text from the first comment token
///   (`//` or `/*` for C-like languages, `#` for Python, all three
///   for PHP) or, for C-like languages and PHP, when it starts
///   (whitespace ignored) with `*` —
///   a block-comment continuation line.
/// * Markers match case-insensitively on word boundaries, so `TODOS`
///   is not a `TODO`.
/// * Because the comment detection is textual, a marker inside a
///   *string literal* that also opens a comment token can match. That
///   is accepted and pinned by a test; a full lexer is out of scope.
/// * For [`Lang::Rust`], `#[cfg(test)]`-annotated items are skipped so
///   inline test fixtures do not count as production debt.
pub fn scan_debt(rel_path: &str, content: &str, lang: Lang) -> Vec<DebtMarker> {
    const KINDS: [MarkerKind; 4] = [
        MarkerKind::Todo,
        MarkerKind::Fixme,
        MarkerKind::Hack,
        MarkerKind::Xxx,
    ];
    let mut mask = RustCfgTestMask::new(content, lang);
    let mut markers = Vec::new();
    let mut offset = 0usize;
    for (index, raw_line) in content.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += raw_line.len();
        let line = raw_line
            .strip_suffix('\n')
            .map_or(raw_line, |l| l.strip_suffix('\r').unwrap_or(l));
        let found = mask.line_markers(line, line_start, lang);
        for (slot, kind) in KINDS.into_iter().enumerate() {
            if found[slot] {
                markers.push(DebtMarker {
                    kind,
                    line: index as u32 + 1,
                    file: rel_path.to_string(),
                });
            }
        }
    }
    markers
}

/// Sorted, non-overlapping byte ranges of Rust `#[cfg(test)]` items to skip.
struct RustCfgTestMask {
    ranges: Vec<(usize, usize)>,
    cursor: usize,
}

impl RustCfgTestMask {
    fn new(content: &str, lang: Lang) -> Self {
        if lang != Lang::Rust || !content.contains("cfg") {
            return Self {
                ranges: Vec::new(),
                cursor: 0,
            };
        }
        let mut toks = tokens(content, Flavor::Rust);
        toks.retain(|t| t.text != "\n");
        let mut ranges = Vec::new();
        let mut i = 0;
        while i < toks.len() {
            if Self::is_cfg_test_attr(&toks[i..]) {
                let start = toks[i].start;
                let (next_i, end) = Self::skip_item(&toks, i + 7, content.len());
                ranges.push((start, end));
                i = next_i;
            } else {
                i += 1;
            }
        }
        Self { ranges, cursor: 0 }
    }

    fn line_markers(&mut self, line: &str, line_start: usize, lang: Lang) -> [bool; 4] {
        let line_end = line_start + line.len();
        while self.cursor < self.ranges.len() && self.ranges[self.cursor].1 <= line_start {
            self.cursor += 1;
        }
        if self.cursor >= self.ranges.len() || self.ranges[self.cursor].0 >= line_end {
            return comment_text(line, lang).map_or([false; 4], |c| comment_markers(c.as_bytes()));
        }
        let mut found = [false; 4];
        let mut pos = line_start;
        let mut idx = self.cursor;
        while pos < line_end {
            let next_skip = self.ranges.get(idx).map_or(line_end, |r| r.0.min(line_end));
            if pos < next_skip {
                Self::merge_segment(
                    &line[pos - line_start..next_skip - line_start],
                    lang,
                    &mut found,
                );
            }
            let Some(&(skip_start, skip_end)) = self.ranges.get(idx) else {
                break;
            };
            if skip_start >= line_end {
                break;
            }
            pos = skip_end.min(line_end);
            if skip_end <= line_end {
                idx += 1;
            }
        }
        self.cursor = idx;
        found
    }

    fn merge_segment(segment: &str, lang: Lang, found: &mut [bool; 4]) {
        let Some(comment) = comment_text(segment, lang) else {
            return;
        };
        for (slot, hit) in found.iter_mut().zip(comment_markers(comment.as_bytes())) {
            *slot |= hit;
        }
    }

    fn is_cfg_test_attr(slice: &[Token<'_>]) -> bool {
        const PATTERN: [&str; 7] = ["#", "[", "cfg", "(", "test", ")", "]"];
        slice.len() >= PATTERN.len()
            && slice[..PATTERN.len()]
                .iter()
                .zip(PATTERN)
                .all(|(tok, expected)| !tok.literal && tok.text == expected)
    }

    fn is_token(tok: Option<&Token<'_>>, expected: &str) -> bool {
        tok.is_some_and(|t| !t.literal && t.text == expected)
    }

    fn skip_balanced(toks: &[Token<'_>], mut i: usize, open: &str, close: &str) -> usize {
        let mut depth = 0usize;
        while i < toks.len() {
            let tok = &toks[i];
            i += 1;
            if tok.literal {
                continue;
            }
            if tok.text == open {
                depth += 1;
            } else if tok.text == close {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i;
                }
            }
        }
        i
    }

    /// Skip a bounded Rust visibility restriction like `(crate)` or
    /// `(in crate::a::b)`. Stops immediately on non-visibility tokens
    /// (`{`, `}`, `;`, `(`, literals, ...) or at `MAX_VIS_TOKENS` so
    /// lookahead stays O(1) even on malformed input such as `pub( }`.
    fn skip_pub_visibility(toks: &[Token<'_>], open_paren: usize) -> Option<usize> {
        const MAX_VIS_TOKENS: usize = 32;
        let start = open_paren + 1;
        let limit = toks.len().min(start.saturating_add(MAX_VIS_TOKENS));
        let mut i = start;
        while i < limit {
            let tok = &toks[i];
            if tok.literal {
                return None;
            }
            if tok.text == ")" {
                return (i > start).then_some(i + 1);
            }
            let valid = tok.text == ":"
                || tok
                    .text
                    .starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'));
            if !valid {
                return None;
            }
            i += 1;
        }
        None
    }

    fn is_semicolon_item(toks: &[Token<'_>], mut i: usize) -> bool {
        if Self::is_token(toks.get(i), "pub") {
            i += 1;
            if Self::is_token(toks.get(i), "(") {
                let Some(after_vis) = Self::skip_pub_visibility(toks, i) else {
                    return false;
                };
                i = after_vis;
            }
        }
        for _ in 0..4 {
            if toks
                .get(i)
                .is_some_and(|t| !t.literal && matches!(t.text, "default" | "unsafe" | "async"))
            {
                i += 1;
            } else {
                break;
            }
        }
        match toks.get(i).filter(|t| !t.literal).map(|t| t.text) {
            Some("use" | "static" | "type" | "let") => true,
            Some("const") => !toks
                .get(i + 1)
                .is_some_and(|t| !t.literal && matches!(t.text, "fn" | "unsafe" | "extern")),
            Some("extern") => Self::is_token(toks.get(i + 1), "crate"),
            _ => false,
        }
    }

    fn skip_leading_attrs(toks: &[Token<'_>], mut i: usize) -> usize {
        while Self::is_token(toks.get(i), "#") && Self::is_token(toks.get(i + 1), "[") {
            i = Self::skip_balanced(toks, i + 1, "[", "]");
        }
        i
    }

    fn skip_item(toks: &[Token<'_>], i: usize, eof: usize) -> (usize, usize) {
        let mut i = Self::skip_leading_attrs(toks, i);
        let semicolon_only = Self::is_semicolon_item(toks, i);
        let (mut parens, mut braces) = (0usize, 0usize);
        while i < toks.len() {
            let tok = &toks[i];
            if !tok.literal
                && let Some(done) =
                    Self::step_item_token(tok, i, semicolon_only, &mut parens, &mut braces)
            {
                return done;
            }
            i += 1;
        }
        (toks.len(), eof)
    }

    fn step_item_token(
        tok: &Token<'_>,
        i: usize,
        semicolon_only: bool,
        parens: &mut usize,
        braces: &mut usize,
    ) -> Option<(usize, usize)> {
        match tok.text {
            "(" | "[" => *parens += 1,
            ")" | "]" => *parens = parens.saturating_sub(1),
            "{" => *braces += 1,
            "}" if *braces == 0 => return Some((i, tok.start)),
            "}" => {
                *braces -= 1;
                if *braces == 0 && *parens == 0 && !semicolon_only {
                    return Some((i + 1, tok.end));
                }
            }
            ";" if *braces == 0 && *parens == 0 => return Some((i + 1, tok.end)),
            _ => {}
        }
        None
    }
}

/// Zero-allocation single-pass ASCII case-insensitive word scan for
/// `[TODO, FIXME, HACK, XXX]`.
fn comment_markers(bytes: &[u8]) -> [bool; 4] {
    let mut found = [false; 4];
    let mut i = 0;
    while i < bytes.len() {
        if !is_word_char(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_word_char(bytes[i]) {
            i += 1;
        }
        let word = &bytes[start..i];
        match word.len() {
            3 if word.eq_ignore_ascii_case(b"XXX") => found[3] = true,
            4 if word.eq_ignore_ascii_case(b"TODO") => found[0] = true,
            4 if word.eq_ignore_ascii_case(b"HACK") => found[2] = true,
            5 if word.eq_ignore_ascii_case(b"FIXME") => found[1] = true,
            _ => {}
        }
    }
    found
}

/// The comment text of a line, `None` when the line carries no comment.
/// Python comments start with `#`, C-like ones with `//`, `/*` or `*`;
/// PHP knows both, and the comment token that comes first wins.
fn comment_text(line: &str, lang: Lang) -> Option<&str> {
    let trimmed = line.trim_start();
    let hash = || trimmed.split_once('#').map(|(_, rest)| rest);
    match lang {
        Lang::Py | Lang::Ruby => hash(),
        // Both are suffixes of the line, so the longer one starts first.
        Lang::Php => [c_comment(trimmed), hash()]
            .into_iter()
            .flatten()
            .max_by_key(|rest| rest.len()),
        _ => c_comment(trimmed),
    }
}

/// The comment text of a C-like line (`//`, `/* */`, `*` continuation).
fn c_comment(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix("/*") {
        return Some(rest.trim_end_matches("*/"));
    }
    if trimmed.starts_with('*') {
        return Some(trimmed.trim_start_matches('*').trim());
    }
    trimmed.split_once("//").map(|(_, rest)| rest)
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::Lang;

    fn kinds(markers: &[DebtMarker]) -> Vec<(MarkerKind, u32)> {
        markers.iter().map(|m| (m.kind, m.line)).collect()
    }

    #[test]
    fn markers_are_found_in_three_languages() {
        let ts = "// TODO: split this\nconst a = 1; // fixme later\n/* HACK tight loop */\n/**\n * xxx unclear\n */\n";
        let found = scan_debt("a.ts", ts, Lang::Ts);
        assert_eq!(
            kinds(&found),
            vec![
                (MarkerKind::Todo, 1),
                (MarkerKind::Fixme, 2),
                (MarkerKind::Hack, 3),
                (MarkerKind::Xxx, 5),
            ]
        );
        for marker in &found {
            assert_eq!(marker.file, "a.ts");
        }

        let py = "# TODO rewrite\nx = 1  # FIXME: slow\n";
        assert_eq!(
            kinds(&scan_debt("m.py", py, Lang::Py)),
            vec![(MarkerKind::Todo, 1), (MarkerKind::Fixme, 2)]
        );

        let java = "class A { // Xxx revisit\n}\n";
        assert_eq!(
            kinds(&scan_debt("A.java", java, Lang::Java)),
            vec![(MarkerKind::Xxx, 1)]
        );
    }

    #[test]
    fn markers_in_code_not_comment_do_not_match() {
        // No comment token on the line: identifiers/strings alone are
        // never markers.
        let code = "const TODO = 1;\nfixme();\nlet hack = computeXXX();\n";
        assert!(scan_debt("a.ts", code, Lang::Ts).is_empty());
    }

    #[test]
    fn word_boundaries_reject_longer_identifiers() {
        assert!(scan_debt("a.ts", "// TODOS later\n", Lang::Ts).is_empty());
        // A hyphen is a word boundary, so hyphenated suffixes still
        // carry the marker itself.
        assert_eq!(
            kinds(&scan_debt("a.ts", "// FIXME-DINGENS\n", Lang::Ts)),
            vec![(MarkerKind::Fixme, 1)]
        );
        assert_eq!(
            kinds(&scan_debt("a.ts", "// TODO-dingens\n", Lang::Ts)),
            vec![(MarkerKind::Todo, 1)]
        );
    }

    #[test]
    fn marker_inside_a_string_with_comment_token_is_a_documented_heuristic() {
        // The detection is textual: a string containing `// TODO` opens a
        // pseudo-comment and matches. Accepted and pinned, see the doc.
        assert_eq!(
            kinds(&scan_debt(
                "a.ts",
                "const url = \"http://x// TODO fake\";\n",
                Lang::Ts
            )),
            vec![(MarkerKind::Todo, 1)]
        );
    }

    #[test]
    fn python_hash_never_matches_without_comment_token() {
        assert!(scan_debt("m.py", "TODO = '# not a comment'\n", Lang::Py).is_empty());
    }

    #[test]
    fn signature_is_stable() {
        let f: fn(&str, &str, Lang) -> Vec<DebtMarker> = scan_debt;
        let _ = f;
    }

    #[test]
    fn php_counts_hash_slash_and_block_comments() {
        let php = "<?php\n# TODO: hash comment\n$a = 1; // FIXME slash\n/* HACK block */\n * xxx continued\n";
        assert_eq!(
            kinds(&scan_debt("a.php", php, Lang::Php)),
            vec![
                (MarkerKind::Todo, 2),
                (MarkerKind::Fixme, 3),
                (MarkerKind::Hack, 4),
                (MarkerKind::Xxx, 5),
            ]
        );
    }

    // SPEC: R5
    #[test]
    fn rust_cfg_test_blocks_are_skipped_while_prod_and_doc_comments_remain() {
        let rs = "\
//! HACK: crate doc marker
/// FIXME: item doc marker
fn before() { // TODO: prod before
}

#[cfg(test)]
mod tests {
    // TODO: skipped line comment
    /// FIXME: skipped doc comment
    /* HACK: skipped block comment */
    fn nested() {
        if true {
            let s = \"} // TODO: fake close in string\";
            let r = r#\"} // FIXME: fake close in raw string\"#;
            let c = '}'; // HACK: fake close in char
            // } line comment brace must not end cfg(test)
            // TODO: still inside cfg(test) after line comment brace
            /* } block comment brace */ // XXX: still inside cfg(test)
            /* outer /* } */ inner */ // TODO: nested block comment
        }
    }
}

#[cfg(test)]
fn test_helper() {
    // FIXME: skipped standalone cfg(test) fn
}

/* XXX: prod after */
fn after() {} // TODO: trailing prod
";
        assert_eq!(
            kinds(&scan_debt("lib.rs", rs, Lang::Rust)),
            vec![
                (MarkerKind::Hack, 1),
                (MarkerKind::Fixme, 2),
                (MarkerKind::Todo, 3),
                (MarkerKind::Xxx, 29),
                (MarkerKind::Todo, 30),
            ]
        );
    }

    // SPEC: R5
    #[test]
    fn rust_cfg_test_semicolon_items_and_lookalikes_do_not_swallow_prod_markers() {
        let rs = "\
#[cfg(test)]
mod external_tests;
// TODO: prod after cfg(test) mod decl
#[cfg(test)]
#[path = \"extra_tests.rs\"]
mod path_tests;
// FIXME: prod after stacked attr mod decl
#[cfg(test)]
use crate::test_util::fixture;
// HACK: prod after cfg(test) use
#[cfg(test)]
use crate::test_util::{a, b};
// XXX: prod after cfg(test) grouped use
#[cfg(not(test))]
mod prod_only {
    // TODO: keep cfg(not(test))
}
#[cfg(feature = \"test\")]
mod feature_gated {
    // FIXME: keep cfg(feature = test)
}
#[cfg(test_helpers)]
mod helper_gated {
    // HACK: keep cfg(test_helpers)
}
// Mentioning #[cfg(test)] in a comment must not hide the next prod block
fn real() {
    // XXX: keep after comment mentioning cfg(test)
}
#[cfg(test)]
mod skipped {
    // TODO: must be skipped
}
";
        assert_eq!(
            kinds(&scan_debt("items.rs", rs, Lang::Rust)),
            vec![
                (MarkerKind::Todo, 3),
                (MarkerKind::Fixme, 7),
                (MarkerKind::Hack, 10),
                (MarkerKind::Xxx, 13),
                (MarkerKind::Todo, 16),
                (MarkerKind::Fixme, 20),
                (MarkerKind::Hack, 24),
                (MarkerKind::Xxx, 28),
            ]
        );
    }

    // SPEC: R5
    #[test]
    fn rust_cfg_test_handles_multibyte_utf8_at_line_and_comment_boundaries() {
        let rs = "\
// ä€🦀 TODO: utf8 prod before
#[cfg(test)]
mod utf8_tests {
    let s = \"ä€🦀} // TODO inside utf8 string\";
    // ä€🦀 } TODO inside utf8 line comment
    /* ä€🦀 } FIXME inside utf8 block comment */
    let c = '🦀'; // HACK after utf8 char
    // XXX at line end with 🦀
}
// TODO: prod after utf8 🦀
/* € */ // FIXME: prod after block comment ä
#[cfg(test)]
mod unclosed_tail { // ä€🦀";
        assert_eq!(
            kinds(&scan_debt("utf8.rs", rs, Lang::Rust)),
            vec![
                (MarkerKind::Todo, 1),
                (MarkerKind::Todo, 10),
                (MarkerKind::Fixme, 11),
            ]
        );
    }

    // SPEC: R5
    #[test]
    fn rust_cfg_test_large_nested_and_repeated_inputs_are_linear() {
        let mut repeated_blocks = "#[cfg(test)] mod t {\n// TODO\n}\n".repeat(20_000);
        repeated_blocks.push_str("// FIXME: tail\n");
        assert_eq!(
            kinds(&scan_debt("blocks.rs", &repeated_blocks, Lang::Rust)),
            vec![(MarkerKind::Fixme, 60_001)]
        );

        let mut repeated_semis = "#[cfg(test)] use a::b;\n".repeat(20_000);
        repeated_semis.push_str("// HACK: tail\n");
        assert_eq!(
            kinds(&scan_debt("semis.rs", &repeated_semis, Lang::Rust)),
            vec![(MarkerKind::Hack, 20_001)]
        );

        let deep = format!(
            "#[cfg(test)] mod deep {{{}// TODO\n{}\n// XXX: after\n",
            "{".repeat(20_000),
            "}".repeat(20_001)
        );
        assert_eq!(
            kinds(&scan_debt("deep.rs", &deep, Lang::Rust)),
            vec![(MarkerKind::Xxx, 3)]
        );

        let unclosed = format!("#[cfg(test)] mod u {{{}// TODO", "{".repeat(20_000));
        assert!(scan_debt("unclosed.rs", &unclosed, Lang::Rust).is_empty());
    }

    // SPEC: R5
    #[test]
    fn rust_cfg_test_malformed_lookahead_stays_bounded() {
        assert!(!RustCfgTestMask::is_semicolon_item(
            &tokens("pub( } ) use foo;", Flavor::Rust),
            0,
        ));
        assert!(!RustCfgTestMask::is_semicolon_item(
            &tokens("pub( ; ) use foo;", Flavor::Rust),
            0,
        ));
        assert!(!RustCfgTestMask::is_semicolon_item(
            &tokens("pub( { ) use foo;", Flavor::Rust),
            0,
        ));
        let over_cap = format!("pub({}) use foo;", "a ".repeat(40));
        assert!(!RustCfgTestMask::is_semicolon_item(
            &tokens(&over_cap, Flavor::Rust),
            0,
        ));
        assert!(RustCfgTestMask::is_semicolon_item(
            &tokens("pub(crate) use foo::{a, b};", Flavor::Rust),
            0,
        ));
        assert!(RustCfgTestMask::is_semicolon_item(
            &tokens("pub(in crate::a::b) use foo::{a, b};", Flavor::Rust),
            0,
        ));

        let mut pub_unclosed = "#[cfg(test)] pub( }\n".repeat(20_000);
        pub_unclosed.push_str("// TODO: after pub_unclosed\n");
        assert_eq!(
            kinds(&scan_debt("pub_unclosed.rs", &pub_unclosed, Lang::Rust)),
            vec![(MarkerKind::Todo, 20_001)]
        );

        let attr_unclosed = "#[cfg(test)] #[a( }\n".repeat(20_000);
        assert!(scan_debt("attr_unclosed.rs", &attr_unclosed, Lang::Rust).is_empty());

        let mut extern_unclosed = "#[cfg(test)] extern \"C\" ( }\n".repeat(20_000);
        extern_unclosed.push_str("// FIXME: after extern_unclosed\n");
        assert_eq!(
            kinds(&scan_debt(
                "extern_unclosed.rs",
                &extern_unclosed,
                Lang::Rust
            )),
            vec![(MarkerKind::Fixme, 20_001)]
        );

        let mut pub_vis_use =
            "#[cfg(test)] pub(in crate::a::b) use x::{a, b} /* TODO */;\n".repeat(20_000);
        pub_vis_use.push_str("// HACK: after pub_vis_use\n");
        assert_eq!(
            kinds(&scan_debt("pub_vis_use.rs", &pub_vis_use, Lang::Rust)),
            vec![(MarkerKind::Hack, 20_001)]
        );
    }
}
