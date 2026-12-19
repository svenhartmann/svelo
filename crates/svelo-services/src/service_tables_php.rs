//! Table reader for PHP (ticket 14, spec E9/E12): Doctrine entities (attribute and docblock
//! annotation), Eloquent models and Laravel migrations. Names, and the Doctrine schema when
//! declared; no columns. A default name (Doctrine naming strategy, Laravel's plural of the
//! class name) is project configuration or an inflector and is never guessed: a diagnostic.
//! Class names resolve through the file's `use` lines, so a lookalike class never matches.
use super::schema::{at, schema_at};
use super::sql_ddl::{Mention, Note, table};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use svelo_flow_common::lang_php;
use svelo_flow_common::lang_text::{ident_end, is_id, next_nonws, prev_nonws, prev_word};

#[path = "service_tables_php_window.rs"]
mod window;

const ENTITY: &str = "Doctrine\\ORM\\Mapping\\Entity";
const TABLE: &str = "Doctrine\\ORM\\Mapping\\Table";
const INHERIT: &str = "Doctrine\\ORM\\Mapping\\InheritanceType";
const FACADE: &str = "Illuminate\\Support\\Facades\\Schema";
const MODELS: [&str; 3] = [
    "Illuminate\\Database\\Eloquent\\Model",
    "Illuminate\\Foundation\\Auth\\User",
    "Illuminate\\Database\\Eloquent\\Relations\\Pivot",
];
/// Longest annotation argument list read from a docblock.
const ANNOTATION_CAP: usize = 2000;

type Notes = Vec<(String, Note)>;

/// One file: the text, its mask (comments and string contents blanked, same offsets),
/// the offsets of its line starts, imports and namespace.
struct Cx<'a> {
    file: &'a str,
    text: &'a str,
    mask: String,
    starts: Vec<usize>,
    uses: BTreeMap<String, String>,
    ns: String,
    /// (close, open) of every `[`, ascending by close; (open, close) of every `(`, by open.
    squares: Vec<(usize, usize)>,
    parens: Vec<(usize, usize)>,
}

impl Cx<'_> {
    fn line(&self, at: usize) -> u32 {
        self.starts.partition_point(|&s| s <= at) as u32
    }

    fn qualify(&self, name: &str) -> String {
        lang_php::qualify(name, &self.uses, &self.ns)
    }

    fn note(&self, notes: &mut Notes, at: usize, message: String) {
        let message = format!("line {}: {message}", self.line(at));
        notes.push((self.file.into(), Note { message, gap: true }));
    }
}

/// What a class declares through Doctrine mappings.
enum Claim {
    Entity,
    /// `InheritanceType`; `true` for the literal `SINGLE_TABLE`.
    Inherit(bool),
    Table(Decl),
}

/// A Doctrine `Table` mapping: `name` is `None` without a name argument, `Some(None)` for
/// one that is not a literal table name.
struct Decl {
    name: Option<Option<String>>,
    schema: Option<String>,
    line: u32,
    pointer: &'static str,
}

/// One `class` declaration (`Cls::body_end` is `None` when it is not closed).
struct Info<'a> {
    kw: usize,
    name: String,
    cls: &'a Cls,
    is_abstract: bool,
    parent: Option<String>,
    claims: Vec<Claim>,
}

/// A `class`, `enum`, `interface` or `trait` block found by [`Scan`].
struct Cls {
    kw: usize,
    /// A named `class` (not an enum, trait, interface or anonymous class).
    class: bool,
    name: String,
    /// From the end of the name to the opening brace.
    header: Range<usize>,
    body_end: Option<usize>,
    /// The header ended further than 512 bytes from its `class` word: the `{` was not looked for.
    long_header: bool,
    /// The `$name` words directly in the body (not in a method or a parameter list).
    props: Vec<(usize, usize)>,
}

