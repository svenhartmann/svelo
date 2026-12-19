//! SQL string literals as table accesses (ADR 0012). A language reader decides which
//! literals sit in an SQL position (a known SQL API, or a constant used there) and hands
//! their text to [`Reader`]; the tables and modes come from the parsed statement.
//! Literals elsewhere become candidates that count only when they name a table the
//! project is known to have ([`finish`]). Nothing here looks at the shape of a sentence.
use super::access_pending::{LimitNotes, OVER_SLOT};
use super::objects::relations;
use super::sql_ddl::{Dialect, Note};
use sqlparser::ast::{
    Expr, FromTable, ObjectName, SetExpr, Statement, TableFactor, TableObject, TableWithJoins,
    UpdateTableFromKind,
};
use sqlparser::parser::Parser;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use svelo_core::{AccessMode, ServiceEvidence, ServiceTable, TableAccess};

/// A literal over this many bytes is not parsed: its token count (and so the depth of its
/// syntax tree) stays below what the visit and dropping the tree survive on a 2 MB stack.
pub(super) const MAX_LITERAL_BYTES: usize = 16 * 1024;
/// Diagnostics one file may add; the next one says that more were left out.
const MAX_NOTES: usize = 20;
/// Literals per file kept until the tables of all services are known: only those that
/// parsed fully as DML with a table count.
pub(super) const MAX_CANDIDATES: usize = 200;
/// Literals per file whose parse is attempted; junk (`"update"`) does not use up the
/// [`MAX_CANDIDATES`], but real SQL may follow it, so reaching this is always a diagnostic.
pub(super) const MAX_ATTEMPTS: usize = 2000;
const TOO_MANY: &str =
    "More SQL-like strings than can be checked in this file; later ones are not read.";
const BUILT: &str = "SQL string is built at run time; the tables it names are unknown.";
const NOT_READ: &str = "SQL string not read: it does not parse as one statement, or it is too large or nested; the tables it names are unknown.";
const OVER: &str = "line {line}: More SQL-like strings than the limit of 200 in this file; the {n} later ones are not checked.";
/// The parameter marker of an interpolation hole in `FromSql($"…")`; as a table it is no
/// table but a diagnostic; a valid identifier in every dialect, so the statement still parses.
pub(super) const HOLE: &str = "ag_hole_0";
pub(super) const INTERPOLATED: &str =
    "SQL table name is interpolated; the table it names is unknown.";

/// (schema, table, mode) of one statement.
pub(super) type Touch = (Option<String>, String, AccessMode);

/// A literal outside an SQL position that parsed: only its tables, never its text.
pub(super) struct Candidate {
    file: String,
    line: u32,
    touches: Vec<Touch>,
}

/// What reading one literal gave.
pub(super) enum Outcome {
    Tables(Vec<Touch>),
    NotRead,
    Built,
    Nothing,
}

/// The accesses of a service's files, and the candidates waiting for known tables.
#[derive(Default)]
pub(super) struct Accesses {
    pub(super) map: BTreeMap<Touch, Vec<ServiceEvidence>>,
    pub(super) candidates: Vec<Candidate>,
}

impl Accesses {
    /// Whether the file's SQL positions gave an access (candidates from any literal do not count).
    pub(crate) fn any(&self) -> bool {
        !self.map.is_empty()
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = (&Touch, &Vec<ServiceEvidence>)> {
        self.map.iter()
    }

    fn add(&mut self, file: &str, line: u32, touches: Vec<Touch>) {
        for touch in touches {
            let evidence = ServiceEvidence {
                file: file.to_owned(),
                pointer: "SqlLiteral".into(),
                line: Some(line),
                description: "SQL string literal names the table.".into(),
            };
            let list = self.map.entry(touch).or_default();
            if list.last() != Some(&evidence) {
                list.push(evidence);
            }
        }
    }
}

/// Reads the literals of one file into a service's accesses and diagnostics.
pub(super) struct Reader<'a> {
    file: &'a str,
    dialect: Dialect,
    found: &'a mut Accesses,
    limits: LimitNotes<'a>,
    /// Candidates kept for this file (at most [`MAX_CANDIDATES`]).
    kept: usize,
    /// Parse attempts of this file (at most [`MAX_ATTEMPTS`]).
    attempts: usize,
}

impl<'a> Reader<'a> {
    pub fn new(
        file: &'a str,
        dialect: Dialect,
        found: &'a mut Accesses,
        notes: &'a mut Vec<(String, Note)>,
    ) -> Self {
        Reader {
            file,
            dialect,
            found,
            limits: LimitNotes::new(file, notes, MAX_NOTES),
            kept: 0,
            attempts: 0,
        }
    }

    pub(super) fn note(&mut self, line: u32, message: &str) {
        self.limits.note(line, message);
    }

