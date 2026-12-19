//! Table reader for Ruby (ticket 15): ActiveRecord migrations, `db/schema.rb` and
//! `self.table_name =` in models. Names only, no columns (spec E12).
use super::sql_ddl::{Mention, Note, table};
use lex::{K, Tok};
use std::collections::HashSet;

#[path = "service_tables_ruby_nesting.rs"]
mod nesting;

/// Reads the tables one file names. Cheap without ActiveRecord evidence in the text.
pub(super) fn read(
    file: &str,
    text: &str,
    found: &mut Vec<Mention>,
    notes: &mut Vec<(String, Note)>,
) {
    if !(text.contains("ActiveRecord") || text.contains("ApplicationRecord")) {
        return;
    }
    let lexed = lex::lex(text);
    let toks = &lexed.toks;
    let migration = toks.windows(3).any(|w| {
        matches!((&w[0].k, &w[1].k, &w[2].k),
            (K::Id(a), K::Scope, K::Id(b)) if a == "ActiveRecord" && (b == "Migration" || b == "Schema"))
    });
    let mut walk = Walk {
        file,
        toks,
        migration,
        found,
        notes,
        models: HashSet::new(),
        nest: nesting::Nesting::new(text),
    };
    for i in 0..toks.len() {
        walk.step(i);
    }
    walk.nest.finish(file, walk.notes);
    if let (true, Some(line)) = (migration, lexed.broken) {
        notes.push((
            file.to_owned(),
            Note {
                message: format!("Ruby migration has an unterminated string, heredoc or block comment from line {line}; later tables are not read."),
                gap: true,
            },
        ));
    }
}

struct Walk<'a> {
    file: &'a str,
    toks: &'a [Tok],
    migration: bool,
    found: &'a mut Vec<Mention>,
    notes: &'a mut Vec<(String, Note)>,
    /// Names of the model classes declared so far in this file.
    models: HashSet<String>,
    /// The open `class`/`module` statements, by indentation.
    nest: nesting::Nesting,
}

/// One positional argument: its text when it is a literal, `None` otherwise.
type Arg = (Option<String>, u32);

