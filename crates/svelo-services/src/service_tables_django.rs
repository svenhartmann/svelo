//! Table reader for Django models (ticket 12): `class X(models.Model)` names a table,
//! `Meta.db_table` or `<app>_<lowercase class>`; names only, no columns (spec E12).
//! Ownership needs the Django ORM import in the same file; a base class from another
//! file cannot be followed and yields a diagnostic.
use super::sql_ddl::{Mention, Note, table};
use std::collections::HashMap;
use svelo_flow_common::lang_python::{self, Stmt, assignment, call_args, string_value};
use svelo_flow_common::lang_text::matching;

const TABLE: &str = "Django model table.";
const UNMANAGED: &str =
    "Django model with managed = False; the table exists but Django does not create it.";
const M2M: &str = "Django many-to-many table named by db_table.";

/// How this file names the Django ORM: module expressions (`models`, `m`), and bare
/// names bound to `Model` / `ManyToManyField`.
#[derive(Default)]
struct Orm {
    mods: Vec<String>,
    model: Vec<String>,
    m2m: Vec<String>,
    /// Bare names bound to a field class of `django.db.models`.
    fields: Vec<String>,
    evidence: bool,
}

impl Orm {
    fn of(masked: &str) -> Orm {
        let mut orm = Orm::default();
        for im in lang_python::imports(masked) {
            // GeoDjango re-exports the ORM: `django.contrib.gis.db` reads like `django.db` (ticket 16).
            let module = match im
                .module
                .strip_prefix("django.contrib.gis.db")
                .filter(|r| r.is_empty() || r.starts_with('.'))
            {
                Some(rest) => format!("django.db{rest}"),
                None => im.module.clone(),
            };
            match (module.as_str(), im.name.as_deref()) {
                ("django.db", Some("models")) => orm.mods.push(im.local),
                ("django.db.models", Some(n)) => match n {
                    "Model" => orm.model.push(im.local),
                    _ if field_name(n) => {
                        if n == "ManyToManyField" {
                            orm.m2m.push(im.local.clone());
                        }
                        orm.fields.push(im.local);
                    }
                    _ => {}
                },
                ("django.db.models", None) => orm.mods.push(match im.local.as_str() {
                    "django" => im.module.clone(),
                    _ => im.local,
                }),
                _ => continue,
            }
            orm.evidence = true;
        }
        orm
    }

    fn is_model_base(&self, base: &str) -> bool {
        self.model.iter().any(|m| m == base)
            || base
                .strip_suffix(".Model")
                .is_some_and(|m| self.mods.iter().any(|x| x == m))
    }

    fn is_m2m(&self, callee: &str) -> bool {
        self.m2m.iter().any(|m| m == callee)
            || callee
                .strip_suffix(".ManyToManyField")
                .is_some_and(|m| self.mods.iter().any(|x| x == m))
    }

    /// `models.CharField(...)` or an imported `CharField(...)`: a field constructor.
    fn is_field(&self, callee: &str) -> bool {
        match callee.rsplit_once('.') {
            Some((m, f)) => field_name(f) && self.mods.iter().any(|x| x == m),
            None => self.fields.iter().any(|x| x == callee),
        }
    }
}

/// Field classes: `CharField`, `JSONField`, ... and the relations; not `Q`, `F`, `Manager`, `Index`.
fn field_name(n: &str) -> bool {
    n.ends_with("Field") || n == "ForeignKey"
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Plain,
    Model,
    /// Has a base class from another file.
    Unknown,
}

/// The `Meta` options that matter; each value with the offset of its statement.
#[derive(Clone, Default)]
struct Opts {
    db_table: Option<(Option<String>, usize)>,
    app_label: Option<(Option<String>, usize)>,
    is_abstract: bool,
    proxy: bool,
    unmanaged: bool,
    any: bool,
}

struct Class {
    name: String,
    at: usize,
    indent: usize,
    parent: Option<usize>,
    bases: Vec<String>,
    body_indent: Option<usize>,
    members: Vec<Stmt>,
    meta: Option<usize>,
    status: Status,
    opts: Opts,
}

struct Cx<'a> {
    file: &'a str,
    text: &'a str,
    masked: &'a str,
    /// Offset of the first byte of every line.
    starts: Vec<usize>,
    orm: Orm,
}

pub(super) fn read(
    file: &str,
    text: &str,
    found: &mut Vec<Mention>,
    notes: &mut Vec<(String, Note)>,
) {
    // Cheap exit for every `.py` file without Django.
    if !text.contains("django") {
        return;
    }
    let masked = lang_python::mask(text);
    let orm = Orm::of(&masked);
    if !orm.evidence {
        return;
    }
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let cx = Cx {
        file,
        text,
        masked: &masked,
        starts,
        orm,
    };
    let mut classes = classes(&masked, &lang_python::statements(&masked));
    let mut known: HashMap<String, usize> = HashMap::new();
    for i in 0..classes.len() {
        if classes[i].parent.is_some() {
            continue;
        }
        cx.settle(&mut classes, &known, i);
        match classes[i].status {
            Status::Model => cx.emit(&classes[i], found, notes),
            Status::Unknown => cx.unknown(&classes[i], notes),
            Status::Plain => {}
        }
        known.insert(classes[i].name.clone(), i);
    }
}

