//! Views, indexes, procedures, functions and triggers a `.sql` statement creates. The head
//! (`CREATE [OR REPLACE | OR ALTER] .. kind name`) is read from tokens, so a body sqlparser
//! cannot read (T-SQL `BEGIN .. END`, PL/SQL, MySQL `DELIMITER`) keeps the object.
use sqlparser::ast::{
    Expr, FunctionArg, FunctionArgExpr, ObjectName, Query, Statement, TableFactor, Visit, Visitor,
};
use sqlparser::dialect::Dialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, TokenWithSpan};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use svelo_core::{DbObject, DbObjectKind, ServiceEvidence};

/// Tokens of the head that may stand between `CREATE` and the kind word; the window keeps
/// `CREATE PACKAGE BODY .. FUNCTION` (and any other lookalike) from matching.
const MODIFIERS: [&str; 15] = [
    "or",
    "replace",
    "alter",
    "materialized",
    "unique",
    "clustered",
    "nonclustered",
    "temp",
    "temporary",
    "recursive",
    "editionable",
    "noneditionable",
    "definer",
    "algorithm",
    "sql",
];
/// Words after the kind or the name that are no part of either.
const SKIP: [&str; 5] = ["if", "not", "exists", "concurrently", "only"];
/// Tokens searched for `ON <table>` after the name of an index or trigger.
const ON_WINDOW: usize = 40;

/// One object found in a file; `tables` as in `DbObject`.
pub(super) struct Found {
    pub kind: DbObjectKind,
    pub schema: Option<String>,
    pub name: String,
    pub tables: Vec<String>,
    pub line: u32,
    pub pointer: &'static str,
    /// A view whose query sqlparser did not read: its source tables are unknown.
    pub unread: bool,
}

fn is(t: &Token, word: &str) -> bool {
    matches!(t, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(word))
}

fn any(t: &Token, words: &[&str]) -> bool {
    words.iter().any(|w| is(t, w))
}

/// Tokens before the statement proper: whitespace, the `/` or `//` that ends a PL/SQL or
/// MySQL body, and a `DELIMITER x` line.
pub(super) fn lead(stmt: &[TokenWithSpan]) -> usize {
    let mut i = 0;
    while let Some(t) = stmt.get(i) {
        i += 1;
        match &t.token {
            Token::Whitespace(_) | Token::Div => {}
            tok if is(tok, "delimiter") => {
                while stmt
                    .get(i)
                    .is_some_and(|n| n.span.start.line == t.span.start.line)
                {
                    i += 1;
                }
            }
            _ => return i - 1,
        }
    }
    i
}

/// The object a `CREATE` statement makes: `None` when it makes none of the five kinds,
/// `Err` (a diagnostic message) when the head names the kind but not the object.
pub(super) fn read(
    stmt: &[TokenWithSpan],
    line: u32,
    parsing: &dyn Dialect,
) -> Option<Result<Found, String>> {
    let toks: Vec<&Token> = stmt
        .iter()
        .map(|t| &t.token)
        .filter(|t| !matches!(t, Token::Whitespace(_)))
        .collect();
    let (kind, pointer, at, unknown) = kind(&toks)?;
    if let Some(word) = unknown {
        return Some(Err(format!(
            "line {line}: {pointer} head has the word `{word}` the reader does not know; the object is not listed."
        )));
    }
    let name = (|| {
        let mut i = at + 1;
        while toks.get(i).is_some_and(|t| any(t, &SKIP)) {
            i += 1;
        }
        // An unnamed index (`CREATE INDEX ON t`) has no name to list.
        let (parts, _) = name(&toks, i).filter(|_| !toks.get(i).is_some_and(|t| is(t, "on")))?;
        Some(parts)
    })();
    let Some(mut parts) = name else {
        return Some(Err(format!(
            "line {line}: {pointer} without a readable name; the object is not listed."
        )));
    };
    let name = parts.pop()?;
    let mut unread = false;
    let tables = match kind {
        DbObjectKind::View => view_sources(stmt, toks.len(), parsing).unwrap_or_else(|| {
            unread = true;
            Vec::new()
        }),
        DbObjectKind::Index | DbObjectKind::Trigger => on_table(&toks).into_iter().collect(),
        _ => Vec::new(),
    };
    Some(Ok(Found {
        kind,
        schema: parts.pop(),
        name,
        tables,
        line,
        pointer,
        unread,
    }))
}

const KIND_WORDS: [&str; 6] = ["view", "index", "procedure", "proc", "function", "trigger"];
/// Head words the reader does not read; only these get a diagnostic (`ALGORITHM` and `SQL`
/// are modifiers). Any other word leaves the statement silent, as no object of ours.
const UNREAD_WORDS: [&str; 13] = [
    "fulltext",
    "spatial",
    "bitmap",
    "xml",
    "columnstore",
    "force",
    "noforce",
    "editioning",
    "secure",
    "security",
    "constraint",
    "event",
    "aggregate",
];