impl Walk<'_> {
    fn id(&self, i: usize) -> Option<&str> {
        match &self.toks.get(i)?.k {
            K::Id(s) => Some(s),
            _ => None,
        }
    }

    fn is(&self, i: usize, k: K) -> bool {
        self.toks.get(i).is_some_and(|t| t.k == k)
    }

    fn step(&mut self, i: usize) {
        let Some(name) = self.id(i).map(str::to_owned) else {
            return;
        };
        let prev = i.checked_sub(1);
        let after_def = prev.is_some_and(|p| self.id(p) == Some("def"));
        let dotted = prev.is_some_and(|p| self.is(p, K::P(b'.')));
        match name.as_str() {
            "class" | "module"
                if prev.is_none_or(|p| self.is(p, K::Nl) || self.is(p, K::P(b';'))) =>
            {
                self.class(i + 1)
            }
            "end" if !dotted => {
                let before = prev.map(|p| self.toks[p].line);
                self.nest
                    .end(self.file, self.toks[i].line, before, self.notes)
            }
            "self" if !after_def => self.self_table_name(i),
            "def" if self.id(i + 1) == Some("self") => self.def_table_name(i + 2),
            _ if self.migration && !after_def && self.callable(i, dotted) => self.call(i, &name),
            _ => {}
        }
    }

    /// A migration call has no receiver, or the receiver `connection`.
    fn callable(&self, i: usize, dotted: bool) -> bool {
        !dotted || (i >= 2 && self.id(i - 2) == Some("connection"))
    }

    /// `Const(::Const)*`: the joined name and the index after it.
    fn path(&self, mut i: usize) -> Option<(String, usize)> {
        let mut out = self.id(i)?.to_owned();
        i += 1;
        while self.is(i, K::Scope) {
            out.push_str("::");
            out.push_str(self.id(i + 1)?);
            i += 2;
        }
        Some((out, i))
    }

    fn class(&mut self, i: usize) {
        let line = self.toks[i - 1].line;
        let Some((name, at)) = self.path(i) else {
            // `class << self`: no name, but an `end` of its own.
            let model = self.nest.in_model();
            return self.nest.open(self.file, line, model, self.notes);
        };
        let parent = if self.is(at, K::P(b'<')) {
            self.path(at + 1).map(|p| p.0)
        } else {
            None
        };
        let model = parent.is_some_and(|p| {
            matches!(p.as_str(), "ApplicationRecord" | "ActiveRecord::Base")
                || self.models.contains(&p)
        });
        if model {
            self.models.insert(name);
        }
        self.nest.open(self.file, line, model, self.notes);
    }

    fn self_table_name(&mut self, i: usize) {
        if !(self.nest.in_model()
            && self.is(i + 1, K::P(b'.'))
            && self.id(i + 2) == Some("table_name")
            && self.is(i + 3, K::P(b'=')))
        {
            return;
        }
        let at = self.skip_nl(i + 4);
        let (name, line) = self.arg(at);
        self.push(
            name,
            line,
            "self.table_name",
            "ActiveRecord model table name.",
        );
    }

    /// `def self.table_name`: a computed name is not read.
    fn def_table_name(&mut self, i: usize) {
        if self.nest.in_model()
            && self.is(i, K::P(b'.'))
            && self.id(i + 1) == Some("table_name")
            && !self.is(i + 2, K::P(b'='))
        {
            let line = self.toks[i + 1].line;
            self.push(
                None,
                line,
                "def table_name",
                "ActiveRecord model table name.",
            );
        }
    }

    fn skip_nl(&self, mut i: usize) -> usize {
        while self.is(i, K::Nl) {
            i += 1;
        }
        i
    }

    /// The literal text of the argument at `i` (None for anything else) and its line.
    fn arg(&self, i: usize) -> Arg {
        let Some(t) = self.toks.get(i) else {
            return (None, 0);
        };
        let literal = match &t.k {
            K::Str(s) | K::Sym(s) => s.clone(),
            _ => None,
        };
        // `"a" + b` is no literal: the value must end at an argument boundary.
        let ends = match self.toks.get(i + 1).map(|n| &n.k) {
            None | Some(K::Nl | K::Label(_) | K::P(b',' | b')' | b'{' | b'}' | b';')) => true,
            Some(K::Id(w)) => w == "do",
            _ => false,
        };
        (literal.filter(|_| ends), t.line)
    }

    /// Positional arguments of the call whose name is at `i`, at most `max`.
    fn args(&self, i: usize, max: usize) -> Vec<Arg> {
        let mut at = i + 1;
        let paren = self.is(at, K::P(b'('));
        if paren {
            at = self.skip_nl(at + 1);
        }
        let mut out = Vec::new();
        while out.len() < max {
            match self.toks.get(at).map(|t| &t.k) {
                Some(K::Str(_) | K::Sym(_) | K::Other) => {}
                Some(K::Id(w)) if !matches!(w.as_str(), "do" | "if" | "unless" | "end") => {}
                _ => break,
            }
            out.push(self.arg(at));
            if !self.is(at + 1, K::P(b',')) {
                break;
            }
            at = self.skip_nl(at + 2);
        }
        out
    }

    fn call(&mut self, i: usize, name: &str) {
        let (max, pointer, description) = match name {
            "create_table" => (1, "create_table", "Rails migration creates the table."),
            "change_table" => (1, "change_table", "Rails migration changes the table."),
            "rename_table" => (2, "rename_table", "Rails migration renames the table."),
            "drop_table" => (usize::MAX, "drop_table", "Rails migration drops the table."),
            "create_join_table" | "drop_join_table" => return self.join_table(i, name),
            _ => return,
        };
        for (literal, line) in self.args(i, max) {
            self.push(literal, line, pointer, description);
        }
    }

    /// The join table name is derived by Rails from its arguments; only `table_name:` is read.
    fn join_table(&mut self, i: usize, name: &str) {
        let (mut depth, mut at) = (0i32, i + 1);
        while let Some(t) = self.toks.get(at).filter(|_| at < i + 64) {
            match &t.k {
                K::P(b'(') => depth += 1,
                K::P(b')') => depth -= 1,
                K::Nl if depth <= 0 && !self.is(at - 1, K::P(b',')) => break,
                K::Id(w) if w == "do" => break,
                K::Label(l) if l == "table_name" => {
                    let (literal, line) = self.arg(self.skip_nl(at + 1));
                    let described = "Rails migration names the join table.";
                    return self.push(literal, line, "table_name:", described);
                }
                _ => {}
            }
            if depth < 0 {
                break;
            }
            at += 1;
        }
        self.notes.push((
            self.file.to_owned(),
            Note {
                message: format!(
                    "{name} on line {} names its join table by Rails' rule, not read; the table stays unknown.",
                    self.toks[i].line
                ),
                gap: true,
            },
        ));
    }

    fn push(
        &mut self,
        literal: Option<String>,
        line: u32,
        pointer: &'static str,
        description: &'static str,
    ) {
        let schema = literal.as_deref().and_then(schema_of);
        self.found.push(Mention {
            name: literal.as_deref().and_then(table),
            schema,
            line,
            pointer,
            description,
        });
    }
}