/// Every class of the file with its direct members, nested ones with their parent.
fn classes(masked: &str, stmts: &[Stmt]) -> Vec<Class> {
    let mut out: Vec<Class> = vec![];
    let mut stack: Vec<usize> = vec![];
    for s in stmts {
        while stack.last().is_some_and(|&t| out[t].indent >= s.indent) {
            stack.pop();
        }
        if let Some(&top) = stack.last() {
            let c = &mut out[top];
            if *c.body_indent.get_or_insert(s.indent) == s.indent {
                c.members.push(*s);
            }
        }
        let Some((name, bases, colon)) = header(masked, s) else {
            continue;
        };
        let parent = stack.last().copied();
        let mut c = Class {
            name,
            at: s.at,
            indent: s.indent,
            parent,
            bases,
            body_indent: None,
            members: vec![],
            meta: None,
            status: Status::Plain,
            opts: Opts::default(),
        };
        // `class Meta: abstract = True`
        let inline = masked[colon + 1..s.end].trim_start();
        if !inline.is_empty() {
            let at = s.end - inline.len();
            c.body_indent = Some(s.indent + 1);
            c.members.push(Stmt {
                at,
                end: s.end,
                indent: s.indent + 1,
            });
        }
        out.push(c);
        let me = out.len() - 1;
        if let Some(p) = parent.filter(|_| out[me].name == "Meta") {
            out[p].meta = Some(me);
        }
        stack.push(me);
    }
    out
}

/// (name, bases, offset of the colon) of a `class` statement.
fn header(masked: &str, s: &Stmt) -> Option<(String, Vec<String>, usize)> {
    let rest = masked[s.at..s.end].strip_prefix("class")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let n = rest
        .bytes()
        .take_while(|&c| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80)
        .count();
    if n == 0 {
        return None;
    }
    let mut p = s.end - rest.len() + n;
    let mut bases = vec![];
    let tail = masked[p..s.end].trim_start();
    if tail.starts_with('(') {
        let open = s.end - tail.len();
        let close = matching(masked.as_bytes(), open).filter(|&c| c < s.end)?;
        for (a, b) in lang_python::split_commas(masked, open + 1, close) {
            let base: String = masked[a..b].split_whitespace().collect();
            if !base.is_empty() && !base.contains('=') && !base.starts_with('*') {
                bases.push(base);
            }
        }
        p = close + 1;
    }
    let colon = p + (masked[p..s.end].len() - masked[p..s.end].trim_start().len());
    masked[colon..s.end]
        .starts_with(':')
        .then(|| (rest[..n].to_owned(), bases, colon))
}

