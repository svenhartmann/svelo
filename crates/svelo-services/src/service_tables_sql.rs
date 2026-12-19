//! `.sql` files read per statement with sqlparser (ADR 0012): schema, columns, primary and
//! foreign keys of `CREATE TABLE` / `ALTER TABLE`. A statement sqlparser cannot read is a
//! diagnostic; its table name still comes from the word scan, which is the old reader.
use sqlparser::ast::{
    AlterTableOperation, ArrayElemTypeDef, ColumnDef, ColumnOption, DataType, Expr,
    ForeignKeyConstraint, Ident, ObjectName, Statement, TableConstraint,
};
use sqlparser::dialect::{
    Dialect as Parsing, GenericDialect, MsSqlDialect, MySqlDialect, OracleDialect,
    PostgreSqlDialect, SQLiteDialect,
};
use sqlparser::keywords::Keyword;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, TokenWithSpan, Tokenizer};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use svelo_core::{ServiceDatastores, TableColumn, TableForeignKey};

use super::objects::{self, Found};

/// Statements read per file; the file size limit alone would allow far more.
const MAX_STATEMENTS: usize = 50_000;

/// Engines without tables, kept in `svelo-core`.
pub(super) use svelo_core::ENGINES_WITHOUT_TABLES as NO_TABLES;

/// One table mention in a file; `name` is `None` when it is not a literal, `schema` when
/// none is declared or it is not a literal.
#[derive(Default)]
pub(super) struct Mention {
    pub name: Option<String>,
    pub schema: Option<String>,
    pub line: u32,
    pub pointer: &'static str,
    pub description: &'static str,
}

/// The SQL dialect of a service: its only relational engine, otherwise generic (spec E10).
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Dialect {
    #[default]
    Generic,
    MsSql,
    MySql,
    Oracle,
    Postgres,
    Sqlite,
}

/// What one table's DDL says; merged over all statements and files of a service.
#[derive(Default)]
pub(super) struct TableDef {
    /// Column names and foreign keys already held, so merging stays linear.
    seen: (HashSet<String>, HashSet<TableForeignKey>),
    pub name: String,
    pub schema: Option<String>,
    pub columns: Vec<TableColumn>,
    pub primary_key: Vec<String>,
    pub foreign_keys: Vec<TableForeignKey>,
    /// Foreign keys of this statement whose target is not a plain name.
    unread_fks: u32,
}

/// A diagnostic: file is the caller's; `gap` when tables of the file stay unknown.
pub(super) struct Note {
    pub message: String,
    pub gap: bool,
}

pub(super) fn dialect_of(d: &ServiceDatastores, service: &str) -> Dialect {
    let all: BTreeSet<Dialect> = d
        .usages
        .iter()
        .filter(|u| u.service == service)
        .filter_map(|u| {
            d.nodes
                .iter()
                .find(|n| n.id == u.datastore)?
                .engine
                .as_deref()
        })
        .filter(|e| !NO_TABLES.contains(e))
        .map(|e| match e {
            "sqlserver" => Dialect::MsSql,
            "mysql" | "mariadb" => Dialect::MySql,
            "oracle" => Dialect::Oracle,
            "postgres" | "postgresql" => Dialect::Postgres,
            "sqlite" => Dialect::Sqlite,
            _ => Dialect::Generic,
        })
        .collect();
    match all.iter().collect::<Vec<_>>()[..] {
        [one] => *one,
        _ => Dialect::Generic,
    }
}

impl Dialect {
    pub(super) fn parsing(self) -> Box<dyn Parsing> {
        match self {
            Dialect::Generic => Box::new(GenericDialect {}),
            Dialect::MsSql => Box::new(MsSqlDialect {}),
            Dialect::MySql => Box::new(MySqlDialect {}),
            Dialect::Oracle => Box::new(OracleDialect {}),
            Dialect::Postgres => Box::new(PostgreSqlDialect {}),
            Dialect::Sqlite => Box::new(SQLiteDialect {}),
        }
    }
}