/// One forward pass over the masked text: class blocks (brace stack), top-level `use`
/// words, bracket pairs. Every later lookup is a binary search, so no helper has to walk
/// to the end of the file per occurrence (hostile input: nested or never closed blocks).
#[derive(Default)]
struct Scan {
    classes: Vec<Cls>,
    /// Top-level `use` words with the `;` that ends their statement.
    uses: Vec<(usize, Option<usize>)>,
    unended: usize,
    squares: Vec<(usize, usize)>,
    parens: Vec<(usize, usize)>,
    /// First `#[` that never closes.
    unclosed: Option<usize>,
    /// Open braces: the class they belong to, and the parenthesis depth outside.
    stack: Vec<(Option<usize>, usize)>,
    open_squares: Vec<usize>,
    open_parens: Vec<usize>,
    depth: usize,
    in_class: usize,
    pending: Option<usize>,
    after_new: bool,
}

impl Scan {
    fn run(mask: &str) -> Scan {
        let (b, mut s, mut k) = (mask.as_bytes(), Scan::default(), 0);
        while k < b.len() {
            if is_id(b[k]) && (k == 0 || !is_id(b[k - 1])) {
                k = s.word(mask, k);
            } else {
                s.byte(b[k], k);
                k += 1;
            }
        }
        s.abandon(b.len());
        s.unclosed =
            (s.open_squares.iter()).find_map(|&o| (o > 0 && b[o - 1] == b'#').then_some(o - 1));
        s.parens.sort_unstable();
        s
    }

    fn byte(&mut self, c: u8, k: usize) {
        match c {
            b'{' => self.open(k),
            b'}' => self.close(k),
            b'(' => {
                self.depth += 1;
                self.open_parens.push(k);
            }
            b')' => {
                self.depth = self.depth.saturating_sub(1);
                if let Some(o) = self.open_parens.pop() {
                    self.parens.push((o, k));
                }
            }
            b'[' => self.open_squares.push(k),
            b']' => {
                if let Some(o) = self.open_squares.pop() {
                    self.squares.push((k, o));
                }
            }
            b';' => {
                let from = self.uses.len() - self.unended;
                self.uses[from..].iter_mut().for_each(|u| u.1 = Some(k));
                self.unended = 0;
                self.abandon(k);
            }
            _ => {}
        }
    }

    /// The class header that did not reach its `{` (a `;` or too far away) ends here.
    fn abandon(&mut self, k: usize) {
        if let Some(i) = self.pending.take() {
            let c = &mut self.classes[i];
            c.long_header = k > c.header.start + 512;
            c.header.end = k.min(c.header.start + 512);
        }
    }

    fn open(&mut self, k: usize) {
        let near = (self.pending).filter(|&i| k - self.classes[i].header.start <= 512);
        match near {
            Some(i) => {
                self.pending = None;
                self.classes[i].header.end = k;
                self.in_class += 1;
            }
            None => self.abandon(k),
        }
        self.stack.push((near, self.depth));
        self.depth = 0;
    }

    fn close(&mut self, k: usize) {
        if let Some((owner, depth)) = self.stack.pop() {
            self.depth = depth;
            if let Some(i) = owner {
                self.classes[i].body_end = Some(k);
                self.in_class -= 1;
            }
        }
    }

    /// The word at `k`; returns where it ends.
    fn word(&mut self, mask: &str, k: usize) -> usize {
        let b = mask.as_bytes();
        let e = ident_end(b, k);
        let w = &mask[k..e];
        let member = b[..k].ends_with(b"::") || b[..k].ends_with(b"->");
        let owner = self.stack.last().and_then(|t| t.0);
        match w {
            "use" if self.in_class == 0 && !member => {
                self.uses.push((k, None));
                self.unended += 1;
            }
            "class" | "enum" | "interface" | "trait" if !member => self.class_kw(mask, k, e),
            _ if w.starts_with('$') && !member && self.depth == 0 => {
                if let Some(i) = owner {
                    self.classes[i].props.push((k, e));
                }
            }
            _ => {}
        }
        self.after_new = w == "new";
        e
    }

    fn class_kw(&mut self, mask: &str, k: usize, e: usize) {
        self.abandon(k);
        let b = mask.as_bytes();
        let name = next_nonws(b, e)
            .map(|p| (p, ident_end(b, p)))
            .filter(|&(p, q)| q > p && !b[p].is_ascii_digit())
            .filter(|&(p, q)| !matches!(&mask[p..q], "extends" | "implements"))
            .filter(|_| !self.after_new);
        let (from, to) = name.unwrap_or((e, e));
        self.classes.push(Cls {
            kw: k,
            class: &mask[k..e] == "class" && name.is_some(),
            name: mask[from..to].into(),
            header: to..to,
            body_end: None,
            long_header: false,
            props: vec![],
        });
        self.pending = Some(self.classes.len() - 1);
    }
}

