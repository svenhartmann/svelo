//! SQL string literals in C# (ADR 0012): regular, verbatim (`@"…"`), raw (`"""…"""`) and
//! interpolated (`$"…"`) strings, read in one pass with the comment and string state of
//! the shared C# lexer. A literal is read when it sits in an SQL position
//! ([`super::access_api`]); other literals only become candidates for known tables.
use super::access::{
    Accesses, HOLE, MAX_LITERAL_BYTES, Outcome, Reader, escape, is_procedure_call, starts_like_dml,
};
use super::access_api::{CSHARP, Frame, Lead, Positions};
use super::sql_ddl::{Dialect, Note};
use svelo_flow_common::lang_csharp::{Token, token_at};

/// Prefix and delimiters of a string literal.
#[derive(Clone, Copy)]
struct Form {
    dollars: usize,
    raw: bool,
    verbatim: bool,
    /// Followed by `+`: a piece of a run-time string.
    concat: bool,
    /// Interpolation holes.
    hole: bool,
}

impl Form {
    fn built(self) -> bool {
        self.concat || self.hole
    }
}

/// State of one pass over a file.
struct Pass<'a> {
    reader: Reader<'a>,
    pos: Positions,
}

/// The accesses and diagnostics of the string literals of one C# file.
pub(super) fn read(
    file: &str,
    text: &str,
    dialect: Dialect,
    found: &mut Accesses,
    notes: &mut Vec<(String, Note)>,
) {
    let b = text.as_bytes();
    let mut pass = Pass {
        reader: Reader::new(file, dialect, found, notes),
        pos: Positions::new(&CSHARP, ""),
    };
    let (mut i, mut line, mut counted) = (0, 1u32, 0);
    // Only whitespace since the last line break: `#` starts a preprocessor line.
    let mut blank = true;
    while i < b.len() {
        let c = b[i];
        let token = match c {
            b'/' | b'\'' | b'"' => token_at(b, i),
            b'#' if blank => token_at(b, i),
            _ => None,
        };
        let Some((kind, from, to, next)) = token else {
            pass.pos.punctuation(b, i);
            blank = c == b'\n' || (blank && c.is_ascii_whitespace());
            i += 1;
            continue;
        };
        blank = false;
        if kind == Token::Literal && c == b'"' {
            line += b[counted..i].iter().filter(|&&c| c == b'\n').count() as u32;
            counted = i;
            if let Some(content) = text.get(from..to.min(b.len())) {
                pass.literal(b, i, content, line);
            }
        }
        i = next.max(i + 1);
    }
    pass.pos.finish(&mut pass.reader);
}

