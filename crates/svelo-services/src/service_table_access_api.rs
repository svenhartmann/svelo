//! Where a string literal is an SQL position (ADR 0012): the argument of a known SQL API
//! at the call's name position (the identifier before `(` after `.` or `new`, or after
//! `@` for an annotation, never a receiver or a variable), the `CommandText` assignment,
//! or a constant of the same file whose name is used in such a position. One
//! implementation for every language; each language hands it an [`Api`] table. Sources
//! of the names: see the ADR.
use super::access::{
    MAX_LITERAL_BYTES, Outcome, Reader, escape, is_procedure_call, starts_like_dml,
};
use std::collections::HashSet;

/// What an open bracket belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Frame {
    /// Any other bracket, brace or parenthesis.
    Other,
    /// An SQL API taking a plain string (Dapper, ADO.NET, EF Core `…Raw`; `{0}` placeholders).
    Raw,
    /// An SQL API taking `FormattableString`: the holes of `$"…"` are parameters.
    Param,
    /// A generic method name (`query`, `update`, `execute`): its literal counts only when it
    /// starts like a statement, so `map.update("key")` stays quiet.
    Weak,
    /// An annotation whose string (or string array, joined by spaces) is SQL (MyBatis).
    Annot,
    /// An annotation whose string is SQL only with `nativeQuery = true` (Spring Data JPA).
    Native,
    /// A call whose string is not SQL (JPQL): its literal is no candidate either.
    Skip,
    /// `String.format(…)` as the argument of an SQL API: the SQL is built at run time.
    Built,
    /// The `{…}` array of an annotation.
    Array,
    /// The `[…]` array of a Kotlin annotation: not read, one diagnostic per literal.
    Unread,
}

impl Frame {
    /// The call passes its first argument on as SQL text.
    fn takes_sql(self) -> bool {
        matches!(self, Frame::Raw | Frame::Param | Frame::Weak | Frame::Annot)
    }
}

/// The names of the SQL APIs of one language.
pub(super) struct Api {
    /// Methods after `.` taking a plain SQL string.
    pub raw: &'static [&'static str],
    /// Methods after `.` taking `FormattableString`.
    pub param: &'static [&'static str],
    /// Generic method names ([`Frame::Weak`]) with the import prefixes of the API families
    /// that carry them: the name is an SQL position only in a file naming one of them.
    pub weak: &'static [(&'static str, &'static [&'static str])],
    /// Methods after `.` whose string is not SQL ([`Frame::Skip`]).
    pub skip: &'static [&'static str],
    /// Type names whose `new T(…)` takes the SQL first.
    pub commands: &'static [&'static str],
    /// Annotation names (after `@`) and their frame.
    pub annotations: &'static [(&'static str, Frame)],
    /// Receivers of `format(…)`: `String.format("…")` in an SQL argument is run-time building.
    pub formats: &'static [&'static str],
    /// Named arguments that carry the SQL.
    pub labels: &'static [&'static str],
    /// `CommandText = …` is an SQL position (ADO.NET).
    pub command_text: bool,
    /// Declarations read `name: Type = value` (Kotlin).
    pub typed: bool,
    /// `name = value` is a named argument of a call (Kotlin; annotation members always).
    pub named_eq: bool,
}

/// Dapper (`SqlMapper`) and EF Core `…Raw` methods; the SQL is the first argument (`sql`).
const RAW: &[&str] = &[
    "Query",
    "QueryAsync",
    "QueryFirst",
    "QueryFirstAsync",
    "QueryFirstOrDefault",
    "QueryFirstOrDefaultAsync",
    "QuerySingle",
    "QuerySingleAsync",
    "QuerySingleOrDefault",
    "QuerySingleOrDefaultAsync",
    "QueryMultiple",
    "QueryMultipleAsync",
    "QueryUnbufferedAsync",
    "Execute",
    "ExecuteAsync",
    "ExecuteScalar",
    "ExecuteScalarAsync",
    "ExecuteReader",
    "ExecuteReaderAsync",
    "FromSqlRaw",
    "SqlQueryRaw",
    "ExecuteSqlRaw",
    "ExecuteSqlRawAsync",
];
/// EF Core methods taking `FormattableString`.
const PARAM: &[&str] = &[
    "FromSql",
    "FromSqlInterpolated",
    "SqlQuery",
    "ExecuteSql",
    "ExecuteSqlAsync",
    "ExecuteSqlInterpolated",
    "ExecuteSqlInterpolatedAsync",
];
/// ADO.NET command types whose first constructor argument is the command text; each is
/// confirmed in the vendor documentation or source (see ADR 0012). No suffix pattern.
const COMMANDS: &[&str] = &[
    "SqlCommand",
    "OleDbCommand",
    "OdbcCommand",
    "NpgsqlCommand",
    "MySqlCommand",
    "SqliteCommand",
    "CommandDefinition",
];
/// Named arguments that carry the SQL (`sql`: Dapper, EF; `commandText`: `CommandDefinition`;
/// `cmdText`: `SqlCommand`).
const LABELS: &[&str] = &["sql", "commandText", "cmdText"];