/// Where the arguments of a mapping come from: attribute or docblock text.
struct Src<'a> {
    mask: &'a str,
    text: &'a str,
    base: usize,
    sep: u8,
    pointer: &'static str,
}

pub(super) fn read(file: &str, text: &str, found: &mut Vec<Mention>, notes: &mut Notes) {
    if ![
        "Doctrine",
        "Illuminate",
        "Schema::",
        "$table",
        "$fillable",
        "$guarded",
        "$casts",
    ]
    .iter()
    .any(|k| text.contains(k))
    {
        return;
    }
    let mask = lang_php::mask(text);
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let scan = Scan::run(&mask);
    let cx = Cx {
        file,
        text,
        starts,
        uses: imports(&mask, &scan.uses),
        ns: lang_php::namespace(&mask),
        squares: scan.squares,
        parens: scan.parens,
        mask,
    };
    let infos = infos(&cx, &scan.classes);
    entities(&cx, &infos, found, notes);
    eloquent(&cx, &infos, found, notes);
    migrations(&cx, found, notes);
    unclosed(&cx, scan.unclosed, notes);
}

/// Top-level imports as alias to fully qualified name. Like `lang_php::uses`, but the `use`
/// words come from [`Scan`] (none inside a class body: trait uses) and a statement is at
/// most 8 KiB, so a file of many imports or stray `use` words stays linear.
fn imports(mask: &str, uses: &[(usize, Option<usize>)]) -> BTreeMap<String, String> {
    let (b, mut out) = (mask.as_bytes(), BTreeMap::new());
    for &(k, end) in uses {
        let lead = next_nonws(b, k + 3).filter(|&p| p > k + 3 && (is_id(b[p]) || b[p] == b'\\'));
        let end = end.map(|e| e - k).filter(|&e| e < 8192);
        let (Some(_), Some(end)) = (lead, end) else {
            continue;
        };
        let text = mask[k + 3..k + end].trim();
        if text.starts_with("function ") || text.starts_with("const ") {
            continue;
        }
        let (base, items) = match (text.find('{'), text.rfind('}')) {
            (Some(o), Some(z)) if o < z => (&text[..o], &text[o + 1..z]),
            _ => ("", text),
        };
        for item in items.split(',').map(str::trim).filter(|i| !i.is_empty()) {
            let (path, alias) = match item.split_once(" as ") {
                Some((p, a)) => (p.trim(), a.trim()),
                None => (item, item.rsplit('\\').next().unwrap_or(item)),
            };
            let full = format!("{base}{path}");
            out.insert(alias.into(), full.trim_start_matches('\\').into());
        }
    }
    out
}

/// Every `class` declaration with the mappings written directly above it.
fn infos<'a>(cx: &Cx, classes: &'a [Cls]) -> Vec<Info<'a>> {
    let b = cx.mask.as_bytes();
    let mut out = vec![];
    for cls in classes.iter().filter(|c| c.class) {
        let (mut start, mut is_abstract) = (cls.kw, false);
        for _ in 0..4 {
            let w = prev_word(&cx.mask, start);
            if !matches!(w, "final" | "abstract" | "readonly") {
                break;
            }
            is_abstract |= w == "abstract";
            start = at(&cx.mask, w);
        }
        let mut claims = vec![];
        let (groups, doc) = preceding(cx, start);
        groups
            .into_iter()
            .for_each(|g| attribute_claims(cx, g, &mut claims));
        doc.into_iter().for_each(|d| doc_claims(cx, d, &mut claims));
        // `extends X` of the class header.
        let header = String::from_utf8_lossy(&b[cls.header.clone()]);
        let mut words = header.split_whitespace();
        let parent = (words.find(|w| *w == "extends"))
            .and_then(|_| words.next())
            .map(|w| w.trim_end_matches(',').to_owned());
        out.push(Info {
            kw: cls.kw,
            name: cls.name.clone(),
            cls,
            is_abstract,
            parent,
            claims,
        });
    }
    out
}