impl TableDef {
    pub(super) fn merge(&mut self, other: TableDef) {
        // The smallest schema, so the order of the files does not matter.
        self.schema = match (self.schema.take(), other.schema) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let first = self.columns.len();
        for c in other.columns {
            if self.seen.0.insert(c.name.clone()) {
                self.columns.push(c);
            }
        }
        let keyed = self.primary_key.is_empty() && !other.primary_key.is_empty();
        if keyed {
            self.primary_key = other.primary_key;
        }
        for fk in other.foreign_keys {
            if self.seen.1.insert(fk.clone()) {
                self.foreign_keys.push(fk);
            }
        }
        // Only columns that are new, or all of them when the key just arrived.
        let from = if keyed { 0 } else { first };
        for c in &mut self.columns[from..] {
            c.nullable &= !self.primary_key.contains(&c.name);
        }
    }
}

/// Reads one `.sql` file: mentions (with the table name), definitions, diagnostics.
/// A panic in the reader is a diagnostic for the file, never an abort.
pub(super) fn read(
    text: &str,
    dialect: Dialect,
    found: &mut Vec<Mention>,
    defs: &mut Vec<TableDef>,
    notes: &mut Vec<Note>,
    objs: &mut Vec<Found>,
) {
    let run = std::panic::AssertUnwindSafe(|| {
        read_on_thread(
            text,
            dialect,
            (&mut *found, &mut *defs),
            &mut *notes,
            &mut *objs,
        );
    });
    if std::panic::catch_unwind(run).is_err() {
        let message =
            "SQL file not read: the reader failed on it; table names are unknown.".to_owned();
        notes.push(Note { message, gap: true });
    }
}

fn read_on_thread(
    text: &str,
    dialect: Dialect,
    (found, defs): (&mut Vec<Mention>, &mut Vec<TableDef>),
    notes: &mut Vec<Note>,
    objs: &mut Vec<Found>,
) {
    let masked = mask_go(text);
    let parsing = dialect.parsing();
    // One allocation: a list grown by doubling leaves freed pages the allocator does not
    // reuse for the next file (25 MB per MiB of SQL, summed over the files). Untouched
    // reserve costs no memory; a token takes at least a byte, so the list never grows.
    let mut tokens = Vec::with_capacity(masked.len() + 1);
    let tokens =
        match Tokenizer::new(&*parsing, &masked).tokenize_with_location_into_buf(&mut tokens) {
            Ok(()) => tokens,
            Err(e) => {
                notes.push(Note {
                    message: format!(
                        "line {}: SQL not tokenized ({}); table names come from the word scan.",
                        e.location.line, e.message
                    ),
                    gap: false,
                });
                return scan_words(text, 0, found);
            }
        };
    for (n, stmt) in tokens.split(|t| t.token == Token::SemiColon).enumerate() {
        if n == MAX_STATEMENTS {
            let message = format!(
                "SQL read stopped after {MAX_STATEMENTS} statements; tables in later statements are unknown."
            );
            notes.push(Note { message, gap: true });
            return;
        }
        // Leading `/`, `//` and `DELIMITER` lines belong to the previous body.
        let stmt = &stmt[objects::lead(stmt)..];
        let Some(first) = stmt.first() else {
            continue;
        };
        let line = first.span.start.line as u32;
        let ddl = matches!(&first.token, Token::Word(w) if w.quote_style.is_none() && matches!(w.keyword, Keyword::CREATE | Keyword::ALTER));
        let before = found.len();
        // A view was parsed by the object reader; parsing it again would only repeat that.
        if ddl && !record_object(stmt, line, &*parsing, objs, notes) {
            if too_long(stmt, line, found, notes) {
                continue;
            }
            match Parser::new(&*parsing)
                .with_tokens_with_locations(stmt.to_vec())
                .parse_statements()
            {
                Ok(parsed)
                    if parsed.len() == 1 && statement(&parsed[0], line, found, (defs, notes)) =>
                {
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    scan_statement(stmt, found);
                    if found.len() > before {
                        let message = format!(
                            "line {line}: statement not read by sqlparser ({e}); table name comes from the word scan."
                        );
                        notes.push(Note {
                            message,
                            gap: false,
                        });
                    }
                    continue;
                }
            }
        }
        scan_statement(stmt, found);
    }
}