/// `sales.orders` names the schema `sales` (PostgreSQL adapter, see the ticket).
fn schema_of(raw: &str) -> Option<String> {
    let (schema, name) = raw.split_once('.')?;
    let valid = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    (valid(schema) && valid(name)).then(|| schema.to_ascii_lowercase())
}

/// A tolerant Ruby lexer: comments, heredocs, `%`-literals and strings never leak text
/// into the token stream. Linear in the file size; no recursion.
mod lex {
    #[derive(PartialEq)]
    pub(super) enum K {
        Id(String),
        Label(String),
        /// A string literal; `None` when it has an interpolation or is a heredoc.
        Str(Option<String>),
        Sym(Option<String>),
        Other,
        Op,
        Scope,
        P(u8),
        Nl,
    }

    pub(super) struct Tok {
        pub k: K,
        pub line: u32,
    }

    pub(super) struct Lexed {
        pub toks: Vec<Tok>,
        /// Line where an unterminated string, heredoc or block comment starts.
        pub broken: Option<u32>,
    }

    struct Lx<'a> {
        t: &'a str,
        b: &'a [u8],
        i: usize,
        counted: usize,
        line: u32,
        toks: Vec<Tok>,
        /// Heredocs opened on the current line: (terminator, may be indented, line).
        pending: Vec<(&'a str, bool, u32)>,
        broken: Option<u32>,
    }

    pub(super) fn lex(t: &str) -> Lexed {
        let mut x = Lx {
            t,
            b: t.as_bytes(),
            i: 0,
            counted: 0,
            line: 1,
            toks: Vec::new(),
            pending: Vec::new(),
            broken: None,
        };
        x.run();
        Lexed {
            toks: x.toks,
            broken: x.broken,
        }
    }

    fn ident_byte(c: u8) -> bool {
        c.is_ascii_alphanumeric() || c == b'_' || c >= 128
    }

    fn delim(c: u8) -> bool {
        matches!(c, b'(' | b'[' | b'{' | b'<' | b'|' | b'!' | b'/')
    }

    impl<'a> Lx<'a> {
        fn byte(&self, at: usize) -> u8 {
            self.b.get(at).copied().unwrap_or(0)
        }

        fn push(&mut self, k: K, pos: usize) {
            let n = self.b[self.counted..pos]
                .iter()
                .filter(|&&c| c == b'\n')
                .count();
            self.line += n as u32;
            self.counted = pos;
            self.toks.push(Tok { k, line: self.line });
        }

        fn mark_broken(&mut self, pos: usize) {
            let line = self.line
                + self.b[self.counted..pos]
                    .iter()
                    .filter(|&&c| c == b'\n')
                    .count() as u32;
            self.broken.get_or_insert(line);
            self.i = self.b.len();
        }

        fn value_end(&self) -> bool {
            match self.toks.last().map(|t| &t.k) {
                Some(K::Id(_) | K::Str(_) | K::Sym(_) | K::Other) => true,
                Some(K::P(c)) => matches!(c, b')' | b']' | b'}'),
                _ => false,
            }
        }

        fn run(&mut self) {
            if !self.line_start() {
                return;
            }
            while self.i < self.b.len() {
                let (i, c) = (self.i, self.b[self.i]);
                match c {
                    b' ' | b'\t' | b'\r' => self.i += 1,
                    b'\n' => {
                        self.push(K::Nl, i);
                        self.i += 1;
                        self.bodies();
                        if !self.line_start() {
                            return;
                        }
                    }
                    b'\\' if self.byte(i + 1) == b'\n' => self.i += 2,
                    b'#' => self.i = self.t[i..].find('\n').map_or(self.b.len(), |n| i + n),
                    _ => self.token(c),
                }
            }
        }