/// The attribute groups (`#[..]`) and the docblock directly above the class at `start`.
/// Each hop goes back over one token, so the walk is as long as what it reads.
fn preceding(cx: &Cx, mut pos: usize) -> (Vec<Range<usize>>, Option<Range<usize>>) {
    let b = cx.mask.as_bytes();
    let (mut groups, mut doc) = (vec![], None);
    while let Some(p) = prev_nonws(b, pos) {
        let gap = &cx.text[p + 1..pos];
        if doc.is_none()
            && let Some(s) = gap.rfind("/**")
            && let Some(e) = gap[s..].find("*/")
        {
            doc = Some(p + 1 + s..p + 1 + s + e + 2);
        }
        let open = (b[p] == b']')
            .then(|| {
                cx.squares
                    .binary_search_by_key(&p, |s| s.0)
                    .ok()
                    .map(|i| cx.squares[i].1)
            })
            .flatten();
        match open.filter(|&o| o > 0 && b[o - 1] == b'#') {
            Some(o) => {
                groups.push(o - 1..p + 1);
                pos = o - 1;
            }
            None => break,
        }
    }
    (groups, doc)
}

fn claim(fqn: &str, decl: impl FnOnce() -> Decl, single: impl FnOnce() -> bool) -> Option<Claim> {
    match fqn {
        ENTITY => Some(Claim::Entity),
        INHERIT => Some(Claim::Inherit(single())),
        TABLE => Some(Claim::Table(decl())),
        _ => None,
    }
}

fn attribute_claims(cx: &Cx, group: Range<usize>, out: &mut Vec<Claim>) {
    // The mask ends with the group, so an argument list that never closes ends there too.
    let mask = &cx.mask[..group.end];
    let Some((items, _)) = lang_php::args(mask, group.start + 1) else {
        return;
    };
    let b = cx.mask.as_bytes();
    let src = Src {
        mask,
        text: cx.text,
        base: 0,
        sep: b':',
        pointer: "#[Table]",
    };
    for r in items {
        let end = path_end(b, r.start);
        let open = next_nonws(b, end).filter(|&p| p < r.end && b[p] == b'(');
        let fqn = cx.qualify(&cx.mask[r.start..end]);
        let (d, one) = (
            || decl(cx, &src, open, r.start),
            || single_table(&src, open),
        );
        out.extend(claim(&fqn, d, one));
    }
}

fn path_end(b: &[u8], from: usize) -> usize {
    b[from..]
        .iter()
        .position(|&c| !(is_id(c) || c == b'\\'))
        .map_or(b.len(), |p| from + p)
}

/// The annotations of a docblock: `@ORM\Entity`, `@ORM\Table(name="x")`.
fn doc_claims(cx: &Cx, doc: Range<usize>, out: &mut Vec<Claim>) {
    // Line-leading `*` blanked (same length) so a wrapped argument list stays one list.
    let mut clean = String::with_capacity(doc.len());
    for l in cx.text[doc.clone()].split_inclusive('\n') {
        let t = l.trim_start();
        match t.strip_prefix('*').filter(|r| !r.starts_with('/')) {
            Some(rest) => {
                clean.push_str(&l[..l.len() - t.len()]);
                clean.push(' ');
                clean.push_str(rest);
            }
            None => clean.push_str(l),
        }
    }
    let b = clean.as_bytes();
    for (i, _) in clean.match_indices('@') {
        if i > 0 && is_id(b[i - 1]) {
            continue;
        }
        let end = path_end(b, i + 1);
        let fqn = cx.qualify(&clean[i + 1..end]);
        let paren = (b.get(end) == Some(&b'(')).then_some(end);
        if ![ENTITY, TABLE, INHERIT].contains(&fqn.as_str()) {
            continue;
        }
        let snippet = match paren {
            Some(p) => {
                let mut stop = clean.len().min(p + ANNOTATION_CAP);
                while !clean.is_char_boundary(stop) {
                    stop -= 1;
                }
                &clean[p..stop]
            }
            None => "",
        };
        let mask = lang_php::mask(snippet);
        let src = Src {
            mask: &mask,
            text: snippet,
            base: doc.start + end,
            sep: b'=',
            pointer: "@Table",
        };
        let open = paren.map(|_| 0);
        let (d, one) = (
            || decl(cx, &src, open, doc.start + i),
            || single_table(&src, open),
        );
        out.extend(claim(&fqn, d, one));
    }
}