/// The kind word of the head and its index, plus the first word of the head the reader does
/// not know (`FORCE VIEW`, `FULLTEXT INDEX`); `None` for a statement that is no object.
fn kind(toks: &[&Token]) -> Option<(DbObjectKind, &'static str, usize, Option<String>)> {
    let mut unknown = None;
    if !toks.first().is_some_and(|t| is(t, "create")) {
        return None;
    }
    for (i, t) in toks.iter().enumerate().skip(1).take(14) {
        let found = [
            ("view", DbObjectKind::View, "CREATE VIEW"),
            ("index", DbObjectKind::Index, "CREATE INDEX"),
            ("procedure", DbObjectKind::Procedure, "CREATE PROCEDURE"),
            ("proc", DbObjectKind::Procedure, "CREATE PROCEDURE"),
            ("function", DbObjectKind::Function, "CREATE FUNCTION"),
            ("trigger", DbObjectKind::Trigger, "CREATE TRIGGER"),
        ]
        .into_iter()
        .find(|(w, ..)| is(t, w));
        if let Some((_, kind, pointer)) = found {
            return Some((kind, pointer, i, unknown));
        }
        // `DEFINER = user@host`, `ALGORITHM = MERGE`: words after `=` or `@` belong to it.
        let after = matches!(toks[i - 1], Token::Eq | Token::AtSign);
        if !(any(t, &MODIFIERS) || after || matches!(t, Token::Eq | Token::AtSign)) {
            // One unread word is a diagnostic when the kind (or a modifier) follows it at once.
            let Token::Word(w) = t else { return None };
            let next = toks.get(i + 1)?;
            let follows = any(next, &MODIFIERS) || any(next, &KIND_WORDS);
            if unknown.is_some() || !follows || !any(t, &UNREAD_WORDS) {
                return None;
            }
            unknown = Some(w.value.to_uppercase());
        }
    }
    None
}

/// Lowercase name parts (`schema.name`) from `i`, and the index after them.
fn name(toks: &[&Token], mut i: usize) -> Option<(Vec<String>, usize)> {
    let mut parts = Vec::new();
    loop {
        match toks.get(i) {
            Some(Token::Word(w)) => parts.push(w.value.to_lowercase()),
            _ => return None,
        }
        i += 1;
        if !matches!(toks.get(i), Some(Token::Period)) {
            return Some((parts, i));
        }
        i += 1;
    }
}

/// The table after the first `ON` of an index or trigger head.
fn on_table(toks: &[&Token]) -> Option<String> {
    let on = toks.iter().take(ON_WINDOW).position(|t| is(t, "on"))?;
    let mut i = on + 1;
    while toks.get(i).is_some_and(|t| any(t, &SKIP)) {
        i += 1;
    }
    // `ON DATABASE` / `ON ALL SERVER` triggers belong to no table.
    if toks.get(i).is_some_and(|t| any(t, &["database", "all"])) {
        return None;
    }
    name(toks, i)?.0.pop()
}

/// Nesting the visit follows: expressions chained deeper (`1+1+..`) or more set operations
/// than this would overflow the stack, so the view's query counts as not read.
const MAX_EXPR_DEPTH: usize = 200;
const MAX_SET_OPS: usize = 500;
/// A view statement with more tokens is not parsed: this bounds the nesting depth of any
/// parsed view AST to about 10 000, which dropping survives on a 2 MB stack.
pub(super) const MAX_VIEW_TOKENS: usize = 20_000;
/// T-SQL table hints; `FROM t (NOLOCK)` names a table, any other arguments a table function.
const HINTS: [&str; 14] = [
    "nolock",
    "readuncommitted",
    "holdlock",
    "updlock",
    "rowlock",
    "tablock",
    "tablockx",
    "paglock",
    "nowait",
    "readpast",
    "serializable",
    "repeatableread",
    "readcommitted",
    "xlock",
];

/// Source tables of a view, from every relation of its query (subqueries in expressions
/// and joins included, CTE references and table functions left out); `None` when
/// sqlparser does not read the query or it nests too deep.
fn view_sources(
    stmt: &[TokenWithSpan],
    tokens: usize,
    parsing: &dyn Dialect,
) -> Option<Vec<String>> {
    let set_ops = stmt
        .iter()
        .filter(|t| any(&t.token, &["union", "except", "intersect", "minus"]))
        .count();
    if tokens > MAX_VIEW_TOKENS || set_ops > MAX_SET_OPS {
        return None;
    }
    let parsed = Parser::new(parsing)
        .with_tokens_with_locations(stmt.to_vec())
        .parse_statements()
        .ok()?;
    let [Statement::CreateView(v)] = &parsed[..] else {
        return None;
    };
    let tables: BTreeSet<String> = relations(&*v.query)?.into_iter().map(|(_, t)| t).collect();
    Some(tables.into_iter().collect())
}