        fn token(&mut self, c: u8) {
            let i = self.i;
            match c {
                b'"' | b'\'' | b'`' => self.string(c, false),
                b'%' => self.percent(),
                b'<' => self.heredoc(),
                b':' => self.colon(),
                b'=' => self.equals(),
                b'/' if !self.value_end() => self.regex(),
                b'0'..=b'9' | b'@' | b'$' => self.plain_word(),
                _ if ident_byte(c) => self.ident(),
                _ => {
                    self.push(K::P(c), i);
                    self.i += 1;
                }
            }
        }

        /// At a line start: skips `=begin ... =end`, stops at `__END__`.
        fn line_start(&mut self) -> bool {
            let rest = &self.b[self.i..];
            let word_end = |n: usize, ends: &[u8]| rest.get(n).is_none_or(|c| ends.contains(c));
            if rest.starts_with(b"__END__") && word_end(7, b"\r\n") {
                self.i = self.b.len();
                return false;
            }
            if rest.starts_with(b"=begin") && word_end(6, b" \t\r\n") {
                match self.t[self.i..].find("\n=end") {
                    Some(n) => {
                        let at = self.i + n + 5;
                        self.i = self.t[at..].find('\n').map_or(self.b.len(), |m| at + m);
                    }
                    None => self.mark_broken(self.i),
                }
            }
            true
        }

        /// Skips the bodies of the heredocs opened on the line just ended.
        fn bodies(&mut self) {
            for (id, indent, line) in std::mem::take(&mut self.pending) {
                let mut found = false;
                while self.i < self.b.len() && !found {
                    let end = self.t[self.i..]
                        .find('\n')
                        .map_or(self.b.len(), |n| self.i + n);
                    let l = self.t[self.i..end].trim_end_matches('\r');
                    found = (if indent { l.trim() } else { l }) == id;
                    self.i = (end + 1).min(self.b.len());
                }
                if !found {
                    self.broken.get_or_insert(line);
                }
            }
        }

        fn heredoc(&mut self) {
            let i = self.i;
            let mut j = i + 2;
            let squiggly = matches!(self.byte(j), b'~' | b'-');
            j += usize::from(squiggly);
            let quote = self.byte(j);
            let quoted = matches!(quote, b'"' | b'\'');
            j += usize::from(quoted);
            let start = j;
            while ident_byte(self.byte(j)) {
                j += 1;
            }
            let first = self.byte(start);
            let id = &self.t[start..j];
            let shaped = self.byte(i + 1) == b'<'
                && (first.is_ascii_alphabetic() || first == b'_')
                && (!quoted || self.byte(j) == quote)
                && (squiggly || quoted || (first.is_ascii_uppercase() && !self.value_end()));
            if !shaped {
                let two = self.byte(i + 1) == b'<';
                self.push(if two { K::Op } else { K::P(b'<') }, i);
                self.i += 1 + usize::from(two);
                return;
            }
            let line = self.line
                + self.b[self.counted..i]
                    .iter()
                    .filter(|&&c| c == b'\n')
                    .count() as u32;
            self.pending.push((id, squiggly, line));
            self.push(K::Str(None), i);
            self.i = j + usize::from(quoted);
        }

        /// A `"`, `'` or backtick string starting at `self.i`, or a quoted symbol (`sym`).
        fn string(&mut self, q: u8, sym: bool) {
            let start = self.i;
            let (mut j, mut dynamic) = (start + 1, false);
            while j < self.b.len() && self.b[j] != q {
                match self.b[j] {
                    b'\\' => j += 2,
                    b'#' if q != b'\'' && self.byte(j + 1) == b'{' => {
                        dynamic = true;
                        j = self.skip_braces(j + 1);
                    }
                    _ => j += 1,
                }
            }
            if j >= self.b.len() {
                return self.mark_broken(start);
            }
            let value = (!dynamic).then(|| self.t[start + 1..j].to_owned());
            let k = match (q, sym) {
                (b'`', _) => K::Other,
                (_, true) => K::Sym(value),
                _ => K::Str(value),
            };
            self.push(k, start);
            self.i = j + 1;
        }