/// Whether an `InheritanceType` mapping is the literal `SINGLE_TABLE`; any other value (also
/// a constant or an unknown one) is treated like `JOINED`: its children need their own name.
fn single_table(src: &Src, open: Option<usize>) -> bool {
    let first = open
        .and_then(|o| lang_php::args(src.mask, o))
        .and_then(|(items, _)| items.into_iter().next());
    first
        .and_then(|r| lang_php::literal(&src.text[r]))
        .is_some_and(|v| v == "SINGLE_TABLE")
}

/// The `name` and `schema` of a `Table` mapping whose argument list opens at `open`.
fn decl(cx: &Cx, src: &Src, open: Option<usize>, at: usize) -> Decl {
    let name = open.and_then(|o| named(src.mask, o, "name", src.sep));
    let line = cx.line(name.as_ref().map_or(at, |n| src.base + n.0));
    Decl {
        name: name.map(|(_, r)| lang_php::literal(&src.text[r]).and_then(|v| table(&v))),
        schema: open.and_then(|o| schema_at(src.mask, src.text, o, false)),
        line,
        pointer: src.pointer,
    }
}

/// Offset of the key and range of the value of the argument `key` (`key: v` or `key = v`)
/// in the list opened at `open`.
fn named(mask: &str, open: usize, key: &str, sep: u8) -> Option<(usize, Range<usize>)> {
    let b = mask.as_bytes();
    let (items, _) = lang_php::args(mask, open)?;
    items.into_iter().find_map(|r| {
        let end = ident_end(b, r.start);
        let p = next_nonws(b, end).filter(|&p| p < r.end)?;
        let single = !matches!(b.get(p + 1), Some(b':' | b'=' | b'>'));
        (&mask[r.start..end] == key && b[p] == sep && single)
            .then(|| (r.start, lang_php::trim(mask, p + 1..r.end)))
    })
}

fn entities(cx: &Cx, infos: &[Info], found: &mut Vec<Mention>, notes: &mut Notes) {
    let roots: BTreeSet<&str> = (infos.iter())
        .filter(|i| i.claims.iter().any(|c| matches!(c, Claim::Inherit(true))))
        .map(|i| i.name.as_str())
        .collect();
    for i in infos
        .iter()
        .filter(|i| i.claims.iter().any(|c| matches!(c, Claim::Entity)))
    {
        let name = &i.name;
        if i.cls.body_end.is_none() {
            let msg = window::not_closed(&format!("Doctrine entity {name}"), i.cls.long_header);
            cx.note(notes, i.kw, msg);
            continue;
        }
        let decl = i.claims.iter().find_map(|c| match c {
            Claim::Table(d) => Some(d),
            _ => None,
        });
        let child = i.parent.as_deref().is_some_and(|p| roots.contains(p));
        match decl {
            Some(Decl {
                name: Some(n),
                schema,
                line,
                pointer,
            }) => found.push(Mention {
                name: n.clone(),
                schema: schema.clone(),
                line: *line,
                pointer,
                description: "Doctrine mapping names the table.",
            }),
            None if child => {}
            _ => {
                let msg = format!(
                    "Doctrine entity {name} has no table name in its mapping; the naming strategy (or single-table inheritance) is project configuration, so the table is not read."
                );
                cx.note(notes, i.kw, msg);
            }
        }
    }
}

enum Base {
    Model,
    Local,
    Other,
}