/// A statement over the token cap is not handed to sqlparser (deep chains overflow its
/// stack); the table name comes from the word scan, with a diagnostic.
fn too_long(
    stmt: &[TokenWithSpan],
    line: u32,
    found: &mut Vec<Mention>,
    notes: &mut Vec<Note>,
) -> bool {
    let max = objects::MAX_VIEW_TOKENS;
    if stmt.len() <= max {
        return false;
    }
    scan_statement(stmt, found);
    let message = format!(
        "line {line}: statement has more than {max} tokens; columns were not read, table name comes from the word scan."
    );
    notes.push(Note {
        message,
        gap: false,
    });
    true
}

/// The object a `CREATE` statement makes, or the diagnostic for a head without a name;
/// true for a view, whose statement the object reader has parsed.
fn record_object(
    stmt: &[TokenWithSpan],
    line: u32,
    parsing: &dyn Parsing,
    objs: &mut Vec<Found>,
    notes: &mut Vec<Note>,
) -> bool {
    match objects::read(stmt, line, parsing) {
        Some(Ok(o)) => {
            let view = o.pointer == "CREATE VIEW";
            if o.unread {
                let message = format!("line {line}: view query not read; source tables unknown.");
                notes.push(Note {
                    message,
                    gap: false,
                });
            }
            objs.push(o);
            view
        }
        Some(Err(message)) => {
            notes.push(Note {
                message,
                gap: false,
            });
            false
        }
        None => false,
    }
}

/// The word scan over one statement's tokens, lines counted from the file.
fn scan_statement(stmt: &[TokenWithSpan], found: &mut Vec<Mention>) {
    let text: String = stmt.iter().map(|t| t.token.to_string()).collect();
    scan_words(&text, stmt[0].span.start.line as u32 - 1, found);
}

/// `GO` batch separators (T-SQL, a line of its own) become `;`; line numbers stay.
fn mask_go(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for l in text.split_inclusive('\n') {
        if l.trim().eq_ignore_ascii_case("go") {
            out.push(';');
            out.push_str(&l[l.trim_end().len()..]);
        } else {
            out.push_str(l);
        }
    }
    out
}

/// Records a parsed `CREATE TABLE` / `ALTER TABLE`; false when it is neither or its name is
/// not a plain identifier (the word scan then decides, as before).
fn statement(
    s: &Statement,
    line: u32,
    found: &mut Vec<Mention>,
    (defs, notes): (&mut Vec<TableDef>, &mut Vec<Note>),
) -> bool {
    let mut deep = false;
    let (name, pointer, mut def) = match s {
        // Deliberate, no diagnostic (it would clear `complete`): temporary tables are no schema.
        Statement::CreateTable(c) if c.temporary => return false,
        Statement::CreateTable(c) => {
            let mut def = TableDef::default();
            for col in &c.columns {
                deep |= column(col, &mut def);
            }
            for k in &c.constraints {
                deep |= constraint(k, &mut def);
            }
            (&c.name, "CREATE TABLE", def)
        }
        Statement::AlterTable(a) => {
            let mut def = TableDef::default();
            for op in &a.operations {
                match op {
                    AlterTableOperation::AddConstraint { constraint: k, .. } => {
                        deep |= constraint(k, &mut def)
                    }
                    AlterTableOperation::AddColumn { column_def, .. } => {
                        deep |= column(column_def, &mut def)
                    }
                    _ => {}
                }
            }
            (&a.name, "ALTER TABLE", def)
        }
        _ => return false,
    };
    let Some((schema, table)) = object(name) else {
        return false;
    };
    if deep {
        let message = format!(
            "line {line}: a column type or key expression is nested more than {MAX_TYPE_DEPTH} levels; it was not read."
        );
        notes.push(Note {
            message,
            gap: false,
        });
    }
    if def.unread_fks > 0 {
        let message = format!(
            "line {line}: foreign key target not read ({} in this statement).",
            def.unread_fks
        );
        notes.push(Note {
            message,
            gap: false,
        });
    }
    def.name = table.clone();
    def.schema = schema;
    defs.push(def);
    found.push(Mention {
        name: Some(table),
        line,
        pointer,
        description: "SQL statement names the table.",
        ..Default::default()
    });
    true
}

