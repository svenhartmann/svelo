//! Table reader for declared schemas: Prisma `model` blocks and Diesel `table!` macros (ticket 11).
//! Names and schema only, no columns (spec E12).
use super::sql_ddl::{Mention, Note, table};
use std::ops::Range;
use svelo_flow_common::lang_rust;
use svelo_flow_common::lang_text::{ident_end, is_id, matching, next_nonws};

/// Reads the tables one `.prisma` or `.rs` file declares.
pub(super) fn read(
    file: &str,
    text: &str,
    found: &mut Vec<Mention>,
    notes: &mut Vec<(String, Note)>,
) {
    let mut local = Vec::new();
    match file.rsplit('.').next() {
        Some("prisma") => prisma(text, found, &mut local),
        Some("rs") => diesel(text, found, &mut local),
        _ => {}
    }
    notes.extend(local.into_iter().map(|n| (file.to_owned(), n)));
}

fn gap(message: String) -> Note {
    Note { message, gap: true }
}

/// Line of an offset, from the newline offsets built once per file.
pub(super) struct Lines(Vec<usize>);

impl Lines {
    pub(super) fn new(text: &str) -> Self {
        Lines(
            text.bytes()
                .enumerate()
                .filter(|&(_, c)| c == b'\n')
                .map(|(i, _)| i)
                .collect(),
        )
    }

    pub(super) fn at(&self, offset: usize) -> u32 {
        u32::try_from(self.0.partition_point(|&n| n < offset) + 1).unwrap_or(u32::MAX)
    }
}

fn blank(b: &mut [u8], from: usize, to: usize) {
    for c in &mut b[from.min(to)..to] {
        if *c != b'\n' {
            *c = b' ';
        }
    }
}

/// `text` with `//` comments and string contents blanked (offsets and lines kept).
fn prisma_mask(text: &str) -> String {
    let mut b = text.as_bytes().to_vec();
    let n = b.len();
    if text.starts_with('\u{FEFF}') {
        blank(&mut b, 0, 3);
    }
    let mut i = 0;
    while i < n {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = b[i..].iter().position(|&c| c == b'\n').map_or(n, |p| i + p);
                blank(&mut b, i, end);
                i = end;
            }
            b'"' => {
                let mut j = i + 1;
                while j < n && b[j] != b'"' && b[j] != b'\n' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let j = j.min(n);
                blank(&mut b, i + 1, j);
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(b).unwrap_or_default()
}

fn prisma(text: &str, found: &mut Vec<Mention>, notes: &mut Vec<Note>) {
    let mask = prisma_mask(text);
    let (b, lines) = (mask.as_bytes(), Lines::new(text));
    let (mut tables, mut mongo, mut i) = (Vec::new(), false, 0);
    while let Some(s) = next_nonws(b, i) {
        let e = ident_end(b, s);
        let kind = &mask[s..e];
        i = e.max(s + 1);
        if !matches!(
            kind,
            "model" | "view" | "enum" | "type" | "datasource" | "generator"
        ) {
            continue;
        }
        let Some(n) = next_nonws(b, e) else { break };
        let ne = ident_end(b, n);
        let Some(open) = next_nonws(b, ne).filter(|&o| ne > n && b[o] == b'{') else {
            continue;
        };
        let Some(close) = matching(b, open) else {
            let line = lines.at(s);
            notes.push(gap(format!(
                "line {line}: Prisma `{kind} {}` block is not closed; later models of this file are unknown.",
                &mask[n..ne]
            )));
            break;
        };
        let body = open + 1..close;
        match kind {
            "model" => tables.push(model(&mask, text, &lines, (n, ne), body)),
            "datasource" => mongo |= is_mongo(&mask, text, body),
            _ => {} // view, enum, type, generator: no tables (Prisma views are not reported)
        }
        i = close + 1;
    }
    // MongoDB models are collections; a datasource in another file is not seen.
    if !mongo {
        found.extend(tables);
    }
}

fn model(
    mask: &str,
    text: &str,
    lines: &Lines,
    name: (usize, usize),
    body: Range<usize>,
) -> Mention {
    let schema = attr(mask, text, &body, "@@schema")
        .and_then(|(v, _)| v)
        .and_then(|v| table(&v));
    let (table_name, at, pointer, description) = match attr(mask, text, &body, "@@map") {
        Some((v, at)) => (
            v.and_then(|v| table(&v)),
            at,
            "@@map",
            "Prisma @@map names the table.",
        ),
        None => (
            table(&mask[name.0..name.1]),
            name.0,
            "model",
            "Prisma model; the table is named after it (no @@map).",
        ),
    };
    Mention {
        name: table_name,
        schema,
        line: lines.at(at),
        pointer,
        description,
    }
}

/// The first block attribute `key(...)` of a body: its literal (None when not one) and offset.
fn attr(mask: &str, text: &str, body: &Range<usize>, key: &str) -> Option<(Option<String>, usize)> {
    let b = mask.as_bytes();
    for (k, _) in mask[body.clone()].match_indices(key) {
        let at = body.start + k;
        let after = at + key.len();
        if let Some(p) = next_nonws(b, after).filter(|&p| b[p] == b'(' && p < body.end) {
            return Some((arg_literal(mask, text, p + 1), at));
        }
    }
    None
}

/// The string literal at `from`, optionally as `name:` / `map:` argument; escapes other
/// than `\"` and `\\` are no plain value.
fn arg_literal(mask: &str, text: &str, from: usize) -> Option<String> {
    let b = mask.as_bytes();
    let mut p = next_nonws(b, from)?;
    if b[p] != b'"' {
        let e = ident_end(b, p);
        let colon = next_nonws(b, e).filter(|&c| b[c] == b':')?;
        if !matches!(&mask[p..e], "name" | "map") {
            return None;
        }
        p = next_nonws(b, colon + 1)?;
    }
    if b[p] != b'"' {
        return None;
    }
    let close = p + 1 + b[p + 1..].iter().position(|&c| c == b'"')?;
    let raw = text.get(p + 1..close).filter(|s| !s.contains('\n'))?;
    let (mut out, mut chars) = (String::new(), raw.chars());
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => chars.next().filter(|c| matches!(c, '"' | '\\'))?,
            c => c,
        });
    }
    Some(out)
}