fn eloquent(cx: &Cx, infos: &[Info], found: &mut Vec<Mention>, notes: &mut Notes) {
    let ns = |n: &str| match cx.ns.is_empty() {
        true => n.to_owned(),
        false => format!("{}\\{n}", cx.ns),
    };
    let by_fq: BTreeMap<String, &Info> = infos.iter().map(|i| (ns(&i.name), i)).collect();
    for i in infos {
        let (base, inherits) = lineage(cx, &by_fq, i);
        let name = &i.name;
        let c = i.cls;
        if c.body_end.is_none() {
            if matches!(base, Base::Model) {
                let msg = window::not_closed(&format!("Eloquent model {name}"), c.long_header);
                cx.note(notes, i.kw, msg);
            }
            continue;
        }
        match (base, prop(cx, c, "$table")) {
            (Base::Model, Some((k, Some(r)))) => found.push(Mention {
                name: lang_php::literal(&cx.text[r]).and_then(|v| table(&v)),
                line: cx.line(k),
                pointer: "$table",
                description: "Eloquent model property names the table.",
                schema: None,
            }),
            (Base::Model, _) if i.is_abstract || inherits => {}
            (Base::Model, _) => cx.note(notes, i.kw, format!(
                "Eloquent model {name} has no $table; Laravel derives the name by pluralising the class name, which is not read, so the table is not read.")),
            (Base::Local, _) if mapped_in_app(cx, c) => cx.note(notes, i.kw, format!(
                "Class {name} looks like an Eloquent model but extends a class of this project from another file; its table is not read.")),
            _ => {}
        }
    }
}

/// The model class (or a class of this project's namespace, or other) a class derives
/// from, and whether an ancestor in this file declares `$table`.
fn lineage(cx: &Cx, by_fq: &BTreeMap<String, &Info>, i: &Info) -> (Base, bool) {
    let (mut cur, mut inherits) = (i, false);
    for _ in 0..32 {
        let Some(p) = &cur.parent else {
            break;
        };
        let fq = cx.qualify(p);
        if MODELS.contains(&fq.as_str()) {
            return (Base::Model, inherits);
        }
        let Some(next) = by_fq.get(&fq) else {
            let root = |s: &str| s.split('\\').next().unwrap_or("").to_owned();
            let local = match cx.ns.is_empty() {
                true => !fq.contains('\\'),
                false => root(&fq) == root(&cx.ns),
            };
            return (if local { Base::Local } else { Base::Other }, inherits);
        };
        cur = next;
        inherits |= prop(cx, cur.cls, "$table").is_some();
    }
    (Base::Other, inherits)
}

/// A class under `app/` that declares a model-only property.
fn mapped_in_app(cx: &Cx, c: &Cls) -> bool {
    let under_app = cx.file.starts_with("app/") || cx.file.contains("/app/");
    under_app
        && ["$table", "$fillable", "$guarded", "$casts"]
            .iter()
            .any(|n| prop(cx, c, n).is_some())
}

/// The class property `name` (at the class level, not in a method): offset, and the range
/// of its default value (at most 4 KiB; a longer one is not a table name).
fn prop(cx: &Cx, c: &Cls, name: &str) -> Option<(usize, Option<Range<usize>>)> {
    let b = cx.mask.as_bytes();
    let &(k, e) = c.props.iter().find(|&&(k, e)| &cx.mask[k..e] == name)?;
    let p = next_nonws(b, e)?;
    match b[p] {
        b'=' if b.get(p + 1) != Some(&b'=') => {
            let mut lim = (p + 4096).min(b.len());
            while !cx.mask.is_char_boundary(lim) {
                lim -= 1;
            }
            Some((
                k,
                Some(p + 1..lang_php::statement_end(&cx.mask[..lim], p + 1)),
            ))
        }
        b';' => Some((k, None)),
        _ => None,
    }
}