/// The C# table.
pub(super) const CSHARP: Api = Api {
    raw: RAW,
    param: PARAM,
    weak: &[],
    skip: &[],
    commands: COMMANDS,
    annotations: &[],
    formats: &[],
    labels: LABELS,
    command_text: true,
    typed: false,
    named_eq: false,
};

/// A function whose call counts by its name alone, with or without a receiver
/// (`text("…")`, `sa.text("…")`, `pg_query($c, "…")`): `Raw` for a distinctive name, `Weak`
/// for a generic one; `imports` gate it like [`Api::weak`] (empty: none needed).
pub(super) struct Bare {
    pub name: &'static str,
    pub frame: Frame,
    pub imports: &'static [&'static str],
}

fn bare_frame(bare: &[(&'static str, Frame)], b: &[u8], open: usize) -> Frame {
    let name = prev(b, open)
        .filter(|&l| is_word(b[l]))
        .map_or("", |l| word_ending(b, l).0);
    bare.iter()
        .find(|(n, _)| *n == name)
        .map_or(Frame::Other, |(_, f)| *f)
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Index of the last byte before `end` that is no whitespace.
fn prev(b: &[u8], end: usize) -> Option<usize> {
    b[..end].iter().rposition(|c| !c.is_ascii_whitespace())
}

/// The identifier that ends at index `last` (inclusive) and where it starts.
fn word_ending(b: &[u8], last: usize) -> (&str, usize) {
    let mut start = last + 1;
    while start > 0 && is_word(b[start - 1]) {
        start -= 1;
    }
    (std::str::from_utf8(&b[start..=last]).unwrap_or(""), start)
}

/// What the bracket opened at `open` belongs to: a call of a known SQL API when the
/// identifier before it (after `.`, `new` or `@`, generic arguments skipped) is one.
pub(super) fn call_frame(api: &Api, b: &[u8], open: usize, weak_on: &[&str]) -> Frame {
    let Some(mut last) = prev(b, open) else {
        return Frame::Other;
    };
    if b[last] == b'>' {
        // `Query<Order>(`: skip the generic arguments, bounded.
        let mut depth = 0;
        let from = last.saturating_sub(256);
        let Some(lt) = b[from..=last].iter().rposition(|&c| {
            depth += i32::from(c == b'>') - i32::from(c == b'<');
            depth == 0
        }) else {
            return Frame::Other;
        };
        match prev(b, from + lt) {
            Some(p) => last = p,
            None => return Frame::Other,
        }
    }
    if !is_word(b[last]) {
        return Frame::Other;
    }
    let (name, start) = word_ending(b, last);
    let Some(before) = prev(b, start) else {
        return Frame::Other;
    };
    match b[before] {
        b'@' => api
            .annotations
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(Frame::Other, |(_, f)| *f),
        b'.' => method_frame(api, b, before, name, weak_on),
        _ => {
            let is_new = is_word(b[before]) && word_ending(b, before).0 == "new";
            if is_new && api.commands.contains(&name) {
                Frame::Raw
            } else {
                Frame::Other
            }
        }
    }
}

/// `….name(` with the dot at `dot`.
fn method_frame(api: &Api, b: &[u8], dot: usize, name: &str, weak_on: &[&str]) -> Frame {
    if api.raw.contains(&name) {
        Frame::Raw
    } else if api.param.contains(&name) {
        Frame::Param
    } else if weak_on.contains(&name) {
        Frame::Weak
    } else if api.skip.contains(&name) {
        Frame::Skip
    } else if name == "format" && formats_here(api, b, dot) {
        Frame::Built
    } else {
        Frame::Other
    }
}

/// `String.format(` or `MessageFormat.format(` that is itself an argument: `(` before it.
fn formats_here(api: &Api, b: &[u8], dot: usize) -> bool {
    let Some(q) = prev(b, dot).filter(|&q| is_word(b[q])) else {
        return false;
    };
    let (qualifier, start) = word_ending(b, q);
    api.formats.contains(&qualifier) && prev(b, start).is_some_and(|p| b[p] == b'(')
}

/// How a string literal that starts at `start` is positioned.
pub(super) enum Lead {
    /// Argument of an SQL API (first argument, or a named one), or `CommandText = …`.
    Direct(Frame),
    /// Assigned to a name (constant, local, field, property): an SQL position when the
    /// name is used in one.
    Named(String),
    /// A piece of an annotation's string array.
    Part,
    /// A literal of a Kotlin annotation array.
    Unread,
    Other,
}

pub(super) fn lead(api: &Api, b: &[u8], start: usize, top: Option<Frame>) -> Lead {
    let in_api = top.filter(|f| *f != Frame::Other);
    let Some(p) = prev(b, start) else {
        return Lead::Other;
    };
    match (b[p], in_api) {
        (b'{' | b',', Some(Frame::Array)) => Lead::Part,
        (b'[' | b',', Some(Frame::Unread)) => Lead::Unread,
        (b'(', Some(f)) => Lead::Direct(f),
        (b':', Some(f)) => match p.checked_sub(1).and_then(|e| prev(b, e + 1)) {
            Some(e) if is_word(b[e]) && api.labels.contains(&word_ending(b, e).0) => {
                Lead::Direct(f)
            }
            _ => Lead::Other,
        },
        (b'=', f) => match (assigned(api, b, p), f) {
            (Lead::Named(n), Some(f))
                if api.labels.contains(&n.as_str())
                    && (api.named_eq || matches!(f, Frame::Annot | Frame::Native)) =>
            {
                Lead::Direct(f)
            }
            (lead, _) => lead,
        },
        _ => Lead::Other,
    }
}

/// `name = <literal>`: the plain assignment of `name` (not `==`, `+=`, `=>` and the like).
fn assigned(api: &Api, b: &[u8], eq: usize) -> Lead {
    let operator = eq > 0 && b"=!<>+-*/%&|^?".contains(&b[eq - 1]);
    let Some(last) = prev(b, eq).filter(|&l| !operator && is_word(b[l])) else {
        return Lead::Other;
    };
    let (mut name, mut start) = word_ending(b, last);
    if api.typed
        && let Some(colon) = prev(b, start).filter(|&c| b[c] == b':')
        && let Some(l) = prev(b, colon).filter(|&l| is_word(b[l]))
    {
        // Kotlin `val sql: String = …`: the declared name, not its type.
        (name, start) = word_ending(b, l);
    }
    match name {
        // The documented `DbCommand.CommandText`: a member or an object initializer member.
        "CommandText"
            if api.command_text
                && prev(b, start).is_some_and(|p| matches!(b[p], b'.' | b'{' | b',')) =>
        {
            Lead::Direct(Frame::Raw)
        }
        "CommandText" if api.command_text => Lead::Other,
        "" => Lead::Other,
        name => Lead::Named(name.to_owned()),
    }
}

/// The name passed as the first (or `sql:`) argument at `from`, up to `,`, `)` or `;`:
/// `Queries.Sql` gives `Sql`.
pub(super) fn used_name<'a>(api: &Api, b: &'a [u8], from: usize) -> Option<&'a str> {
    let skip = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let mut i = skip(from);
    let mut end = i;
    while b.get(end).is_some_and(|&c| is_word(c)) {
        end += 1;
    }
    let label = api.labels.contains(&std::str::from_utf8(&b[i..end]).ok()?);
    let sep = if api.named_eq { b"=:".as_slice() } else { b":" };
    if label && b.get(skip(end)).is_some_and(|c| sep.contains(c)) {
        i = skip(skip(end) + 1);
    }
    let start = i;
    while b.get(i).is_some_and(|&c| is_word(c) || c == b'.') {
        i += 1;
    }
    let path = std::str::from_utf8(&b[start..i]).ok()?;
    let name = path
        .rsplit('.')
        .next()
        .filter(|n| n.starts_with(|c: char| c.is_alphabetic() || c == '_'))?;
    matches!(b.get(skip(i)), Some(b',' | b')' | b';')).then_some(name)
}

/// The `=` at `eq` assigns to `CommandText`.
fn assigns_command_text(api: &Api, b: &[u8], eq: usize) -> bool {
    !matches!(b.get(eq + 1), Some(b'=' | b'>')) && matches!(assigned(api, b, eq), Lead::Direct(_))
}

/// `nativeQuery = true` at the `=` at `eq`.
fn native_flag(b: &[u8], eq: usize) -> bool {
    let named = prev(b, eq).is_some_and(|l| word_ending(b, l).0 == "nativeQuery");
    let rest = b[eq + 1..].trim_ascii_start();
    named && rest.starts_with(b"true") && !rest.get(4).is_some_and(|&c| is_word(c))
}

/// A literal assigned to a name: an SQL position once the name is used in one.
pub(super) struct Pending {
    pub name: String,
    pub line: u32,
    pub outcome: Outcome,
}

/// The brackets of one file and the names that reach SQL positions.
pub(super) struct Positions {
    api: &'static Api,
    /// What each open bracket belongs to.
    stack: Vec<Frame>,
    pending: Vec<Pending>,
    used: HashSet<String>,
    /// Names of the open [`Frame::Native`] annotations (`@1`, `@2`, …).
    annots: Vec<String>,
    made: usize,
    /// Generic names that count in this file.
    weak_on: Vec<&'static str>,
    /// Bare calls (`text(…)`, `pg_query(…)`) that count in this file, with their frame.
    bare_on: Vec<(&'static str, Frame)>,
    /// Arguments seen so far in each open bracket (a comma counts one).
    commas: Vec<u8>,
    /// The SQL may also be the second or third argument (`QueryContext(ctx, "…")`).
    later: bool,
}

impl Positions {
    /// `text` is the file: a generic name counts when it names an import prefix of its family.
    pub fn new(api: &'static Api, text: &str) -> Self {
        let weak_on = (api.weak.iter())
            .filter(|(_, prefixes)| prefixes.iter().any(|p| text.contains(p)))
            .map(|(name, _)| *name)
            .collect();
        Positions {
            api,
            stack: Vec::new(),
            pending: Vec::new(),
            used: HashSet::new(),
            annots: Vec::new(),
            made: 0,
            weak_on,
            bare_on: Vec::new(),
            commas: Vec::new(),
            later: false,
        }
    }

    /// The language also has bare calls (`bare`, each gated by `text` like a generic name)
    /// and takes the SQL as argument 2 or 3 of an SQL call when it starts like a statement.
    pub fn extended(mut self, bare: &'static [Bare], text: &str, later: bool) -> Self {
        self.bare_on = (bare.iter())
            .filter(|b| b.imports.is_empty() || b.imports.iter().any(|p| text.contains(p)))
            .map(|b| (b.name, b.frame))
            .collect();
        self.later = later;
        self
    }

    /// One more argument in the open bracket; `QueryContext(ctx, query)`: the constant passed
    /// as argument 2 or 3 of an SQL call is used there.
    fn comma(&mut self, b: &[u8], i: usize) {
        if let Some(n) = self.commas.last_mut() {
            *n = n.saturating_add(1);
        }
        let sql = self.stack.last().is_some_and(|f| f.takes_sql());
        if self.later
            && sql
            && matches!(self.commas.last(), Some(1 | 2))
            && let Some(name) = used_name(self.api, b, i + 1)
        {
            self.used.insert(name.to_owned());
        }
    }

    /// `array` for a bracket that opens an annotation's value, else [`Frame::Other`].
    fn array_or(&self, b: &[u8], i: usize, array: Frame) -> Frame {
        let value = self.stack.last() == Some(&Frame::Annot)
            && prev(b, i).is_some_and(|p| matches!(b[p], b'(' | b'='));
        if value { array } else { Frame::Other }
    }

    fn push(&mut self, frame: Frame) {
        self.stack.push(frame);
        self.commas.push(0);
    }

    fn pop(&mut self) -> Option<Frame> {
        self.commas.pop();
        self.stack.pop()
    }

    /// Brackets keep the call stack; `(` of an SQL call and `CommandText =` name the
    /// constant that is passed on. The frame a closing bracket ends is returned.
    pub fn punctuation(&mut self, b: &[u8], i: usize) -> Option<Frame> {
        match b[i] {
            b'(' => self.open_call(b, i),
            b'{' => self.push(self.array_or(b, i, Frame::Array)),
            b'[' => self.push(self.array_or(b, i, Frame::Unread)),
            b',' => self.comma(b, i),
            b')' | b'}' | b']' => {
                let closed = self.pop();
                if closed == Some(Frame::Native) {
                    self.annots.pop();
                }
                return closed;
            }
            b'=' if assigns_command_text(self.api, b, i) => {
                if let Some(name) = used_name(self.api, b, i + 1) {
                    self.used.insert(name.to_owned());
                }
            }
            b'=' if self.stack.last() == Some(&Frame::Native) && native_flag(b, i) => {
                self.used.extend(self.annots.last().cloned());
            }
            _ => {}
        }
        None
    }

    fn open_call(&mut self, b: &[u8], i: usize) {
        let mut frame = call_frame(self.api, b, i, &self.weak_on);
        if frame == Frame::Other {
            frame = bare_frame(&self.bare_on, b, i);
        }
        if frame == Frame::Built && !self.stack.last().is_some_and(|f| f.takes_sql()) {
            frame = Frame::Other;
        }
        if frame.takes_sql()
            && let Some(name) = used_name(self.api, b, i + 1)
        {
            self.used.insert(name.to_owned());
        }
        if frame == Frame::Native {
            self.made += 1;
            self.annots.push(format!("@{}", self.made));
        }
        self.push(frame);
    }

    pub fn lead(&self, b: &[u8], start: usize) -> Lead {
        let top = self.stack.last().copied();
        let later = matches!(self.commas.last(), Some(1 | 2));
        if self.later
            && later
            && top.is_some_and(Frame::takes_sql)
            && prev(b, start).is_some_and(|p| b[p] == b',')
        {
            // Argument 2 or 3: only a statement-like literal counts (see `Frame::Weak`).
            return Lead::Direct(Frame::Weak);
        }
        lead(self.api, b, start, top)
    }

    pub fn names(&mut self, name: String, line: u32, outcome: Outcome) {
        self.pending.push(Pending {
            name,
            line,
            outcome,
        });
    }

    /// A literal in the open [`Frame::Native`] annotation: SQL once it says `nativeQuery = true`.
    pub fn native(&mut self, line: u32, outcome: Outcome) {
        if let Some(name) = self.annots.last().cloned() {
            self.names(name, line, outcome);
        }
    }

    /// Named literals are SQL when their name was used in an SQL position, candidates else;
    /// annotation strings without `nativeQuery = true` are dropped.
    pub fn finish(self, reader: &mut Reader) {
        for p in self.pending {
            if self.used.contains(&p.name) {
                reader.apply(p.outcome, p.line);
            } else if !p.name.starts_with('@') {
                reader.candidate(p.outcome, p.line);
            }
        }
    }
}

/// A string literal of a masked file: where it starts (first prefix byte), its content in
/// the source, and where the next token begins.
#[derive(Clone, Copy)]
pub(super) struct Lit {
    pub start: usize,
    pub from: usize,
    pub to: usize,
    pub end: usize,
}

/// What a literal denotes. `built`: joined or formatted at run time. A `\u{1}` stands for an
/// interpolation hole (a template literal's `${…}`).
pub(super) struct Text {
    pub s: String,
    pub built: bool,
}

/// The lexical side of one language: the literal at a position and its text.
pub(super) trait Lang {
    /// The literal that starts at `i` of the masked file.
    fn literal(&self, b: &[u8], i: usize) -> Option<Lit>;
    fn text(&self, raw: &str, b: &[u8], lit: Lit) -> Text;
    /// Where the literal sits; a language may know more than the brackets (tagged templates).
    fn lead(&self, pos: &Positions, _raw: &str, b: &[u8], lit: Lit) -> Lead {
        pos.lead(b, lit.start)
    }
}

/// One pass over a masked file: brackets and literals, as [`Positions`] and [`Reader`] take them.
pub(super) fn walk(lang: &impl Lang, raw: &str, b: &[u8], mut pos: Positions, rd: &mut Reader) {
    let (mut i, mut line, mut counted) = (0, 1u32, 0);
    while i < b.len() {
        let Some(lit) = lang.literal(b, i) else {
            pos.punctuation(b, i);
            i += 1;
            continue;
        };
        let start = lit.start.max(counted);
        line += raw.as_bytes()[counted..start]
            .iter()
            .filter(|&&c| c == b'\n')
            .count() as u32;
        counted = start;
        Pass {
            lang,
            raw,
            b,
            rd,
            pos: &mut pos,
        }
        .literal(lit, line);
        i = lit.end.max(i + 1);
    }
    pos.finish(rd);
}

struct Pass<'p, 'a, L: Lang> {
    lang: &'p L,
    raw: &'p str,
    b: &'p [u8],
    rd: &'p mut Reader<'a>,
    pos: &'p mut Positions,
}

impl<L: Lang> Pass<'_, '_, L> {
    fn literal(&mut self, lit: Lit, line: u32) {
        let content = self.raw.get(lit.from..lit.to).unwrap_or("");
        match self.lang.lead(self.pos, self.raw, self.b, lit) {
            Lead::Direct(frame) => self.direct(frame, lit, content, line),
            Lead::Named(name) if starts_like_dml(content) => {
                if self.rd.room(line) {
                    let outcome = self.outcome(lit, Frame::Other);
                    self.pos.names(name, line, outcome);
                }
            }
            Lead::Other if starts_like_dml(content) => {
                let built = self.lang.text(self.raw, self.b, lit).built;
                if !built && self.rd.room(line) {
                    let outcome = self.outcome(lit, Frame::Other);
                    self.rd.candidate(outcome, line);
                }
            }
            _ => {}
        }
    }

    /// A literal at the argument of an SQL call: generic names and `format` calls only count
    /// for text that starts like a statement.
    fn direct(&mut self, frame: Frame, lit: Lit, content: &str, line: u32) {
        let generic = matches!(frame, Frame::Weak | Frame::Built);
        if frame == Frame::Skip || generic && !starts_like_dml(content) {
            return;
        }
        let outcome = if frame == Frame::Built {
            Outcome::Built
        } else {
            self.outcome(lit, frame)
        };
        self.rd.apply(outcome, line);
    }

    /// Decodes the literal and parses it; run-time built text is `Built`. The holes of a
    /// `Param` literal are parameters when each stands where a value stands.
    fn outcome(&self, lit: Lit, frame: Frame) -> Outcome {
        if lit.to.saturating_sub(lit.from) > MAX_LITERAL_BYTES {
            return Outcome::NotRead;
        }
        let Text { s, built } = self.lang.text(self.raw, self.b, lit);
        if built {
            return Outcome::Built;
        }
        let s = if s.contains('\u{1}') {
            match value_holes(&s).filter(|_| frame == Frame::Param) {
                Some(s) => s,
                None => return Outcome::Built,
            }
        } else {
            s
        };
        let s = s.trim();
        if s.len() > MAX_LITERAL_BYTES {
            Outcome::NotRead
        } else if is_procedure_call(s) {
            Outcome::Nothing
        } else {
            self.rd.outcome(&params(s))
        }
    }
}

/// The text with each hole (`\u{1}`) as a parameter marker; `None` when a hole stands where an
/// identifier or keyword would (after `FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE`, `BY`, a dot...).
fn value_holes(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    for (n, part) in s.split('\u{1}').enumerate() {
        if n > 0 {
            let before = out.trim_end();
            let last = before.chars().next_back()?;
            let word = before
                .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            let operator = "=<>(,+-*/%".contains(last);
            let keyword = [
                "values", "limit", "offset", "in", "like", "ilike", "between", "any", "all",
            ]
            .iter()
            .any(|k| word.eq_ignore_ascii_case(k));
            if !(operator || keyword) {
                return None;
            }
            // `IN ${ids}` is a list (postgres.js): a bare marker would not parse.
            out.push_str(if word.eq_ignore_ascii_case("in") {
                "(:p)"
            } else {
                ":p"
            });
        }
        out.push_str(part);
    }
    Some(out)
}

/// Placeholders of the drivers as `:p`, which every dialect reads: `?` and `??`, `%s`, `%d`,
/// `%f` and `%(name)s`, `$1`, `@p1` and `@name`.
pub(super) fn params(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut kept) = (0, 0);
    while i < b.len() {
        let skip = placeholder(b, i);
        if skip > 0 {
            out.push_str(&text[kept..i]);
            out.push_str(":p");
            i += skip;
            kept = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[kept..]);
    out
}

/// The length of the placeholder that starts at `i`; 0 for none.
fn placeholder(b: &[u8], i: usize) -> usize {
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let word = |from: usize| b[from..].iter().take_while(|&&c| is_word(c)).count();
    let at = |k: usize| b.get(i + k).copied();
    match b[i] {
        b'?' => 1 + usize::from(at(1) == Some(b'?')),
        b'%' if matches!(at(1), Some(b's' | b'd' | b'f')) => 2,
        b'%' if at(1) == Some(b'(') => b[i + 2..]
            .iter()
            .take(64)
            .position(|&c| c == b')')
            .filter(|&n| at(n + 3) == Some(b's'))
            .map_or(0, |n| n + 4),
        b'$' if at(1).is_some_and(|c| c.is_ascii_digit()) => 1 + digits(i + 1),
        b'@' if at(1).is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && (i == 0 || !is_word(b[i - 1]) && b[i - 1] != b'@') =>
        {
            1 + word(i + 1)
        }
        _ => 0,
    }
}

/// How the backslashes of a literal read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Esc {
    /// No escapes (raw strings, Go backticks, PHP nowdoc).
    None,
    /// `\n`, `\"`, `\\`, a backslash before a line break, `\$`, `` \` `` (Python, Go, JS, PHP `"`).
    Common,
    /// Only `\\` and `\'` (PHP `'`).
    Single,
}

pub(super) fn unescape(content: &str, esc: Esc) -> String {
    if esc == Esc::None || !content.contains('\\') {
        return content.to_owned();
    }
    let mut out = String::with_capacity(content.len());
    let mut chars = content.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
        } else if esc == Esc::Single {
            match chars.peek() {
                Some(&e @ ('\\' | '\'')) => {
                    out.push(e);
                    chars.next();
                }
                _ => out.push('\\'),
            }
        } else {
            match chars.next() {
                Some('\n') => {}
                Some('\r') if chars.peek() == Some(&'\n') => {
                    chars.next();
                }
                Some(e @ ('$' | '`')) => out.push(e),
                e => escape(e, &mut out),
            }
        }
    }
    out
}

