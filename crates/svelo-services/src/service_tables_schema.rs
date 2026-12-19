//! The schema an ORM declares for a table, read from code only: the text is the language's
//! mask (comments and string contents blanked, quotes and offsets kept), the literal values
//! come from the original at the same offsets, and only keys on the top level of the
//! annotation's own options count (a key inside a nested `{}`, `()` or `[]` does not).
use super::sql_ddl::table;

/// Byte offset of `part` inside `whole`; `part` must be a slice of it.
pub(super) fn at(whole: &str, part: &str) -> usize {
    part.as_ptr() as usize - whole.as_ptr() as usize
}

/// The top-level entries of the bracket opened at `open`: (from, to) between brackets and commas.
fn entries(b: &[u8], open: usize) -> Vec<(usize, usize)> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0, open + 1);
    for (i, &c) in b.iter().enumerate().skip(open) {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    out.push((start, i));
                    break;
                }
            }
            b',' if depth == 1 => {
                out.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
    }
    out
}

/// `from` moved past whitespace.
fn skip(masked: &str, from: usize, to: usize) -> usize {
    from + masked[from..to].len() - masked[from..to].trim_start().len()
}

/// The entries of the options that open at `open`; an entry that is an object literal
/// itself (TypeORM) is replaced by its own entries. Each starts at its first non-space.
fn options(masked: &str, open: usize) -> Vec<(usize, usize)> {
    let b = masked.as_bytes();
    let mut list = Vec::new();
    for (s, e) in entries(b, open) {
        let p = skip(masked, s, e);
        match b.get(p) {
            Some(b'{') => list.extend(entries(b, p)),
            _ => list.push((p, e)),
        }
    }
    list.into_iter()
        .map(|(s, e)| (skip(masked, s, e), e))
        .collect()
}

/// The string literal that starts at `from` (after spaces), without quotes, as a table name.
fn literal_at(masked: &str, orig: &str, from: usize, to: usize) -> Option<String> {
    let v = skip(masked, from, to);
    let q = *masked
        .as_bytes()
        .get(v)
        .filter(|c| matches!(c, b'"' | b'\''))?;
    let close = v + 1 + masked[v + 1..to].find(q as char)?;
    table(&orig[v + 1..close])
}

/// The schema declared in the options that open (`(` or `{`) after `from`: `schema = "s"`,
/// `schema: "s"`, `"schema": "s"` (any case), also inside an object literal that is an
/// entry itself (TypeORM); with `positional` the second plain literal (`ToTable("x", "s")`).
/// A constant or expression stays unknown.
pub(super) fn schema_at(masked: &str, orig: &str, from: usize, positional: bool) -> Option<String> {
    let open = skip(masked, from, masked.len());
    if !matches!(masked.as_bytes().get(open), Some(b'(' | b'{')) {
        return None;
    }
    for (i, (p, e)) in options(masked, open).into_iter().enumerate() {
        let (key, after, quoted) = match masked.as_bytes()[p] {
            q @ (b'"' | b'\'') => {
                let close = p + 1 + masked[p + 1..e].find(q as char)?;
                (&orig[p + 1..close], close + 1, true)
            }
            _ => {
                let n = masked[p..e]
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(e - p);
                (&masked[p..p + n], p + n, false)
            }
        };
        let rest = masked[after..e].trim_start();
        let sep = rest.starts_with(['=', ':']);
        if sep && key.eq_ignore_ascii_case("schema") {
            return literal_at(masked, orig, e - rest.len() + 1, e);
        }
        if positional && i == 1 && quoted && !sep {
            return table(key);
        }
    }
    None
}
