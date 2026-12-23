//! Single-pass linear YAML frontmatter parser for ADR `guards` / `svelo_rules`.
//!
//! Handles column-0 and indented block sequences, flow sequences, single scalar
//! values, quoted strings preserving `#` and escapes, and trailing `#` comments.
//! Any malformed or non-string guard value is surfaced as a visible invalid
//! guard entry instead of being silently dropped.

use std::borrow::Cow;
use std::iter::Peekable;
use std::str::Lines;

/// Parse YAML frontmatter starting at the opening `---` line, invoking `emit`
/// for each extracted (or visibly invalid) guard value. Returns `false` if the
/// frontmatter block is not closed by `---` or `...`.
pub(crate) fn parse_frontmatter(
    lines: &mut Peekable<Lines<'_>>,
    emit: &mut dyn FnMut(&str),
) -> bool {
    if lines.next().is_none() {
        return false;
    }
    let mut in_guards_list = false;
    for line in lines {
        let end_trimmed = line.trim_end();
        if end_trimmed == "---" || end_trimmed == "..." {
            return true;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if !indented && !is_seq_item_line(line) {
            in_guards_list = handle_top_level_key(line, emit);
        } else if in_guards_list {
            in_guards_list = handle_block_line(trimmed, emit);
        }
    }
    false
}

fn handle_block_line(trimmed: &str, emit: &mut dyn FnMut(&str)) -> bool {
    if !is_seq_item_line(trimmed) {
        emit_invalid(trimmed, emit);
        return false;
    }
    let rest = trimmed.strip_prefix('-').unwrap_or("").trim();
    let cleaned = strip_yaml_comment(rest).trim();
    parse_guard_item(cleaned, emit);
    true
}

fn handle_top_level_key(line: &str, emit: &mut dyn FnMut(&str)) -> bool {
    let Some((raw_key, raw_val)) = line.split_once(':') else {
        return false;
    };
    let key = raw_key.trim();
    if key != "guards" && key != "svelo_rules" {
        return false;
    }
    let val = strip_yaml_comment(raw_val.trim()).trim();
    if val.is_empty() {
        return true;
    }
    if val.starts_with('[') {
        parse_flow_sequence(val, emit);
        return false;
    }
    if val.starts_with('{') || is_block_scalar_indicator(val) {
        emit_invalid(val, emit);
        return false;
    }
    parse_guard_item(val, emit);
    false
}

fn parse_flow_sequence(val: &str, emit: &mut dyn FnMut(&str)) {
    let Some(inner) = val.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        emit_invalid(val, emit);
        return;
    };
    let inner = inner.trim();
    if inner.is_empty() {
        return;
    }
    let mut items = Vec::new();
    let Some(()) = split_flow_items(inner, &mut items) else {
        emit_invalid(val, emit);
        return;
    };
    for item in items {
        parse_guard_item(item, emit);
    }
}

fn split_flow_items<'a>(inner: &'a str, out: &mut Vec<&'a str>) -> Option<()> {
    let bytes = inner.as_bytes();
    let (mut quote, mut depth, mut start, mut i) = (0u8, 0usize, 0usize, 0usize);
    while i < bytes.len() {
        if quote != 0 {
            let (next_i, closed) = advance_quoted(bytes, i, quote);
            if closed {
                quote = 0;
            }
            i = next_i;
            continue;
        }
        if step_flow_byte(bytes, i, &mut quote, &mut depth)? {
            out.push(inner[start..i].trim());
            start = i + 1;
        }
        i += 1;
    }
    if quote != 0 || depth != 0 {
        return None;
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    Some(())
}

fn step_flow_byte(bytes: &[u8], i: usize, quote: &mut u8, depth: &mut usize) -> Option<bool> {
    match bytes[i] {
        b @ (b'"' | b'\'') if is_quote_start(bytes, i) => *quote = b,
        b'[' | b'{' => *depth += 1,
        b']' | b'}' => *depth = depth.checked_sub(1)?,
        b',' if *depth == 0 => return Some(true),
        _ => {}
    }
    Some(false)
}