/// The literal at `i` of a masked file whose quotes delimit empty (blanked) contents:
/// `"` and `'` end on their line, the `multi` quotes anywhere; `triple` also reads `"""`.
pub(super) fn quoted(b: &[u8], i: usize, multi: &[u8], triple: bool) -> Option<Lit> {
    let q = *b.get(i)?;
    if !matches!(q, b'\'' | b'"' | b'`') {
        return None;
    }
    let open = if triple && b[i..].starts_with(&[q, q, q]) {
        3
    } else {
        1
    };
    let from = i + open;
    let rest = b.get(from..)?;
    let at = if open == 3 {
        rest.windows(3).position(|w| w == [q, q, q])?
    } else {
        // One pass: the closing quote, or the end of the line for a single-line quote.
        let one_line = !multi.contains(&q);
        rest.iter()
            .position(|&c| c == q || one_line && c == b'\n')
            .filter(|&p| rest[p] == q)?
    };
    Some(Lit {
        start: i,
        from,
        to: from + at,
        end: from + at + open,
    })
}

/// An `op` next to the literal (after it, or before it when `before`) that is no longer
/// operator (`++`, `+=`, `..`): the literal is a piece of a run-time string.
pub(super) fn infix(b: &[u8], lit: Lit, op: u8, before: bool) -> bool {
    let doubled = |at: usize| matches!(b.get(at), Some(&c) if c == op || c == b'=');
    if before {
        prev(b, lit.start).is_some_and(|p| b[p] == op && !(p > 0 && b[p - 1] == op))
    } else {
        let p = b
            .get(lit.end..)
            .and_then(|r| r.iter().position(|c| !c.is_ascii_whitespace()));
        p.is_some_and(|p| b[lit.end + p] == op && !doubled(lit.end + p + 1))
    }
}

/// The text after the literal (blanks skipped) starts with `pat`.
pub(super) fn followed_by(b: &[u8], lit: Lit, pat: &[u8]) -> bool {
    b.get(lit.end..)
        .is_some_and(|r| r.trim_ascii_start().starts_with(pat))
}