fn is_mongo(mask: &str, text: &str, body: Range<usize>) -> bool {
    let b = mask.as_bytes();
    mask[body.clone()]
        .match_indices("provider")
        .map(|(k, _)| body.start + k)
        .filter(|&at| at == 0 || !is_id(b[at - 1]))
        .filter_map(|at| next_nonws(b, at + 8).filter(|&e| b[e] == b'='))
        .any(|eq| arg_literal(mask, text, eq + 1).as_deref() == Some("mongodb"))
}

/// A word `diesel` in code: `diesel::table!`, `use diesel::…`, `extern crate diesel`.
fn diesel_evidence(mask: &str) -> bool {
    let b = mask.as_bytes();
    mask.match_indices("diesel")
        .any(|(k, w)| (k == 0 || !is_id(b[k - 1])) && b.get(k + w.len()).is_none_or(|&c| !is_id(c)))
}

fn diesel(text: &str, found: &mut Vec<Mention>, notes: &mut Vec<Note>) {
    // Cheap exit for the many `.rs` files without any Diesel word (no allocation).
    if !text.contains("iesel") {
        return;
    }
    let mask = lang_rust::mask(text);
    if !(diesel_evidence(&mask) || text.contains("@generated automatically by Diesel CLI")) {
        return;
    }
    let (b, lines) = (mask.as_bytes(), Lines::new(text));
    let mut from = 0;
    while let Some(k) = mask[from..].find("table") {
        let at = from + k;
        from = at + 5;
        let Some(open) = macro_open(&mask, at) else {
            continue;
        };
        let Some(close) = matching(b, open) else {
            notes.push(gap(format!(
                "line {}: Diesel table! macro is not closed; later tables of this file are unknown.",
                lines.at(at)
            )));
            return;
        };
        match head(&mask, text, open, close) {
            Some(m) => found.push(Mention {
                line: lines.at(m.1),
                ..m.0
            }),
            None => notes.push(gap(format!(
                "line {}: Diesel table! macro has no readable table name; the table stays unknown.",
                lines.at(at)
            ))),
        }
        from = close + 1;
    }
}

/// The opening bracket of `table!` / `diesel::table!` whose name starts at `at`.
fn macro_open(mask: &str, at: usize) -> Option<usize> {
    let b = mask.as_bytes();
    let before = &mask[..at];
    let path_ok = match before.strip_suffix("::") {
        Some(p) => p
            .strip_suffix("diesel")
            .is_some_and(|q| !q.bytes().next_back().is_some_and(is_id)),
        None => !before.bytes().next_back().is_some_and(is_id),
    };
    let bang = next_nonws(b, at + 5).filter(|&p| b[p] == b'!' && path_ok)?;
    next_nonws(b, bang + 1).filter(|&o| matches!(b[o], b'{' | b'(' | b'['))
}

/// The mention (line still unset) and the offset of the table name in a macro body:
/// `[use …;] [#[sql_name = "x"]] [schema .] name [(keys)] { … }`.
fn head(mask: &str, text: &str, open: usize, close: usize) -> Option<(Mention, usize)> {
    let b = &mask.as_bytes()[..close];
    let (mut p, mut sql) = (open + 1, None);
    loop {
        p = next_nonws(b, p)?;
        if b[p] == b'#' {
            let o = next_nonws(b, p + 1).filter(|&o| b[o] == b'[')?;
            let c = matching(b, o)?;
            sql = sql_name(mask, text, o + 1, c).or(sql);
            p = c + 1;
        } else if mask[p..].starts_with("use ") {
            p += b[p..].iter().position(|&c| c == b';')? + 1;
        } else {
            break;
        }
    }
    let e = ident_end(b, p);
    if e == p {
        return None;
    }
    let (schema, at, end) = match b.get(e) {
        Some(b'.') => {
            let end = ident_end(b, e + 1);
            (table(&mask[p..e]), e + 1, end)
        }
        _ => (None, p, e),
    };
    if end == at {
        return None;
    }
    let name = match sql {
        Some(v) => v.and_then(|v| table(&v)),
        None => table(&mask[at..end]),
    };
    let mention = Mention {
        name,
        schema,
        line: 0,
        pointer: "table!",
        description: "Diesel table! macro; #[sql_name] overrides the Rust name.",
    };
    Some((mention, at))
}

/// `Some(value)` for an attribute `sql_name = "x"` between `from` and `to` (`Some(None)` when
/// the value is no literal), `None` for any other attribute.
fn sql_name(mask: &str, text: &str, from: usize, to: usize) -> Option<Option<String>> {
    let b = mask.as_bytes();
    let s = next_nonws(b, from).filter(|&s| s < to)?;
    let e = ident_end(b, s);
    let eq = next_nonws(b, e).filter(|&q| &mask[s..e] == "sql_name" && b[q] == b'=' && q < to)?;
    Some(lang_rust::string_at(text, eq + 1).map(|v| v.0))
}
