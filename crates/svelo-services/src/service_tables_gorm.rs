//! Table reader for GORM models (ticket 13): `TableName()` with a literal, the default
//! name of a struct (see `naming`), and `.Table("x")` calls, all in files that import
//! `gorm.io/gorm`. Limits: a model in a file without that import is not derivable from one
//! file; a `NamingStrategy` set in another file changes default names unseen.
use super::sql_ddl::{Mention, Note, table};
use std::collections::{BTreeMap, BTreeSet};
use svelo_flow_common::lang_blank::{blank_regions, find, line_end};

use structs::{Method, Model, scan};

#[path = "service_tables_gorm_notes.rs"]
mod unread;

const IMPORT: &str = "\"gorm.io/gorm\"";

/// Reads the tables one file names; `_test.go` files are not service sources.
pub(super) fn read(
    file: &str,
    text: &str,
    found: &mut Vec<Mention>,
    notes: &mut Vec<(String, Note)>,
) {
    if file.ends_with("_test.go") || !text.contains(IMPORT) {
        return;
    }
    let masked = mask(text);
    let Some(alias) = import_alias(text, &masked) else {
        return;
    };
    let lines: Vec<usize> = text.match_indices('\n').map(|(i, _)| i).collect();
    let line = |at: usize| lines.partition_point(|&p| p < at) as u32 + 1;
    let (models, methods, types) = scan(text, &masked, &alias, &line);
    let strategy = masked.contains("NamingStrategy");
    let owned = owned(&models, &methods);
    for model in models
        .iter()
        .enumerate()
        .filter(|(i, _)| owned.contains(i))
        .map(|(_, m)| m)
    {
        match methods.get(&model.name) {
            Some(Method::Literal(raw, at)) => found.push(declared(raw, *at)),
            Some(Method::Other(at)) => found.push(unknown(*at)),
            Some(Method::Odd) => notes.push(note(file, model, "TableName() has another signature")),
            None if strategy => notes.push(note(file, model, "the file sets a NamingStrategy")),
            None => match naming::default_name(&model.name) {
                Ok(name) => found.push(Mention {
                    name: Some(name),
                    schema: None,
                    line: model.line,
                    pointer: "struct",
                    description: "GORM model; the table is named after the struct by convention.",
                }),
                Err(why) => notes.push(note(file, model, why)),
            },
        }
    }
    let loose = methods.iter().filter_map(|(r, m)| match m {
        Method::Literal(_, at) | Method::Other(at) => Some((r.as_str(), *at)),
        Method::Odd => None,
    });
    unread::orphans(file, loose, &types, notes);
    table_calls(text, &masked, &line, found);
}

fn note(file: &str, model: &Model, why: &str) -> (String, Note) {
    let message = format!(
        "GORM model `{}` (line {}): its table name is not derived ({why}); the table stays unknown.",
        model.name, model.line
    );
    (file.to_owned(), Note { message, gap: true })
}

fn unknown(line: u32) -> Mention {
    Mention {
        name: None,
        schema: None,
        line,
        pointer: "TableName",
        description: "GORM TableName() method.",
    }
}

/// `TableName()` returning the literal `raw`, `schema.table` or `table`.
fn declared(raw: &str, line: u32) -> Mention {
    let mut m = unknown(line);
    m.description = "GORM TableName() method; its literal is the table name.";
    let parts: Vec<&str> = raw.split('.').collect();
    match parts[..] {
        [name] => m.name = table(name),
        [schema, name] => {
            m.name = table(name);
            m.schema = table(schema);
        }
        _ => {}
    }
    m
}

/// The indices of the structs that are models: a `gorm:"…"` tag, `gorm.Model` (also through a
/// struct of the file that embeds it) or a `TableName() string` method.
fn owned(models: &[Model], methods: &BTreeMap<String, Method>) -> BTreeSet<usize> {
    let mut embedders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, m) in models.iter().enumerate() {
        for e in &m.embeds {
            embedders.entry(e).or_default().push(i);
        }
    }
    let mut out = BTreeSet::new();
    let mut todo: Vec<usize> = (0..models.len()).filter(|&i| models[i].model).collect();
    while let Some(i) = todo.pop() {
        if out.insert(i) {
            todo.extend(embedders.get(models[i].name.as_str()).into_iter().flatten());
        }
    }
    for (i, m) in models.iter().enumerate() {
        let named = matches!(
            methods.get(&m.name),
            Some(Method::Literal(..) | Method::Other(_))
        );
        if m.tagged || named {
            out.insert(i);
        }
    }
    out
}