impl Pass<'_> {
    fn literal(&mut self, b: &[u8], at: usize, content: &str, line: u32) {
        let quotes = b[at..].iter().take_while(|&&c| c == b'"').count();
        let prefix = b[..at]
            .iter()
            .rev()
            .take_while(|&&c| matches!(c, b'@' | b'$'))
            .count();
        let start = at - prefix;
        let dollars = b[start..at].iter().filter(|&&c| c == b'$').count();
        let raw = quotes >= 3;
        let verbatim = !raw && b[start..at].contains(&b'@');
        let close = if raw { quotes } else { 1 };
        let end = (at + close + content.len() + close).min(b.len());
        let form = Form {
            dollars,
            raw,
            verbatim,
            concat: b[end..].trim_ascii_start().starts_with(b"+"),
            hole: dollars > 0 && has_hole(content, dollars, raw),
        };
        self.place(self.pos.lead(b, start), content, form, line);
    }

    /// Where the literal sits decides what happens to it.
    fn place(&mut self, lead: Lead, content: &str, form: Form, line: u32) {
        match lead {
            Lead::Direct(frame) => {
                let outcome = if form.concat || (form.hole && frame != Frame::Param) {
                    Outcome::Built
                } else if frame == Frame::Param && form.dollars > 0 {
                    self.parse(
                        &holes_to_params(content, form.dollars, form.raw),
                        form,
                        false,
                    )
                } else {
                    self.parse(content, form, false)
                };
                let outcome = self.interpolated(outcome, line);
                self.reader.apply(outcome, line);
            }
            Lead::Named(name) if starts_like_dml(content) => {
                if self.reader.room(line) {
                    let outcome = self.parse(content, form, form.built());
                    self.pos.names(name, line, outcome);
                }
            }
            Lead::Other if starts_like_dml(content) && !form.built() && self.reader.room(line) => {
                let outcome = self.parse(content, form, false);
                self.reader.candidate(outcome, line);
            }
            _ => {}
        }
    }

    /// A hole in table position names no table: it is dropped from the tables and reported.
    fn interpolated(&mut self, outcome: Outcome, line: u32) -> Outcome {
        let Outcome::Tables(mut touches) = outcome else {
            return outcome;
        };
        let before = touches.len();
        touches.retain(|(schema, table, _)| {
            !table.contains(HOLE) && !schema.as_deref().is_some_and(|s| s.contains(HOLE))
        });
        if touches.len() < before {
            self.reader.note(line, super::access::INTERPOLATED);
        }
        Outcome::Tables(touches)
    }

    /// Decodes the literal and parses it; run-time built text is `Built`.
    fn parse(&self, content: &str, form: Form, built: bool) -> Outcome {
        if built {
            return Outcome::Built;
        }
        if content.len() > MAX_LITERAL_BYTES {
            return Outcome::NotRead;
        }
        let text = decode(content, form);
        if is_procedure_call(&text) {
            return Outcome::Nothing;
        }
        self.reader.outcome(&numbered_to_params(&text))
    }
}

/// A `{` that opens an interpolation hole (a doubled `{{` is a brace; in a raw string a run
/// of as many braces as `$` signs is a hole).
fn has_hole(content: &str, dollars: usize, raw: bool) -> bool {
    let b = content.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            let run = b[i..].iter().take_while(|&&c| c == b'{').count();
            if raw && run >= dollars || !raw && run % 2 == 1 {
                return true;
            }
            i += run;
        } else {
            i += 1;
        }
    }
    false
}

/// `content` with each interpolation hole replaced by a parameter marker: the holes of
/// `FromSql($"…")` are parameters by design.
fn holes_to_params(content: &str, dollars: usize, raw: bool) -> String {
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(open) = rest.find('{') {
        let run = rest[open..].bytes().take_while(|&c| c == b'{').count();
        out.push_str(&rest[..open]);
        if !raw && run % 2 == 0 || raw && run < dollars {
            out.push_str(&rest[open..open + run]);
            rest = &rest[open + run..];
            continue;
        }
        let mut depth = 0usize;
        let close = rest[open..]
            .bytes()
            .position(|c| {
                depth += usize::from(c == b'{');
                depth -= usize::from(c == b'}' && depth > 0);
                depth == 0
            })
            .map_or(rest.len(), |p| open + p + 1);
        out.push_str(HOLE);
        rest = &rest[close..];
    }
    out.push_str(rest);
    out
}

/// `{0}`, `{1:N}`: the numbered placeholders of `ExecuteSqlRaw`, as parameter markers.
fn numbered_to_params(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open + 1..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        match tail[digits..].find('}') {
            Some(close)
                if digits > 0
                    && tail[digits..digits + close]
                        .chars()
                        .all(|c| c == ':' || c.is_alphanumeric()) =>
            {
                out.push_str("@p");
                rest = &tail[digits + close + 1..];
            }
            _ => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text the literal denotes: escapes and doubled quotes and braces resolved.
fn decode(content: &str, form: Form) -> String {
    let (interpolated, raw, verbatim) = (form.dollars > 0, form.raw, form.verbatim);
    if raw {
        return content.to_owned();
    }
    let mut out = String::with_capacity(content.len());
    let mut chars = content.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if verbatim && chars.peek() == Some(&'"') => {
                chars.next();
                out.push('"');
            }
            '{' | '}' if interpolated && chars.peek() == Some(&c) => {
                chars.next();
                out.push(c);
            }
            '\\' if !verbatim => escape(chars.next(), &mut out),
            c => out.push(c),
        }
    }
    out
}