        /// The index after the `}` balancing the `{` at `at` (nested quotes are not honoured).
        fn skip_braces(&self, mut at: usize) -> usize {
            let mut depth = 0usize;
            while at < self.b.len() {
                match self.b[at] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            return at + 1;
                        }
                    }
                    _ => {}
                }
                at += 1;
            }
            at
        }

        /// The kind letter and the opening delimiter of a `%` literal at `self.i`.
        fn percent_open(&self) -> Option<(u8, usize)> {
            let i = self.i;
            let n = self.byte(i + 1);
            let spaced_id = matches!(self.toks.last().map(|t| &t.k), Some(K::Id(_)))
                && i > 0
                && self.b[i - 1] == b' ';
            if self.value_end() && !spaced_id {
                return None;
            }
            if b"qQwWiIrsx".contains(&n) && delim(self.byte(i + 2)) {
                Some((n, i + 2))
            } else {
                delim(n).then_some((b'Q', i + 1))
            }
        }

        /// The index of the closing delimiter of the literal opened at `open`, and whether
        /// it interpolates; `None` when it is unterminated.
        fn percent_close(&self, open: usize) -> Option<(usize, bool)> {
            let (o, close) = match self.b[open] {
                b'(' => (b'(', b')'),
                b'[' => (b'[', b']'),
                b'{' => (b'{', b'}'),
                b'<' => (b'<', b'>'),
                c => (0, c),
            };
            let (mut j, mut depth, mut dynamic) = (open + 1, 1usize, false);
            while j < self.b.len() {
                let c = self.b[j];
                if c == b'\\' {
                    j += 2;
                    continue;
                }
                dynamic |= c == b'#' && self.byte(j + 1) == b'{';
                depth += usize::from(o != 0 && c == o);
                if c == close {
                    depth -= 1;
                    if depth == 0 {
                        return Some((j, dynamic));
                    }
                }
                j += 1;
            }
            None
        }

        fn percent(&mut self) {
            let i = self.i;
            let Some((kind, open)) = self.percent_open() else {
                self.push(K::P(b'%'), i);
                self.i += 1;
                return;
            };
            let Some((j, dynamic)) = self.percent_close(open) else {
                return self.mark_broken(i);
            };
            let text = &self.t[open + 1..j];
            let k = match kind {
                b'q' => K::Str(Some(text.to_owned())),
                b'Q' => K::Str((!dynamic).then(|| text.to_owned())),
                _ => K::Other,
            };
            self.push(k, i);
            self.i = j + 1;
        }

        fn colon(&mut self) {
            let i = self.i;
            let n = self.byte(i + 1);
            if n == b':' {
                self.push(K::Scope, i);
                self.i += 2;
            } else if n == b'"' || n == b'\'' {
                self.i += 1;
                self.string(n, true);
            } else if n.is_ascii_alphabetic() || n == b'_' {
                let mut j = i + 1;
                while ident_byte(self.byte(j)) {
                    j += 1;
                }
                self.push(K::Sym(Some(self.t[i + 1..j].to_owned())), i);
                self.i = j;
            } else {
                self.push(K::P(b':'), i);
                self.i += 1;
            }
        }

        fn equals(&mut self) {
            let i = self.i;
            let n = self.byte(i + 1);
            let prev = if i > 0 { self.b[i - 1] } else { 0 };
            let double = matches!(n, b'=' | b'~' | b'>');
            if double || matches!(prev, b'!' | b'<' | b'>' | b'=') {
                self.push(K::Op, i);
                self.i += 1 + usize::from(double);
            } else {
                self.push(K::P(b'='), i);
                self.i += 1;
            }
        }

        /// A regexp literal: skipped to its closing `/` on the same line.
        fn regex(&mut self) {
            let i = self.i;
            let mut j = i + 1;
            while j < self.b.len() && self.b[j] != b'/' && self.b[j] != b'\n' {
                j += if self.b[j] == b'\\' { 2 } else { 1 };
            }
            self.push(K::Other, i);
            self.i = (j + 1).min(self.b.len());
        }

        /// Numbers and `@ivar`/`$gvar` words: never a name.
        fn plain_word(&mut self) {
            let i = self.i;
            let mut j = i + 1;
            while ident_byte(self.byte(j)) || self.byte(j) == b'@' {
                j += 1;
            }
            self.push(K::Other, i);
            self.i = j;
        }

        fn ident(&mut self) {
            let i = self.i;
            let mut j = i;
            while ident_byte(self.byte(j)) {
                j += 1;
            }
            if matches!(self.byte(j), b'?' | b'!') && self.byte(j + 1) != b'=' {
                j += 1;
            }
            let word = self.t[i..j].to_owned();
            if self.byte(j) == b':' && self.byte(j + 1) != b':' {
                self.push(K::Label(word), i);
                j += 1;
            } else {
                self.push(K::Id(word), i);
            }
            self.i = j;
        }
    }
}
