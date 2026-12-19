//! SQL string literals in Java and Kotlin (ADR 0012): regular strings, text blocks and
//! Kotlin raw strings, read in one pass with the comment and string state of the shared
//! lexer. A literal is read when it sits in an SQL position ([`super::access_api`]); other
//! literals only become candidates for known tables.
use super::access::{
    Accesses, MAX_LITERAL_BYTES, Outcome, Reader, escape, is_procedure_call, starts_like_dml,
};
use super::access_api::{Api, Frame, Lead, Positions};
use super::access_mapper::parameters;
use super::sql_ddl::{Dialect, Note};
use svelo_flow_common::lang_csharp::{Token, token_at};

/// The SQL APIs of the JVM; each family is confirmed in the vendor documentation (ADR 0012).
/// `JdbcTemplate`, `NamedParameterJdbcTemplate` and `JdbcClient` live below this package.
const SPRING_JDBC: &str = "org.springframework.jdbc.";
const JAVA: Api = Api {
    raw: &[
        "prepareStatement",
        "prepareCall",
        "executeQuery",
        "executeUpdate",
        "addBatch",
        "queryForObject",
        "queryForList",
        "queryForMap",
        "queryForRowSet",
        "queryForStream",
        "batchUpdate",
        "createNativeQuery",
        "createUpdate",
    ],
    param: &[],
    weak: &[
        ("execute", &[SPRING_JDBC, "java.sql.", "javax.sql."]),
        ("query", &[SPRING_JDBC]),
        ("update", &[SPRING_JDBC]),
        ("sql", &[SPRING_JDBC, "org.springframework.r2dbc."]),
    ],
    skip: &["createQuery"],
    commands: &[],
    annotations: &[
        ("Select", Frame::Annot),
        ("Insert", Frame::Annot),
        ("Update", Frame::Annot),
        ("Delete", Frame::Annot),
        ("SqlQuery", Frame::Annot),
        ("SqlUpdate", Frame::Annot),
        ("NativeQuery", Frame::Annot),
        ("Query", Frame::Native),
    ],
    formats: &["String", "MessageFormat"],
    labels: &["sql", "value"],
    command_text: false,
    typed: false,
    named_eq: false,
};
const KOTLIN: Api = Api {
    typed: true,
    named_eq: true,
    ..JAVA
};

/// What follows and what the text of a literal is.
#[derive(Clone, Copy)]
struct Form {
    /// A Kotlin raw string: no escapes.
    raw: bool,
    /// Followed by `+` or `.formatted(`, or holding a Kotlin template: a run-time string.
    built: bool,
    /// `.trimMargin(…)` follows: the margin prefix.
    margin: Option<char>,
}

/// The pieces of an annotation's string array, joined by spaces as MyBatis does.
struct Joined {
    text: String,
    line: u32,
    built: bool,
    big: bool,
}

struct Pass<'a> {
    reader: Reader<'a>,
    pos: Positions,
    kotlin: bool,
    joined: Option<Joined>,
}

/// The accesses and diagnostics of the string literals of one Java or Kotlin file.
pub(super) fn read(
    file: &str,
    text: &str,
    dialect: Dialect,
    found: &mut Accesses,
    notes: &mut Vec<(String, Note)>,
) {
    let kotlin = file.ends_with(".kt");
    let b = text.as_bytes();
    let mut pass = Pass {
        reader: Reader::new(file, dialect, found, notes),
        pos: Positions::new(if kotlin { &KOTLIN } else { &JAVA }, text),
        kotlin,
        joined: None,
    };
    let (mut i, mut line, mut counted) = (0, 1u32, 0);
    while i < b.len() {
        let c = b[i];
        let token = match c {
            b'/' | b'\'' | b'"' => token_at(b, i),
            _ => None,
        };
        let Some((kind, from, to, next)) = token else {
            if pass.pos.punctuation(b, i) == Some(Frame::Array) {
                pass.flush();
            }
            i += 1;
            continue;
        };
        if kind == Token::Literal && c == b'"' {
            line += b[counted..i].iter().filter(|&&c| c == b'\n').count() as u32;
            counted = i;
            if let Some(content) = text.get(from..to.min(b.len())) {
                pass.literal(b, i, next.min(b.len()), content, line);
            }
        }
        i = next.max(i + 1);
    }
    pass.flush();
    pass.pos.finish(&mut pass.reader);
}