/// `Schema::create('x', ..)`, `table`, `drop`, `dropIfExists`, `rename('a', 'b')`, also after
/// `Schema::connection('c')->`. Evidence is the facade import (any alias) or `\Schema::`.
fn migrations(cx: &Cx, found: &mut Vec<Mention>, notes: &mut Notes) {
    let b = cx.mask.as_bytes();
    let mut names: BTreeSet<&str> = (cx.uses.iter())
        .filter(|(_, v)| *v == FACADE)
        .map(|(k, _)| k.as_str())
        .collect();
    names.insert("Schema");
    let full = format!("\\{}", &FACADE[..FACADE.len() - 6]);
    for name in names {
        for k in lang_php::words(&cx.mask, 0..b.len(), name) {
            // Look back no further than the longest prefix that can name the facade.
            let run = (b[..k].iter().rev())
                .take(full.len() + 1)
                .take_while(|&&c| is_id(c) || c == b'\\')
                .count();
            let facade = match &cx.mask[k - run..k] {
                _ if run > full.len() => false,
                "" => cx.uses.get(name).is_some_and(|v| v == FACADE),
                "\\" => name == "Schema",
                p => p == full,
            };
            let sep =
                next_nonws(b, k + name.len()).filter(|&p| facade && b[p..].starts_with(b"::"));
            match sep.and_then(|p| migration_call(cx, p + 2)) {
                Some(Ok(call)) => {
                    found.extend(call.tables.into_iter().map(|(name, at)| Mention {
                        name,
                        schema: None,
                        line: cx.line(at),
                        pointer: call.pointer,
                        description: "Laravel migration names the table.",
                    }));
                    if let Some((at, msg)) = call.cut {
                        cx.note(notes, at, msg);
                    }
                }
                Some(Err(at)) => {
                    let msg = "Schema call is not closed; the tables it names are not read.";
                    cx.note(notes, at, msg.into());
                    return;
                }
                None => {}
            }
        }
    }
}

/// The tables a `Schema` method call names: each name (`None` when the argument is not a
/// literal) with the offset of its argument.
struct Call {
    pointer: &'static str,
    tables: Vec<(Option<String>, usize)>,
    /// The argument the 512-byte window cut: offset and diagnostic.
    cut: Option<(usize, String)>,
}

/// The call at `from` (after `Schema::`); `Err(offset)` when its argument list does not close.
fn migration_call(cx: &Cx, from: usize) -> Option<Result<Call, usize>> {
    let b = cx.mask.as_bytes();
    let head = |from: usize| {
        let s = next_nonws(b, from)?;
        let e = ident_end(b, s);
        Some((s, e, next_nonws(b, e).filter(|&o| b[o] == b'(')?))
    };
    let (mut s, mut e, mut open) = head(from)?;
    let close_of =
        |o: usize| (cx.parens.binary_search_by_key(&o, |p| p.0).ok()).map(|i| cx.parens[i].1);
    if &cx.mask[s..e] == "connection" {
        let Some(close) = close_of(open) else {
            return Some(Err(s));
        };
        let arrow = next_nonws(b, close + 1).filter(|&a| b[a..].starts_with(b"->"))?;
        (s, e, open) = head(arrow + 2)?;
    }
    let (pointer, count) = match &cx.mask[s..e] {
        "create" => ("Schema::create", 1),
        "table" => ("Schema::table", 1),
        "drop" => ("Schema::drop", 1),
        "dropIfExists" => ("Schema::dropIfExists", 1),
        "rename" => ("Schema::rename", 2),
        _ => return None,
    };
    if close_of(open).is_none() {
        return Some(Err(s));
    }
    let (items, cut) = window::head_args(&cx.mask, open, count);
    let kept = items.len() - usize::from(cut.is_some());
    let cut = cut.map(|(at, why)| {
        (
            at,
            format!("{pointer} argument {why}; the table it names is not read."),
        )
    });
    let tables = (0..count.min(if cut.is_some() { kept } else { count }))
        .map(|i| {
            let r = items.get(i);
            let name = r.and_then(|r| lang_php::literal(&cx.text[r.clone()]));
            (name.and_then(|v| table(&v)), r.map_or(open, |r| r.start))
        })
        .collect();
    Some(Ok(Call {
        pointer,
        tables,
        cut,
    }))
}

/// An attribute or docblock of a file with Doctrine mappings that never closes: the class
/// below it is hidden from the reader.
fn unclosed(cx: &Cx, attribute: Option<usize>, notes: &mut Notes) {
    if !(cx.uses.values()).any(|v| v.starts_with("Doctrine\\ORM\\Mapping")) {
        return;
    }
    if let Some(p) = attribute {
        let msg = "Attribute is not closed; the class below it is not read.";
        cx.note(notes, p, msg.into());
    }
    let open = cx.text.rfind("/*");
    let tail = open.map(|o| &cx.text[o..]).unwrap_or("");
    if open > cx.text.rfind("*/") && (tail.contains("Entity") || tail.contains("Table")) {
        let msg = "Docblock is not closed; the class below it is not read.";
        cx.note(notes, open.unwrap_or(0), msg.into());
    }
}