fn parse_guard_item(raw: &str, emit: &mut dyn FnMut(&str)) {
    if raw.is_empty() {
        emit_invalid("-", emit);
        return;
    }
    if raw.starts_with('"') {
        match parse_double_quoted(raw).filter(|s| !s.trim().is_empty()) {
            Some(val) => emit(val.trim()),
            None => emit_invalid(raw, emit),
        }
        return;
    }
    if raw.starts_with('\'') {
        match parse_single_quoted(raw).filter(|s| !s.trim().is_empty()) {
            Some(val) => emit(val.trim()),
            None => emit_invalid(raw, emit),
        }
        return;
    }
    if raw.starts_with('`') {
        match raw
            .strip_prefix('`')
            .and_then(|s| s.strip_suffix('`'))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(val) => emit(val),
            None => emit_invalid(raw, emit),
        }
        return;
    }
    if raw.starts_with(['[', '{']) || is_seq_item_line(raw) || is_yaml_mapping_scalar(raw) {
        emit_invalid(raw, emit);
        return;
    }
    emit(raw);
}

fn parse_double_quoted(raw: &str) -> Option<Cow<'_, str>> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' {
        return None;
    }
    let mut has_escape = false;
    let mut i = 1;
    while i < bytes.len() {
        let (next_i, closed) = advance_quoted(bytes, i, b'"');
        if bytes[i] == b'\\' {
            if i + 1 >= bytes.len() {
                return None;
            }
            has_escape = true;
        } else if closed {
            if next_i != bytes.len() {
                return None;
            }
            return Some(unescape_double(&raw[1..i], has_escape));
        }
        i = next_i;
    }
    None
}

fn unescape_double(inner: &str, has_escape: bool) -> Cow<'_, str> {
    if !has_escape {
        return Cow::Borrowed(inner);
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(next) = chars.next()
        {
            match next {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' | '\\' | '/' => out.push(next),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

fn parse_single_quoted(raw: &str) -> Option<Cow<'_, str>> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'\'' {
        return None;
    }
    let mut has_escape = false;
    let mut i = 1;
    while i < bytes.len() {
        let (next_i, closed) = advance_quoted(bytes, i, b'\'');
        if bytes[i] == b'\'' && !closed {
            has_escape = true;
        } else if closed {
            if next_i != bytes.len() {
                return None;
            }
            let inner = &raw[1..i];
            return Some(if has_escape {
                Cow::Owned(inner.replace("''", "'"))
            } else {
                Cow::Borrowed(inner)
            });
        }
        i = next_i;
    }
    None
}

fn strip_yaml_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let (mut quote, mut i) = (0u8, 0usize);
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            let (next_i, closed) = advance_quoted(bytes, i, quote);
            if closed {
                quote = 0;
            }
            i = next_i;
            continue;
        }
        if (b == b'"' || b == b'\'') && is_quote_start(bytes, i) {
            quote = b;
        } else if b == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')) {
            return s[..i].trim_end();
        }
        i += 1;
    }
    s.trim_end()
}

fn advance_quoted(bytes: &[u8], i: usize, quote: u8) -> (usize, bool) {
    let b = bytes[i];
    if quote == b'"' {
        if b == b'\\' {
            return (i + 2, false);
        }
        return (i + 1, b == b'"');
    }
    if b == b'\'' {
        if bytes.get(i + 1) == Some(&b'\'') {
            return (i + 2, false);
        }
        return (i + 1, true);
    }
    (i + 1, false)
}

fn is_quote_start(bytes: &[u8], i: usize) -> bool {
    i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'[' | b',' | b'{')
}

fn is_seq_item_line(s: &str) -> bool {
    s == "-" || s.starts_with("- ") || s.starts_with("-\t")
}

fn is_block_scalar_indicator(val: &str) -> bool {
    matches!(val, "|" | ">" | "|+" | "|-" | ">+" | ">-")
}

fn is_yaml_mapping_scalar(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes
        .iter()
        .enumerate()
        .any(|(i, &b)| b == b':' && matches!(bytes.get(i + 1), None | Some(b' ' | b'\t')))
}

fn emit_invalid(raw: &str, emit: &mut dyn FnMut(&str)) {
    let marker = format!("invalid-frontmatter:{raw}");
    emit(&marker);
}