impl Pass<'_> {
    fn literal(&mut self, b: &[u8], at: usize, end: usize, content: &str, line: u32) {
        let block = b[at..].starts_with(b"\"\"\"");
        let raw = self.kotlin && block;
        let after = suffix(&b[end..]);
        let form = Form {
            raw,
            built: after.built || (self.kotlin && has_template(content, raw)),
            margin: after.margin,
        };
        self.place(self.pos.lead(b, at), content, form, line);
    }

    /// Where the literal sits decides what happens to it.
    fn place(&mut self, lead: Lead, content: &str, form: Form, line: u32) {
        match lead {
            Lead::Part => self.join(content, form, line),
            Lead::Unread => self.reader.apply(Outcome::NotRead, line),
            Lead::Direct(frame) => self.direct(frame, content, form, line),
            Lead::Named(name) if starts_like_dml(content) => {
                if self.reader.room(line) {
                    let outcome = self.parse(content, form);
                    self.pos.names(name, line, outcome);
                }
            }
            Lead::Other if starts_like_dml(content) && !form.built && self.reader.room(line) => {
                let outcome = self.parse(content, form);
                self.reader.candidate(outcome, line);
            }
            _ => {}
        }
    }

    /// A literal at the argument of an SQL API (or annotation).
    fn direct(&mut self, frame: Frame, content: &str, form: Form, line: u32) {
        let generic = matches!(frame, Frame::Weak | Frame::Built);
        if frame == Frame::Skip || generic && !statement_like(content, form) {
            return;
        }
        if frame == Frame::Built {
            return self.reader.apply(Outcome::Built, line);
        }
        if frame == Frame::Native && !self.reader.room(line) {
            return;
        }
        let outcome = self.parse(content, form);
        if frame == Frame::Native {
            self.pos.native(line, outcome);
        } else {
            self.reader.apply(outcome, line);
        }
    }

    /// Decodes the literal and parses it; run-time built text is `Built`.
    fn parse(&self, content: &str, form: Form) -> Outcome {
        if form.built {
            return Outcome::Built;
        }
        if content.len() > MAX_LITERAL_BYTES {
            return Outcome::NotRead;
        }
        self.text(&decode(content, form))
    }

    /// The statement text: JDBC escapes and procedure calls are no statements, `${…}`
    /// (MyBatis) is run-time text and `#{…}` a parameter.
    fn text(&self, text: &str) -> Outcome {
        let text = text.trim();
        if text.len() > MAX_LITERAL_BYTES {
            return Outcome::NotRead;
        }
        if is_procedure_call(text) || text.starts_with('{') {
            return Outcome::Nothing;
        }
        match parameters(text) {
            Some(sql) => self.reader.outcome(&sql),
            None => Outcome::Built,
        }
    }

    fn join(&mut self, content: &str, form: Form, line: u32) {
        let decoded = decode(content, form);
        let joined = self.joined.get_or_insert_with(|| Joined {
            text: String::new(),
            line,
            built: false,
            big: false,
        });
        joined.built |= form.built;
        if decoded.len() > MAX_LITERAL_BYTES || joined.text.len() > MAX_LITERAL_BYTES {
            joined.big = true;
        } else {
            joined.text.push_str(&decoded);
            joined.text.push(' ');
        }
    }

    /// The array of an annotation ended (or the file did): one statement.
    fn flush(&mut self) {
        let Some(j) = self.joined.take() else {
            return;
        };
        let outcome = match (j.big, j.built) {
            (true, _) => Outcome::NotRead,
            (_, true) => Outcome::Built,
            _ => self.text(&j.text),
        };
        self.reader.apply(outcome, j.line);
    }
}

/// The literal starts like a statement (after the margin of `trimMargin` is removed).
fn statement_like(content: &str, form: Form) -> bool {
    match form.margin {
        Some(_) => starts_like_dml(&decode(content, form)),
        None => starts_like_dml(content),
    }
}

/// What follows a literal: `.trimIndent()` and `.trimMargin(…)` keep it a constant, `+`
/// and `.formatted(…)` build it at run time.
struct After {
    built: bool,
    margin: Option<char>,
}

fn suffix(mut rest: &[u8]) -> After {
    let mut margin = None;
    loop {
        rest = rest.trim_ascii_start();
        if let Some(t) = rest.strip_prefix(b".trimIndent()") {
            rest = t;
        } else if let Some(t) = rest.strip_prefix(b".trimMargin(")
            && let Some(n) = t.iter().take(16).position(|&c| c == b')')
        {
            let arg = std::str::from_utf8(&t[..n]).unwrap_or("");
            margin = Some(arg.trim().trim_matches('"').chars().next().unwrap_or('|'));
            rest = &t[n + 1..];
        } else {
            break;
        }
    }
    let plus = rest.starts_with(b"+") && !rest.starts_with(b"+=");
    let built = plus || rest.starts_with(b".formatted(") || rest.starts_with(b".format(");
    After { built, margin }
}

/// A Kotlin template: `$name` or `${…}` (not an escaped `\$` of a regular string).
fn has_template(content: &str, raw: bool) -> bool {
    let b = content.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if !raw => i += 1,
            b'$' if b.get(i + 1).is_some_and(|&c| {
                c == b'{' || c == b'_' || c == b'`' || c.is_ascii_alphabetic()
            }) =>
            {
                return true;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// The text the literal denotes: escapes and line continuations resolved, the margin of
/// `trimMargin` removed.
fn decode(content: &str, form: Form) -> String {
    let mut out = String::with_capacity(content.len());
    let mut chars = content.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if !form.raw => match chars.next() {
                Some('\r') if chars.peek() == Some(&'\n') => {
                    chars.next();
                }
                Some('\n') => {}
                Some('$') => out.push('$'),
                e => escape(e, &mut out),
            },
            c => out.push(c),
        }
    }
    match form.margin {
        Some(m) => out
            .lines()
            .map(|l| l.trim_start().strip_prefix(m).unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\n"),
        None => out,
    }
}