/// `db.Table("x")`: the name position `Table(` after a dot, only a plain literal.
fn table_calls(text: &str, masked: &str, line: &dyn Fn(usize) -> u32, found: &mut Vec<Mention>) {
    let b = masked.as_bytes();
    for (at, _) in masked.match_indices("Table") {
        let end = at + 5;
        let word = (at > 0 && is_id(b[at - 1])) || b.get(end).is_some_and(|&c| is_id(c));
        if word || !masked[..at].trim_end().ends_with('.') {
            continue;
        }
        let Some(rest) = masked[end..].trim_start().strip_prefix('(') else {
            continue;
        };
        let rest = rest.trim_start();
        if unread::is_expression(rest) {
            found.push(unread::variable_table(line(at)));
            continue;
        }
        let Some(q) = rest.bytes().next().filter(|c| matches!(c, b'"' | b'`')) else {
            continue;
        };
        let open = masked.len() - rest.len();
        let Some(close) = rest[1..].find(q as char).map(|i| open + 1 + i) else {
            continue;
        };
        if !masked[close + 1..].trim_start().starts_with(')') {
            continue;
        }
        if let Some((schema, name)) = call_name(&text[open + 1..close]) {
            found.push(Mention {
                name: Some(name),
                schema,
                line: line(at),
                pointer: "Table(",
                description: "GORM Table() call with a literal table name.",
            });
        }
    }
}

/// `users`, `public.users`, `users u`, `users as u`; anything else (SQL, `(?)`) is no name.
fn call_name(lit: &str) -> Option<(Option<String>, String)> {
    let words: Vec<&str> = lit.split_whitespace().collect();
    let ident =
        |s: &str| !s.is_empty() && s.bytes().all(is_id) && !s.as_bytes()[0].is_ascii_digit();
    let ok = match words[..] {
        [_] => true,
        [_, alias] => ident(alias),
        [_, as_, alias] => as_.eq_ignore_ascii_case("as") && ident(alias),
        _ => false,
    };
    let (schema, name) = match words.first()?.split_once('.') {
        Some((s, n)) => (Some(s), n),
        None => (None, *words.first()?),
    };
    (ok && ident(name) && schema.is_none_or(ident)).then(|| {
        (
            schema.map(str::to_ascii_lowercase),
            name.to_ascii_lowercase(),
        )
    })
}

/// How `gorm.io/gorm` is imported: its alias (`gorm` by default); `None` when the import is
/// not code; `""` for a blank or dot import, which gives no qualified `gorm.Model`.
fn import_alias(text: &str, masked: &str) -> Option<String> {
    let at = text
        .find(IMPORT)
        .filter(|&at| masked.as_bytes()[at] == b'"')?;
    let before = masked[..at].trim_end().as_bytes();
    let start = before.iter().rposition(|&c| !is_id(c)).map_or(0, |p| p + 1);
    let word = &masked[start..before.len()];
    let same_line = !masked[start..at].contains('\n');
    Some(match word {
        _ if before.ends_with(b".") => String::new(),
        "" | "import" => "gorm".into(),
        "_" => String::new(),
        w if same_line => w.into(),
        _ => "gorm".into(),
    })
}