    /// Parses `sql`; the statement kinds and tables come from the syntax tree.
    pub fn outcome(&self, sql: &str) -> Outcome {
        if sql.len() > MAX_LITERAL_BYTES {
            return Outcome::NotRead;
        }
        let parsing = self.dialect.parsing();
        let parsed = Parser::new(&*parsing)
            .try_with_sql(sql)
            .and_then(|mut p| p.parse_statements());
        let Ok(statements) = parsed else {
            return Outcome::NotRead;
        };
        let mut tables = BTreeSet::new();
        for statement in &statements {
            match touched(statement) {
                Some(found) => tables.extend(found),
                None => return Outcome::NotRead,
            }
        }
        if tables.is_empty() {
            Outcome::Nothing
        } else {
            Outcome::Tables(tables.into_iter().collect())
        }
    }

    /// A literal in an SQL position: tables, or the diagnostic for what cannot be read.
    pub fn apply(&mut self, outcome: Outcome, line: u32) {
        match outcome {
            Outcome::Tables(touches) => self.found.add(self.file, line, touches),
            Outcome::NotRead => self.note(line, NOT_READ),
            Outcome::Built => self.note(line, BUILT),
            Outcome::Nothing => {}
        }
    }

    /// Room for one more parse attempt on a literal outside an SQL position; the first
    /// refusal is a diagnostic.
    pub fn room(&mut self, line: u32) -> bool {
        if self.attempts < MAX_ATTEMPTS {
            self.attempts += 1;
            return true;
        }
        if self.attempts == MAX_ATTEMPTS {
            self.attempts += 1;
            self.note(line, TOO_MANY);
        }
        false
    }

    /// A literal outside an SQL position: kept (tables only) until [`finish`]; the first
    /// one over the limit is a diagnostic.
    pub fn candidate(&mut self, outcome: Outcome, line: u32) {
        let Outcome::Tables(touches) = outcome else {
            return;
        };
        if self.kept == MAX_CANDIDATES {
            return self.limits.count(OVER_SLOT, line, OVER);
        }
        self.kept += 1;
        let file = self.file.to_owned();
        self.found.candidates.push(Candidate {
            file,
            line,
            touches,
        });
    }
}

/// The first word of `text` after whitespace and SQL comments starts a statement:
/// the cheap filter for literals outside an SQL position (no parse of every string).
pub(super) fn starts_like_dml(text: &str) -> bool {
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |(_, r)| r);
        } else {
            break;
        }
    }
    let word = rest
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    ["select", "update", "insert", "delete", "merge", "with"]
        .iter()
        .any(|k| word.eq_ignore_ascii_case(k))
}

type Key = (Option<String>, String);

fn key(name: &ObjectName) -> Option<Key> {
    let parts: Vec<String> = name
        .0
        .iter()
        .map(|p| p.as_ident().map(|i| i.value.to_lowercase()))
        .collect::<Option<_>>()?;
    let (table, rest) = parts.split_last()?;
    Some((rest.last().cloned(), table.clone()))
}

fn factor(f: &TableFactor) -> Option<&ObjectName> {
    match f {
        TableFactor::Table { name, .. } => Some(name),
        _ => None,
    }
}

/// Real table behind each alias (and each unaliased table name) of a FROM clause.
fn aliases<'a>(from: impl IntoIterator<Item = &'a TableWithJoins>) -> BTreeMap<String, Key> {
    let mut map = BTreeMap::new();
    for t in from {
        for f in std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)) {
            if let TableFactor::Table { name, alias, .. } = f
                && let Some(real) = key(name)
            {
                map.insert(real.1.clone(), real.clone());
                if let Some(a) = alias {
                    map.insert(a.name.value.to_lowercase(), real);
                }
            }
        }
    }
    map
}

/// A name written after `UPDATE` / `DELETE` resolved through the FROM clause; an alias
/// that stood for a table goes to `shadows` (it is no table).
fn resolve(name: &ObjectName, map: &BTreeMap<String, Key>, shadows: &mut Vec<Key>) -> Option<Key> {
    let k = key(name)?;
    if name.0.len() == 1
        && let Some(real) = map.get(&k.1)
    {
        if *real != k {
            shadows.push(k);
        }
        return Some(real.clone());
    }
    Some(k)
}

/// The DML statement (inside a `WITH` it hangs below the query) and the CTE names.
fn dml(s: &Statement) -> Option<(&Statement, Vec<String>)> {
    match s {
        Statement::Query(q) => {
            let names = q
                .with
                .iter()
                .flat_map(|w| &w.cte_tables)
                .map(|c| c.alias.name.value.to_lowercase())
                .collect();
            match &*q.body {
                SetExpr::Insert(d)
                | SetExpr::Update(d)
                | SetExpr::Delete(d)
                | SetExpr::Merge(d) => Some((d, names)),
                _ => Some((s, names)),
            }
        }
        Statement::Insert(_)
        | Statement::Update(_)
        | Statement::Delete(_)
        | Statement::Merge(_) => Some((s, Vec::new())),
        _ => None,
    }
}