/// Every table a parsed statement or query reads, with schema (CTE references and table
/// functions left out); `None` when it nests deeper than the visit can follow.
pub(super) fn relations(node: &impl Visit) -> Option<BTreeSet<(Option<String>, String)>> {
    let mut walk = Walk::default();
    node.visit(&mut walk).is_continue().then_some(())?;
    Some(walk.tables)
}

/// The CTEs of one `WITH`: names, the bodies (by address) and how many are visible now.
struct Frame {
    names: Vec<String>,
    bodies: Vec<usize>,
    recursive: bool,
    visible: usize,
}

#[derive(Default)]
struct Walk {
    frames: Vec<Frame>,
    tables: BTreeSet<(Option<String>, String)>,
    depth: usize,
}

fn address(q: &Query) -> usize {
    q as *const Query as usize
}

impl Visitor for Walk {
    type Break = ();

    /// A body sees the CTEs before it (and itself with `RECURSIVE`); the main query all.
    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        if let Some((f, i)) = self.frames.last_mut().and_then(|f| {
            let i = f.bodies.iter().position(|b| *b == address(q))?;
            Some((f, i))
        }) {
            f.visible = i + usize::from(f.recursive);
        }
        if let Some(w) = &q.with {
            let names: Vec<String> = w
                .cte_tables
                .iter()
                .map(|c| c.alias.name.value.to_lowercase())
                .collect();
            self.frames.push(Frame {
                visible: names.len(),
                names,
                bodies: w.cte_tables.iter().map(|c| address(&c.query)).collect(),
                recursive: w.recursive,
            });
        }
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        if q.with.is_some() {
            self.frames.pop();
        }
        if let Some(f) = self
            .frames
            .last_mut()
            .filter(|f| f.bodies.contains(&address(q)))
        {
            f.visible = f.names.len();
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, f: &TableFactor) -> ControlFlow<()> {
        if let TableFactor::Table { name, args, .. } = f
            && args
                .as_ref()
                .is_none_or(|a| !a.args.is_empty() && a.args.iter().all(hint))
        {
            self.relation(name);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, _: &Expr) -> ControlFlow<()> {
        self.depth += 1;
        if self.depth > MAX_EXPR_DEPTH {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, _: &Expr) -> ControlFlow<()> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }
}

/// A bare identifier from the T-SQL table hint list.
fn hint(a: &FunctionArg) -> bool {
    let FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Identifier(i))) = a else {
        return false;
    };
    i.quote_style.is_none() && HINTS.iter().any(|h| i.value.eq_ignore_ascii_case(h))
}

impl Walk {
    fn relation(&mut self, name: &ObjectName) {
        let Some(last) = name.0.last().and_then(|p| p.as_ident()) else {
            return;
        };
        let last = last.value.to_lowercase();
        let cte = name.0.len() == 1
            && self
                .frames
                .iter()
                .any(|f| f.names[..f.visible].contains(&last));
        if !cte {
            let schema = name
                .0
                .len()
                .checked_sub(2)
                .and_then(|i| name.0[i].as_ident())
                .map(|i| i.value.to_lowercase());
            self.tables.insert((schema, last));
        }
    }
}

/// The objects of one service, merged by kind, schema and name as each file is read: the same
/// object in many files keeps its evidence and tables, not one `Found` per file.
#[derive(Default)]
pub(super) struct Merged(BTreeMap<Key, (Vec<ServiceEvidence>, BTreeSet<String>)>);

type Key = (DbObjectKind, Option<String>, String);

impl Merged {
    pub(super) fn add(&mut self, file: &str, f: Found) {
        let (evidence, tables) = self.0.entry((f.kind, f.schema, f.name)).or_default();
        tables.extend(f.tables);
        evidence.push(ServiceEvidence {
            file: file.to_owned(),
            pointer: f.pointer.into(),
            line: Some(f.line),
            description: "SQL statement creates the object.".into(),
        });
    }

    pub(super) fn into_objects(self, service: &str) -> Vec<DbObject> {
        self.0
            .into_iter()
            .map(|((kind, schema, name), (evidence, tables))| DbObject {
                service: service.to_owned(),
                kind,
                schema,
                name,
                tables: tables.into_iter().collect(),
                evidence,
            })
            .collect()
    }
}