pub(super) fn is_id(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

/// `src` with comments and the contents of string, raw string and rune literals blanked.
fn mask(src: &str) -> String {
    blank_regions(src, |b, i| match b[i] {
        b'/' if b.get(i + 1) == Some(&b'/') => Some((i, line_end(b, i), line_end(b, i))),
        b'/' if b.get(i + 1) == Some(&b'*') => {
            let end = find(b, i + 2, b"*/").map_or(b.len(), |p| p + 2);
            Some((i, end, end))
        }
        b'`' => {
            let end = find(b, i + 1, b"`").unwrap_or(b.len());
            Some((i + 1, end, end + 1))
        }
        b'"' | b'\'' => {
            let mut j = i + 1;
            while j < b.len() && b[j] != b[i] && b[j] != b'\n' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let j = j.min(b.len());
            Some((i + 1, j, j + 1))
        }
        _ => None,
    })
}

/// Default table names: GORM's `NamingStrategy.TableName` is `inflection.Plural(toDBName(name))`
/// (go-gorm/gorm schema/naming.go; jinzhu/inflection inflections.go). Only what both can be
/// stated exactly for is ported; every other word is a diagnostic.
mod naming {
    /// Whole-name uncountables (`^(?i)(word)$`) of inflection.
    const UNCOUNTABLE: [&str; 28] = [
        "equipment",
        "information",
        "rice",
        "money",
        "species",
        "series",
        "fish",
        "sheep",
        "jeans",
        "police",
        "milk",
        "salt",
        "time",
        "water",
        "paper",
        "food",
        "art",
        "cash",
        "music",
        "help",
        "luck",
        "oil",
        "progress",
        "rain",
        "research",
        "shopping",
        "software",
        "traffic",
    ];
    /// Singulars of inflection's irregular rules; each matches as a suffix (`man$`).
    const IRREGULAR: [&str; 12] = [
        "person", "man", "child", "sex", "move", "ombie", "goose", "foot", "moose", "tooth",
        "leaf", "chassis",
    ];
    /// Words (whole name) and endings whose rule gives something other than `+s`/`+es`/`+ies`.
    const WHOLE: [&str; 6] = ["ox", "oxen", "mouse", "louse", "mice", "lice"];
    const ENDINGS: [&str; 14] = [
        "ix", "ex", "fe", "lf", "rf", "tum", "ium", "ta", "ia", "octopi", "viri", "buffalo",
        "tomato", "quiz",
    ];

    /// The table name of struct `go`, or why it is not derived.
    pub fn default_name(go: &str) -> Result<String, &'static str> {
        let snake = snake(go).ok_or("digits, acronyms or underscores in the struct name; GORM's snake_case rules for them are not ported")?;
        plural(&snake).ok_or("the plural is not the regular s/es/ies rule; irregular and uncountable words are not guessed")
    }

    /// `OrderItem` -> `order_item` for names of words made of one capital and lower-case
    /// letters (what `toDBName` gives without initialisms, digits or runs of capitals).
    fn snake(go: &str) -> Option<String> {
        let b = go.as_bytes();
        if b.len() == 1 && b[0].is_ascii_uppercase() {
            return Some(go.to_ascii_lowercase());
        }
        let word = |i: usize| {
            b[i].is_ascii_uppercase() && b.get(i + 1).is_some_and(u8::is_ascii_lowercase)
        };
        let mut out = String::new();
        for (i, c) in go.char_indices() {
            if word(i) {
                if i > 0 {
                    out.push('_');
                }
                out.push(c.to_ascii_lowercase());
            } else if c.is_ascii_lowercase() && i > 0 {
                out.push(c);
            } else {
                return None;
            }
        }
        Some(out)
    }

    fn plural(s: &str) -> Option<String> {
        let ends = |x: &str| s.ends_with(x);
        let last = *s.as_bytes().last()?;
        if UNCOUNTABLE.contains(&s) || WHOLE.contains(&s) || IRREGULAR.iter().any(|x| ends(x)) {
            return None;
        }
        if ENDINGS.iter().any(|x| ends(x)) || (last == b's' && !ends("ss")) {
            return None;
        }
        if ["x", "ch", "sh", "ss"].iter().any(|x| ends(x)) {
            return Some(format!("{s}es"));
        }
        if last == b'y' {
            let prev = *s.as_bytes().get(s.len().checked_sub(2)?)?;
            return match prev {
                b'a' | b'e' | b'i' | b'o' => Some(format!("{s}s")),
                b'u' | b'y' | b'_' => None,
                _ => Some(format!("{}ies", &s[..s.len() - 1])),
            };
        }
        Some(format!("{s}s"))
    }
}

/// Struct and `TableName` method scan of one Go file (top level only, no recursion).
mod structs {
    use super::is_id;
    use std::collections::{BTreeMap, BTreeSet};

    pub struct Model {
        pub name: String,
        pub line: u32,
        /// Embeds `gorm.Model` itself.
        pub model: bool,
        /// Has a field tag with a `gorm` key.
        pub tagged: bool,
        /// Same-file structs it embeds (candidates for a transitive `gorm.Model`).
        pub embeds: Vec<String>,
    }

    /// `TableName()` of a type: a literal, another body, or another signature.
    pub enum Method {
        Literal(String, u32),
        Other(u32),
        Odd,
    }