/// Tables a statement writes, and alias names that are not tables.
fn write_targets(s: &Statement) -> (Vec<Key>, Vec<Key>) {
    let mut shadows = Vec::new();
    let writes = match s {
        Statement::Insert(i) => match &i.table {
            TableObject::TableName(n) => key(n).into_iter().collect(),
            _ => Vec::new(),
        },
        Statement::Update(u) => {
            let from: &[TableWithJoins] = match &u.from {
                Some(UpdateTableFromKind::BeforeSet(f) | UpdateTableFromKind::AfterSet(f)) => f,
                None => &[],
            };
            let map = aliases(from);
            factor(&u.table.relation)
                .and_then(|n| resolve(n, &map, &mut shadows))
                .into_iter()
                .collect()
        }
        Statement::Delete(d) => {
            let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &d.from;
            let map = aliases(from.iter().chain(d.using.iter().flatten()));
            if d.tables.is_empty() {
                from.iter()
                    .filter_map(|t| factor(&t.relation))
                    .filter_map(key)
                    .collect()
            } else {
                d.tables
                    .iter()
                    .filter_map(|n| resolve(n, &map, &mut shadows))
                    .collect()
            }
        }
        Statement::Merge(m) => factor(&m.table).and_then(key).into_iter().collect(),
        Statement::Query(q) => select_into(&q.body),
        _ => Vec::new(),
    };
    (writes, shadows)
}

/// T-SQL / PostgreSQL `SELECT … INTO new FROM …`: `new` is written.
fn select_into(body: &SetExpr) -> Vec<Key> {
    let SetExpr::Select(select) = body else {
        return Vec::new();
    };
    let Some(into) = &select.into else {
        return Vec::new();
    };
    into.targets
        .iter()
        .filter_map(|e| match e {
            Expr::Identifier(i) => Some((None, i.value.to_lowercase())),
            Expr::CompoundIdentifier(p) if p.len() >= 2 => Some((
                Some(p[p.len() - 2].value.to_lowercase()),
                p[p.len() - 1].value.to_lowercase(),
            )),
            _ => None,
        })
        .collect()
}

/// Tables of one statement with their mode; empty for a statement that is no
/// SELECT/INSERT/UPDATE/DELETE/MERGE; `None` when the visit gave up. A table both written
/// and read by the statement counts as written only; `#temp` and `@variable` are no tables.
fn touched(s: &Statement) -> Option<Vec<Touch>> {
    let Some((statement, ctes)) = dml(s) else {
        return Some(Vec::new());
    };
    let (mut writes, shadows) = write_targets(statement);
    writes.retain(|(schema, name)| schema.is_some() || !ctes.contains(name));
    let reads = relations(s)?;
    let mut out: Vec<Touch> = writes
        .iter()
        .map(|(s, t)| (s.clone(), t.clone(), AccessMode::Write))
        .collect();
    out.extend(
        reads
            .into_iter()
            .filter(|r| !writes.contains(r) && !shadows.contains(r))
            .map(|(s, t)| (s, t, AccessMode::Read)),
    );
    out.retain(|(_, t, _)| !t.starts_with(['#', '@']));
    Some(out)
}

/// One `TableAccess` per service, schema, table and mode: the accesses of SQL positions,
/// and the candidates that name a table any service is known to have.
pub(super) fn finish(found: Vec<(String, Accesses)>, tables: &[ServiceTable]) -> Vec<TableAccess> {
    let known: HashSet<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    let mut out = Vec::new();
    for (service, mut accesses) in found {
        for c in std::mem::take(&mut accesses.candidates) {
            if c.touches.iter().all(|(_, t, _)| known.contains(t.as_str())) {
                accesses.add(&c.file, c.line, c.touches);
            }
        }
        out.extend(
            accesses
                .map
                .into_iter()
                .map(|((schema, table, mode), mut evidence)| {
                    evidence.sort();
                    evidence.dedup();
                    TableAccess {
                        service: service.clone(),
                        table,
                        schema,
                        mode,
                        evidence,
                    }
                }),
        );
    }
    out
}

/// A procedure call, not a statement: one identifier (schema-qualified, bracketed or
/// quoted, brackets may hold spaces), or `EXEC`, `EXECUTE` or `CALL` first.
pub(super) fn is_procedure_call(text: &str) -> bool {
    let t = text.trim();
    let first = t
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("");
    if ["exec", "execute", "call"]
        .iter()
        .any(|k| first.eq_ignore_ascii_case(k))
    {
        return true;
    }
    let mut close = None;
    for c in t.chars() {
        match (close, c) {
            (Some(q), c) if c == q => close = None,
            (Some(_), _) => {}
            (None, '[') => close = Some(']'),
            (None, '"' | '`') => close = Some(c),
            (None, c) if c.is_whitespace() => return false,
            _ => {}
        }
    }
    !t.is_empty()
}

/// `\n`, `\"` and the like after a backslash; an escape not known stays as written.
pub(super) fn escape(c: Option<char>, out: &mut String) {
    match c {
        Some('n') => out.push('\n'),
        Some('r') => out.push('\r'),
        Some('t') => out.push('\t'),
        Some(e @ ('"' | '\'' | '\\')) => out.push(e),
        Some(e) => out.extend(['\\', e]),
        None => out.push('\\'),
    }
}