/// Deepest nesting allowed before a column type is rendered (its `Display` recurses).
const MAX_TYPE_DEPTH: usize = 32;

/// Whether a type nests deeper than `MAX_TYPE_DEPTH`; counted with a stack, not recursion.
fn too_deep(root: &DataType) -> bool {
    let mut todo = vec![(root, 1)];
    while let Some((t, depth)) = todo.pop() {
        if depth > MAX_TYPE_DEPTH {
            return true;
        }
        let d = depth + 1;
        match t {
            DataType::Zerofill(i)
            | DataType::Collate(i, _)
            | DataType::Nullable(i)
            | DataType::LowCardinality(i) => todo.push((i, d)),
            DataType::Map(k, v, _) => todo.extend([(&**k, d), (&**v, d)]),
            DataType::Array(
                ArrayElemTypeDef::AngleBracket(i)
                | ArrayElemTypeDef::SquareBracket(i, _)
                | ArrayElemTypeDef::Parenthesis(i)
                | ArrayElemTypeDef::ParenthesisNotNull(i)
                | ArrayElemTypeDef::Qualified(i, _),
            ) => todo.push((i, d)),
            DataType::Tuple(f) | DataType::Struct(f, _) => {
                todo.extend(f.iter().map(|f| (&f.field_type, d)));
            }
            DataType::Nested(c) | DataType::Object(c) | DataType::Table(Some(c)) => {
                todo.extend(c.iter().map(|c| (&c.data_type, d)));
            }
            DataType::Union(f) => todo.extend(f.iter().map(|f| (&f.field_type, d))),
            _ => {}
        }
    }
    false
}

/// Adds the column; true when its type was too deeply nested to render (left empty).
fn column(c: &ColumnDef, def: &mut TableDef) -> bool {
    let mut nullable = true;
    for o in &c.options {
        match &o.option {
            ColumnOption::NotNull => nullable = false,
            ColumnOption::PrimaryKey(_) => {
                nullable = false;
                def.primary_key.push(c.name.value.clone());
            }
            ColumnOption::ForeignKey(fk) => foreign_key(fk, Some(&c.name), def),
            _ => {}
        }
    }
    let deep = too_deep(&c.data_type);
    def.columns.push(TableColumn {
        name: c.name.value.clone(),
        data_type: if deep {
            String::new()
        } else {
            c.data_type.to_string()
        },
        nullable,
    });
    deep
}

/// Adds the constraint; true when a primary key expression was too deeply nested to render.
fn constraint(k: &TableConstraint, def: &mut TableDef) -> bool {
    let mut deep = false;
    match k {
        TableConstraint::PrimaryKey(p) => {
            def.primary_key = p
                .columns
                .iter()
                .map(|c| {
                    expr_name(&c.column.expr).unwrap_or_else(|| {
                        deep = true;
                        "(expression)".to_owned()
                    })
                })
                .collect();
        }
        TableConstraint::ForeignKey(fk) => foreign_key(fk, None, def),
        _ => {}
    }
    deep
}

fn foreign_key(fk: &ForeignKeyConstraint, inline: Option<&Ident>, def: &mut TableDef) {
    let Some((schema, table)) = object(&fk.foreign_table) else {
        def.unread_fks += 1;
        return;
    };
    let columns: Vec<String> = match inline {
        Some(c) => vec![c.value.clone()],
        None => fk.columns.iter().map(|c| c.value.clone()).collect(),
    };
    def.foreign_keys.push(TableForeignKey {
        columns,
        referred_schema: schema,
        referred_table: table,
        referred_columns: fk
            .referred_columns
            .iter()
            .map(|c| c.value.clone())
            .collect(),
    });
}