    struct Cx<'a> {
        text: &'a str,
        m: &'a str,
        b: &'a [u8],
        alias: &'a str,
        line: &'a dyn Fn(usize) -> u32,
        models: Vec<Model>,
        methods: BTreeMap<String, Method>,
        /// Every type name declared in the file, struct or not.
        declared: BTreeSet<String>,
    }

    pub fn scan(
        text: &str,
        m: &str,
        alias: &str,
        line: &dyn Fn(usize) -> u32,
    ) -> (Vec<Model>, BTreeMap<String, Method>, BTreeSet<String>) {
        let mut cx = Cx {
            text,
            m,
            b: m.as_bytes(),
            alias,
            line,
            models: Vec::new(),
            methods: BTreeMap::new(),
            declared: BTreeSet::new(),
        };
        cx.run();
        (cx.models, cx.methods, cx.declared)
    }

    fn skip(b: &[u8], mut i: usize, set: &[u8]) -> usize {
        while i < b.len() && set.contains(&b[i]) {
            i += 1;
        }
        i
    }

    fn word_end(b: &[u8], mut i: usize) -> usize {
        while i < b.len() && is_id(b[i]) {
            i += 1;
        }
        i
    }

    /// The offset after the bracket that closes the one at `open`; the end when none does.
    fn close(b: &[u8], open: usize) -> usize {
        let (o, c) = match b[open] {
            b'[' => (b'[', b']'),
            _ => (b'{', b'}'),
        };
        let mut depth = 0usize;
        for (i, &x) in b.iter().enumerate().skip(open) {
            depth += usize::from(x == o);
            if x == c {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
        }
        b.len()
    }

    /// The end of a declaration that is no struct: next line break outside brackets.
    fn spec_end(b: &[u8], mut i: usize) -> usize {
        let mut depth = 0usize;
        while i < b.len() {
            match b[i] {
                b'(' | b'{' | b'[' => depth += 1,
                b')' | b'}' | b']' if depth == 0 => return i,
                b')' | b'}' | b']' => depth -= 1,
                b'\n' | b';' if depth == 0 => return i,
                _ => {}
            }
            i += 1;
        }
        i
    }

    /// The first `)` within a short span (a receiver or an empty parameter list).
    fn paren(b: &[u8], from: usize) -> Option<usize> {
        let span = &b[from..b.len().min(from + 256)];
        span.iter().position(|&c| c == b')').map(|p| from + p)
    }

    fn has_word(m: &str, at: usize, word: &str) -> bool {
        m.get(at..).is_some_and(|r| r.starts_with(word))
            && !m.as_bytes().get(at + word.len()).is_some_and(|&c| is_id(c))
    }

    fn gorm_key(tag: &str) -> bool {
        tag.match_indices("gorm:\"")
            .any(|(p, _)| p == 0 || matches!(tag.as_bytes()[p - 1], b' ' | b'\t'))
    }

    impl Cx<'_> {
        fn run(&mut self) {
            let (b, mut i) = (self.b, 0);
            while i < b.len() {
                if b[i] == b'{' {
                    i = close(b, i);
                } else if is_id(b[i]) {
                    let e = word_end(b, i);
                    i = match &self.m[i..e] {
                        "type" => self.types(e),
                        "func" => self.func(e),
                        _ => e,
                    };
                } else {
                    i += 1;
                }
            }
        }

        fn types(&mut self, e: usize) -> usize {
            let b = self.b;
            let i = skip(b, e, b" \t\r\n");
            if b.get(i) != Some(&b'(') {
                return self.spec(i).max(e);
            }
            let mut j = i + 1;
            loop {
                j = skip(b, j, b" \t\r\n;");
                if j >= b.len() || b[j] == b')' {
                    return (j + 1).min(b.len());
                }
                j = self.spec(j).max(j + 1);
            }
        }

        fn spec(&mut self, i: usize) -> usize {
            let b = self.b;
            if !b.get(i).is_some_and(|&c| is_id(c)) {
                return spec_end(b, i);
            }
            let ne = word_end(b, i);
            self.declared.insert(self.m[i..ne].to_owned());
            let mut j = skip(b, ne, b" \t");
            if b.get(j) == Some(&b'[') {
                j = skip(b, close(b, j), b" \t");
            }
            if has_word(self.m, j, "struct") {
                let k = skip(b, j + 6, b" \t");
                if b.get(k) == Some(&b'{') {
                    let end = close(b, k);
                    let to = if end > k + 1 && b[end - 1] == b'}' {
                        end - 1
                    } else {
                        end
                    };
                    let mut model = self.fields(k + 1, to);
                    model.name = self.m[i..ne].to_owned();
                    model.line = (self.line)(i);
                    self.models.push(model);
                    return end;
                }
            }
            spec_end(b, ne)
        }

        /// The fields of a struct body: tag, `gorm.Model`, embedded names.
        fn fields(&self, from: usize, to: usize) -> Model {
            let mut model = Model {
                name: String::new(),
                line: 0,
                model: false,
                tagged: false,
                embeds: Vec::new(),
            };
            let (mut start, mut depth) = (from, 0usize);
            for i in from..=to {
                if i == to || (depth == 0 && matches!(self.b[i], b'\n' | b';')) {
                    self.field(start, i, &mut model);
                    start = i + 1;
                } else {
                    match self.b[i] {
                        b'{' | b'(' | b'[' => depth += 1,
                        b'}' | b')' | b']' => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                }
            }
            model
        }

        fn field(&self, s: usize, e: usize, model: &mut Model) {
            let Some(raw) = self.m.get(s..e) else { return };
            let seg = raw.trim();
            let a = s + raw.len() - raw.trim_start().len();
            let mut head = seg;
            if let Some(&q) = seg.as_bytes().last().filter(|c| matches!(c, b'`' | b'"')) {
                let last = seg.len() - 1;
                if let Some(o) = seg[..last].rfind(q as char).filter(|&o| o > 0) {
                    model.tagged |= gorm_key(&self.text[a + o + 1..a + last]);
                    head = seg[..o].trim_end();
                }
            }
            let mut words = head.split_whitespace();
            let (Some(first), None) = (words.next(), words.next()) else {
                return;
            };
            let name = first.trim_start_matches('*');
            if !self.alias.is_empty() && name.strip_prefix(self.alias) == Some(".Model") {
                model.model = true;
            } else if let Some(n) = name
                .split('[')
                .next()
                .filter(|n| !n.is_empty() && n.bytes().all(is_id))
            {
                model.embeds.push(n.to_owned());
            }
        }

        /// `func (r T) TableName() string { return "x" }`; returns the offset to go on from.
        fn func(&mut self, e: usize) -> usize {
            let (b, m) = (self.b, self.m);
            let i = skip(b, e, b" \t");
            let (Some(close_recv), true) = (paren(b, i), b.get(i) == Some(&b'(')) else {
                return e;
            };
            let j = skip(b, close_recv + 1, b" \t");
            let p = skip(b, j + 9, b" \t");
            if !has_word(m, j, "TableName") || b.get(p) != Some(&b'(') {
                return close_recv + 1;
            }
            let recv = m[i + 1..close_recv].split_whitespace().last().unwrap_or("");
            let recv = recv.trim_start_matches('*').split('[').next().unwrap_or("");
            let at = (self.line)(j);
            let Some(q) = paren(b, p) else { return p + 1 };
            let r = skip(b, q + 1, b" \t");
            let k = skip(b, r + 6, b" \t");
            let plain = m[p + 1..q].trim().is_empty()
                && has_word(m, r, "string")
                && b.get(k) == Some(&b'{');
            let (method, next) = if plain {
                let end = close(b, k);
                let to = if end > k + 1 && b[end - 1] == b'}' {
                    end - 1
                } else {
                    end
                };
                match self.returned(k + 1, to) {
                    Some(lit) => (Method::Literal(lit, at), end),
                    None => (Method::Other(at), end),
                }
            } else if let Some(open) = super::unread::named_result_body(&m[p + 1..q], m, r) {
                (Method::Other(at), close(b, open))
            } else {
                (Method::Odd, q + 1)
            };
            self.methods.entry(recv.to_owned()).or_insert(method);
            next
        }

        /// The literal of a body that is only `return "x"`.
        fn returned(&self, from: usize, to: usize) -> Option<String> {
            let rest = self.m.get(from..to)?.trim_start();
            let rest = rest
                .strip_prefix("return")
                .filter(|r| !r.bytes().next().is_some_and(is_id))?;
            let lit = rest.trim_start();
            let open = to - lit.len();
            let q = *lit
                .as_bytes()
                .first()
                .filter(|c| matches!(c, b'"' | b'`'))?;
            let end = open + 1 + lit[1..].find(q as char)?;
            if !lit[end - open + 1..]
                .trim()
                .trim_start_matches(';')
                .trim()
                .is_empty()
            {
                return None;
            }
            let value = &self.text[open + 1..end];
            (q == b'`' || !value.contains('\\')).then(|| value.to_owned())
        }
    }
}
