//! The head check of the Liquibase reader: a file is a changelog (or mapper) by the first 8 KiB
//! of its text. A prolog that does not end inside the head (licence header, comments) says
//! nothing about the root: under the size limit the whole text decides, over it the file is an
//! error, never an empty read. Later YAML documents with a `databaseChangeLog` are not read.
use std::path::Path;
use svelo_flow_common::project_files::read_repo_file;

pub(super) const HEAD: usize = 8192;
/// Most attributes of one element a changelog or mapper XML may have.
pub(super) const ATTRIBUTES: usize = 2000;

/// Index after the `>` that ends a DOCTYPE (an internal subset in `[…]` may hold `>`).
pub(super) fn doctype_end(text: &str) -> Option<usize> {
    let mut subset = false;
    for (i, c) in text.char_indices() {
        match c {
            '[' => subset = true,
            ']' => subset = false,
            '>' if !subset => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// Whether the head ends before the root is known: only prolog (XML), only comments and
/// directives (YAML) or only `{` (JSON) was read, or a prolog part or the root's name is cut off.
pub(super) fn open(ext: &str, head: &str) -> bool {
    let head = head.trim_start_matches('\u{feff}');
    match ext {
        "xml" => xml_open(head),
        "json" => matches!(head.trim(), "" | "{"),
        "yaml" | "yml" => head.lines().all(|l| {
            let l = l.trim();
            l.is_empty() || l.starts_with(['#', '%']) || l == "---" || l == "..."
        }),
        _ => false,
    }
}

fn xml_open(head: &str) -> bool {
    let mut rest = head.trim_start();
    loop {
        let skipped = if let Some(t) = rest.strip_prefix("<?") {
            t.split_once("?>").map(|(_, r)| r)
        } else if let Some(t) = rest.strip_prefix("<!--") {
            t.split_once("-->").map(|(_, r)| r)
        } else if let Some(t) = rest.strip_prefix("<!DOCTYPE") {
            doctype_end(t).map(|n| &t[n..])
        } else {
            break;
        };
        match skipped {
            Some(r) => rest = r.trim_start(),
            None => return true,
        }
    }
    rest.is_empty()
        || (rest.starts_with('<')
            && !rest.contains(|c: char| c.is_whitespace() || c == '>' || c == '/'))
}

/// The text the root is decided from: the head, or the whole text when the head is still prolog.
pub(super) fn scanned<'a>(ext: &str, text: &'a str) -> &'a str {
    let head = &text[..text.floor_char_boundary(HEAD)];
    if open(ext, head) { text } else { head }
}

/// A line that is a top-level `databaseChangeLog:` key.
pub(super) fn is_root_key(line: &str) -> bool {
    let key = line.trim_end();
    [
        "databaseChangeLog:",
        "\"databaseChangeLog\":",
        "'databaseChangeLog':",
    ]
    .iter()
    .any(|k| key.starts_with(k))
}

/// The line of a `databaseChangeLog` key in a YAML document after the first one.
pub(super) fn later_changelog(ext: &str, text: &str) -> Option<u32> {
    if !matches!(ext, "yaml" | "yml") {
        return None;
    }
    let (mut content, mut later, mut scalar) = (false, false, false);
    for (n, line) in text.lines().enumerate() {
        if let Some(rest) = line.strip_prefix("---") {
            later |= content;
            scalar = rest.trim_start().starts_with(['|', '>']);
        }
        content |= !line.trim().is_empty() && !line.starts_with(['#', '%', '-']);
        if later && !scalar && is_root_key(line) {
            return Some(n as u32 + 1);
        }
    }
    None
}

/// The bytes the reader needs of a file whose head is no changelog: the whole file when the
/// head is still prolog (an error over `limit`), or a YAML stream with a later changelog.
pub(super) fn source(
    root: &Path,
    rel: &str,
    ext: &str,
    limit: u64,
    head: &[u8],
) -> Option<std::io::Result<Vec<u8>>> {
    let text = String::from_utf8_lossy(head);
    if open(ext, &text) {
        // Over the limit only XML is an error (the evidence is the mapper); YAML/JSON stay silent.
        let whole = read_repo_file(root, Path::new(rel), limit);
        return Some(if ext == "xml" {
            whole
        } else {
            Ok(whole.unwrap_or_default())
        });
    }
    if !matches!(ext, "yaml" | "yml") {
        return None;
    }
    let whole = read_repo_file(root, Path::new(rel), limit).unwrap_or_else(|_| head.to_vec());
    later_changelog(ext, &String::from_utf8_lossy(&whole)).map(|_| Ok(whole))
}

/// Whether a `sql` change holds DDL: a statement (start of the text or after a `;`) begins with
/// `create|alter|drop|rename`, then only modifiers, then `table|view|index|trigger|procedure|
/// function|sequence`. A bounded word scan, no parser; a `;` inside a string literal is an
/// accepted false positive.
pub(super) fn is_ddl(sql: &str) -> bool {
    strip_comments(sql).split(';').any(|statement| {
        let mut words = statement
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase);
        let verb = words.next();
        matches!(
            verb.as_deref(),
            Some("create" | "alter" | "drop" | "rename")
        ) && words
            .find(|w| {
                !matches!(
                    w.as_str(),
                    "or" | "replace"
                        | "unique"
                        | "temp"
                        | "temporary"
                        | "global"
                        | "unlogged"
                        | "materialized"
                        | "clustered"
                        | "nonclustered"
                        | "if"
                        | "not"
                        | "exists"
                )
            })
            .is_some_and(|w| {
                matches!(
                    w.as_str(),
                    "table" | "view" | "index" | "trigger" | "procedure" | "function" | "sequence"
                )
            })
    })
}

/// The text without `-- …` to line end and `/* … */` comments (an unclosed one runs to the end).
fn strip_comments(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut rest = sql;
    while let Some(i) = rest.find(['-', '/']) {
        let (head, tail) = rest.split_at(i);
        out.push_str(head);
        rest = if let Some(t) = tail.strip_prefix("--") {
            t.find('\n').map_or("", |n| &t[n..])
        } else if let Some(t) = tail.strip_prefix("/*") {
            out.push(' ');
            t.split_once("*/").map_or("", |(_, r)| r)
        } else {
            out.push_str(&tail[..1]);
            &tail[1..]
        };
    }
    out.push_str(rest);
    out
}

/// The line of the first element with more than `ATTRIBUTES` attributes (counted by their quoted
/// values; comments, CDATA and processing instructions are skipped). roxmltree checks the
/// attributes of one element against each other (measured: 235 KB of attributes 0.7 s, 470 KB 2.7 s).
pub(super) fn too_many_attributes(text: &str) -> Option<u32> {
    let b = text.as_bytes();
    let (mut i, mut count, mut quote, mut tag) = (0, 0usize, None, false);
    while i < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            quote = (c != q).then_some(q);
        } else if tag {
            match c {
                b'"' | b'\'' => (quote, count) = (Some(c), count + 1),
                b'>' => tag = false,
                _ => {}
            }
        } else if c == b'<' {
            let rest = &text[i..];
            let skip = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")]
                .iter()
                .find(|(open, _)| rest.starts_with(open));
            if let Some((open, close)) = skip {
                i += rest[open.len()..]
                    .find(close)
                    .map_or(rest.len(), |n| n + open.len());
            } else {
                (tag, count) = (true, 0);
            }
        }
        if count > ATTRIBUTES {
            return Some(text[..i].matches('\n').count() as u32 + 1);
        }
        i += 1;
    }
    None
}