/// The expression as text; `None` when its operator chain nests deeper than
/// `MAX_TYPE_DEPTH` (`Display` recurses). Counted with a stack over the unary and binary
/// forms; shortcut: other postfix chains (`COLLATE`, `AT TIME ZONE`, subscripts) are not
/// counted, upgrade when a probe aborts.
fn expr_name(e: &Expr) -> Option<String> {
    if let Expr::Identifier(i) = e {
        return Some(i.value.clone());
    }
    let mut todo = vec![(e, 1)];
    while let Some((e, depth)) = todo.pop() {
        if depth > MAX_TYPE_DEPTH {
            return None;
        }
        match e {
            Expr::BinaryOp { left, right, .. } => {
                todo.extend([(&**left, depth + 1), (&**right, depth + 1)]);
            }
            Expr::UnaryOp { expr, .. }
            | Expr::Cast { expr, .. }
            | Expr::Nested(expr)
            | Expr::IsNull(expr)
            | Expr::IsNotNull(expr) => todo.push((expr, depth + 1)),
            _ => {}
        }
    }
    Some(e.to_string())
}

/// (schema, table) lowercased; `None` unless every part is a plain identifier, so
/// placeholders such as `${table}` and `#temp` stay with the word scan.
fn object(n: &ObjectName) -> Option<(Option<String>, String)> {
    let parts: Vec<String> =
        n.0.iter()
            .map(|p| p.as_ident().map(|i| i.value.to_lowercase()))
            .collect::<Option<_>>()?;
    let plain = |s: &String| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | ' ' | '-'))
    };
    let (table, rest) = parts.split_last()?;
    (plain(table) && rest.iter().all(plain)).then(|| (rest.last().cloned(), table.clone()))
}

/// `CREATE TABLE` and `ALTER TABLE` statements found by words; lines start after `base`.
pub(super) fn scan_words(text: &str, base: u32, found: &mut Vec<Mention>) {
    let words: Vec<(usize, &str)> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ';' | ','))
        .filter(|w| !w.is_empty())
        .map(|w| (w.as_ptr() as usize - text.as_ptr() as usize, w))
        .collect();
    // Line starts once per scan; each match then binary-searches its line.
    let breaks: Vec<usize> = text.match_indices('\n').map(|(i, _)| i).collect();
    for (i, pair) in words.windows(2).enumerate() {
        let verb = pair[0].1.to_ascii_lowercase();
        if !(matches!(verb.as_str(), "create" | "alter") && pair[1].1.eq_ignore_ascii_case("table"))
        {
            continue;
        }
        let name = words[i + 2..].iter().map(|(_, w)| *w).find(|w| {
            !["if", "not", "exists", "only"]
                .iter()
                .any(|k| w.eq_ignore_ascii_case(k))
        });
        found.push(Mention {
            name: name.and_then(table),
            line: breaks.partition_point(|&b| b < pair[0].0) as u32 + 1 + base,
            pointer: if verb == "create" {
                "CREATE TABLE"
            } else {
                "ALTER TABLE"
            },
            description: "SQL statement names the table.",
            ..Default::default()
        });
    }
}

/// A table name without schema, quotes or brackets, lowercased; `None` unless it is
/// a plain identifier (placeholders such as `${table}` stay unknown).
pub(super) fn table(raw: &str) -> Option<String> {
    let last = raw.rsplit('.').next()?;
    let name = last.trim_matches(|c| matches!(c, '"' | '`' | '[' | ']' | '\''));
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| name.to_ascii_lowercase())
}

/// Keeps the smallest declared schema of each (service, table), so the file order does not matter.
pub(super) fn remember(
    schemas: &mut BTreeMap<(String, String), String>,
    service: &str,
    name: Option<&str>,
    schema: Option<String>,
) {
    if let (Some(name), Some(schema)) = (name, schema) {
        let kept = schemas
            .entry((service.into(), name.into()))
            .or_insert_with(|| schema.clone());
        *kept = schema.min(kept.clone());
    }
}

/// The schema of a table: its SQL definition's, else the first a mention declared.
pub(super) fn settle(
    def: Option<String>,
    schemas: &mut BTreeMap<(String, String), String>,
    service: &str,
    name: &str,
) -> Option<String> {
    def.or_else(|| schemas.remove(&(service.to_owned(), name.to_owned())))
}