impl Cx<'_> {
    fn line(&self, at: usize) -> u32 {
        self.starts.partition_point(|&s| s <= at) as u32
    }

    /// Status and effective `Meta` options of class `i`; the bases are earlier classes of the
    /// file (Python needs them defined first, so there is no cycle to follow).
    fn settle(&self, classes: &mut [Class], known: &HashMap<String, usize>, i: usize) {
        let (mut model, mut unknown, mut inherit) = (false, false, None);
        for b in &classes[i].bases {
            if self.orm.is_model_base(b) {
                model = true;
            } else if let Some(&j) = known.get(b) {
                match classes[j].status {
                    Status::Model => {
                        model = true;
                        if classes[j].opts.is_abstract && inherit.is_none() {
                            inherit = Some(classes[j].opts.clone());
                        }
                    }
                    Status::Unknown => unknown = true,
                    Status::Plain => {}
                }
            } else if b != "object" {
                unknown = true;
            }
        }
        let own = classes[i].meta.map(|m| self.options(&classes[m]));
        classes[i].status = match (model, unknown) {
            (true, _) => Status::Model,
            (false, true) => Status::Unknown,
            _ => Status::Plain,
        };
        // A child without its own `Meta` extends the one of an abstract base, which is no
        // longer abstract there; an own `Meta` replaces it (Django docs, Meta inheritance).
        classes[i].opts = own
            .or(inherit.map(|o| Opts {
                is_abstract: false,
                ..o
            }))
            .unwrap_or_default();
    }

    fn options(&self, meta: &Class) -> Opts {
        let mut o = Opts::default();
        for s in &meta.members {
            let Some(a) = assignment(self.text, self.masked, s) else {
                continue;
            };
            let flag = a.value == "True";
            match a.target {
                "db_table" => o.db_table = Some((string_value(a.value), s.at)),
                "app_label" => o.app_label = Some((string_value(a.value), s.at)),
                "abstract" => o.is_abstract = flag,
                "proxy" => o.proxy = flag,
                "managed" => o.unmanaged = a.value == "False",
                _ => continue,
            }
            o.any = true;
        }
        o
    }

    fn note(&self, notes: &mut Vec<(String, Note)>, at: usize, what: &str) {
        let message = format!("line {}: {what}", self.line(at));
        notes.push((self.file.to_owned(), Note { message, gap: true }));
    }

    /// A class with a base from another file: a diagnostic only when it also looks like a model.
    fn unknown(&self, c: &Class, notes: &mut Vec<(String, Note)>) {
        let field = c.members.iter().any(|s| {
            assignment(self.text, self.masked, s)
                .and_then(|a| callee(a.value))
                .is_some_and(|(f, _)| self.orm.is_field(f))
        });
        if c.opts.any || field {
            let what = "Django model base class is defined in another file; table not read.";
            self.note(notes, c.at, what);
        }
    }

    fn emit(&self, c: &Class, found: &mut Vec<Mention>, notes: &mut Vec<(String, Note)>) {
        self.many_to_many(c, found);
        let o = &c.opts;
        // Abstract: fields only. Proxy: the table of its parent.
        if o.is_abstract || o.proxy {
            return;
        }
        let (name, at, pointer) = match &o.db_table {
            Some((Some(v), at)) => match table(v) {
                Some(n) => (Some(n), *at, "Meta.db_table"),
                // A literal that is no plain table name: neither "not a literal" nor a guess.
                None => {
                    let what = "Django db_table is not a plain table name; table not read.";
                    self.note(notes, *at, what);
                    return;
                }
            },
            Some((None, at)) => (None, *at, "Meta.db_table"),
            None => match self.default_name(c, notes) {
                Some(n) => (n, c.at, "class"),
                None => return,
            },
        };
        found.push(Mention {
            name,
            schema: None,
            line: self.line(at),
            pointer,
            description: if o.unmanaged { UNMANAGED } else { TABLE },
        });
    }

    /// `Some(Some(name))` derived, `Some(None)` a non-literal part, `None` a note was given.
    fn default_name(&self, c: &Class, notes: &mut Vec<(String, Note)>) -> Option<Option<String>> {
        let app = match &c.opts.app_label {
            Some((Some(a), _)) => a.clone(),
            Some((None, _)) => return Some(None),
            None => match app_of_path(self.file) {
                Some(a) => a.to_owned(),
                None => {
                    let what = format!(
                        "Django app of model {} is not derivable from the path; set Meta.app_label. Table not read.",
                        c.name
                    );
                    self.note(notes, c.at, &what);
                    return None;
                }
            },
        };
        match table(&format!("{app}_{}", c.name)) {
            Some(n) => Some(Some(n)),
            None => {
                self.note(
                    notes,
                    c.at,
                    "Django default table name is not a plain name; table not read.",
                );
                None
            }
        }
    }

    /// `ManyToManyField(..., db_table="x")`; without it the name is Django's own (not read).
    fn many_to_many(&self, c: &Class, found: &mut Vec<Mention>) {
        for s in &c.members {
            let Some(a) = assignment(self.text, self.masked, s) else {
                continue;
            };
            let Some((_, open)) = callee(a.value).filter(|(f, _)| self.orm.is_m2m(f)) else {
                continue;
            };
            let Some((args, _)) = call_args(self.text, self.masked, a.value_at + open) else {
                continue;
            };
            if let Some(arg) = args.iter().find(|x| x.name == Some("db_table")) {
                found.push(Mention {
                    name: string_value(arg.value).as_deref().and_then(table),
                    schema: None,
                    line: self.line(arg.at),
                    pointer: "db_table",
                    description: M2M,
                });
            }
        }
    }
}

/// The called name and the offset of its `(`.
fn callee(value: &str) -> Option<(&str, usize)> {
    let open = value.find('(')?;
    Some((value[..open].trim(), open))
}

/// The app directory: `shop/models.py` and `shop/models/order.py` are app `shop`.
fn app_of_path(file: &str) -> Option<&str> {
    let parts: Vec<&str> = file.split(['/', '\\']).collect();
    let (name, dirs) = parts.split_last()?;
    // `<app>/models.py` (also inside a directory named models above it), else the
    // `models/` package, whose sub-packages and `models.py` belong to the app above it.
    let i = match dirs.last() {
        Some(d) if *name == "models.py" && *d != "models" => dirs.len(),
        _ => dirs.iter().rposition(|d| *d == "models")?,
    };
    i.checked_sub(1).map(|j| dirs[j]).filter(|d| !d.is_empty())
}
