//! Tables a service's own source names (ADR 0012): EF Core (`DbSet<T>`, `[Table]`,
//! `ToTable`, `CreateTable`), JPA and TypeORM entities, SQLAlchemy `__tablename__`
//! and `CREATE/ALTER TABLE` in SQL files. Names that are not literals stay unknown
//! and are reported as gaps; nothing is guessed from configuration.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::{ServiceEvidence, ServiceTable, ServiceTopology};
use svelo_flow_common::support::{Discovery, diagnostic, owners, test_path};
use svelo_flow_common::{lang_csharp, lang_java, lang_python, lang_ts_decl};

#[path = "service_table_access.rs"]
mod access;
#[path = "service_table_access_api.rs"]
mod access_api;
#[path = "service_table_access_csharp.rs"]
mod access_csharp;
#[path = "service_table_access_gophp.rs"]
mod access_gophp;
#[path = "service_table_access_jvm.rs"]
mod access_jvm;
#[path = "service_table_access_mapper.rs"]
mod access_mapper;
#[path = "service_table_access_pending.rs"]
mod access_pending;
#[path = "service_table_access_script.rs"]
mod access_script;
#[path = "service_tables_declared.rs"]
mod declared;
#[path = "service_tables_dispatch.rs"]
mod dispatch;
#[path = "service_tables_django.rs"]
mod django;
#[path = "service_tables_gorm.rs"]
mod gorm;
#[path = "service_tables_liquibase.rs"]
mod liquibase;
#[path = "service_tables_liquibase_head.rs"]
mod liquibase_head;
#[path = "service_tables_objects.rs"]
mod objects;
#[path = "service_tables_php.rs"]
mod php;
#[path = "service_tables_ruby.rs"]
mod ruby;
#[path = "service_tables_schema.rs"]
mod schema;
#[cfg(test)]
#[path = "service_table_access_api_tests.rs"]
mod service_table_access_api_tests;
#[cfg(test)]
#[path = "service_table_access_csharp_tests.rs"]
mod service_table_access_csharp_tests;
#[cfg(test)]
#[path = "service_table_access_gophp_tests.rs"]
mod service_table_access_gophp_tests;
#[cfg(test)]
#[path = "service_table_access_jvm_tests.rs"]
mod service_table_access_jvm_tests;
#[cfg(test)]
#[path = "service_table_access_mapper_tests.rs"]
mod service_table_access_mapper_tests;
#[cfg(test)]
#[path = "service_table_access_script_tests.rs"]
mod service_table_access_script_tests;
#[cfg(test)]
#[path = "service_table_access_tests.rs"]
mod service_table_access_tests;
#[cfg(test)]
#[path = "service_tables_declared_tests.rs"]
mod service_tables_declared_tests;
#[cfg(test)]
#[path = "service_tables_django_tests.rs"]
mod service_tables_django_tests;
#[cfg(test)]
#[path = "service_tables_gorm_tests.rs"]
mod service_tables_gorm_tests;
#[cfg(test)]
#[path = "service_tables_liquibase_tests.rs"]
mod service_tables_liquibase_tests;
#[cfg(test)]
#[path = "service_tables_php_tests.rs"]
mod service_tables_php_tests;
#[cfg(test)]
#[path = "service_tables_ruby_tests.rs"]
mod service_tables_ruby_tests;
#[cfg(test)]
#[path = "service_tables_sql_tests.rs"]
mod service_tables_sql_tests;
#[path = "service_tables_shared.rs"]
mod shared;
#[path = "service_tables_sql.rs"]
mod sql_ddl;
use declared::Lines;
use shared::{attribute, refine};
use sql_ddl::{Dialect, Mention, TableDef, table};

const MAX_BYTES: u64 = 1 << 20;
const MAX_FILES: usize = 5_000;
/// Every file extension the walk reads.
const SOURCES: [&str; 19] = [
    "cs", "java", "kt", "py", "ts", "sql", "go", "php", "rb", "rs", "prisma", "js", "mjs", "tsx",
    "jsx", "xml", "yaml", "yml", "json",
];
const SAME_DIR: &str = "Several services build from the same source directory; tables named in this file are attributed to none of them.";
const GAP: &str =
    "Table name is not a literal (constant, variable or placeholder); the table stays unknown.";

/// What the files of one service name.
#[derive(Default)]
struct Scan {
    mentions: Vec<(String, Mention)>,
    /// EF Core entity class → its table from `[Table]`/`ToTable`; `None` when not literal.
    overrides: BTreeMap<String, Option<String>>,
    /// EF Core `DbSet<T> Name`: (file, line, T, Name).
    sets: Vec<(String, u32, String, String)>,
    /// Files counted for the file limit, one budget per extension class (`dispatch::class`).
    counts: [usize; dispatch::CLASSES],
    /// Table definitions read from SQL files (schema, columns, keys), merged per table name
    /// as each file is read, so equal tables of many files stay one definition.
    defs: BTreeMap<String, TableDef>,
    /// SQL diagnostics: (file, note).
    notes: Vec<(String, sql_ddl::Note)>,
    /// Views, indexes, procedures, functions and triggers from SQL files: (file, object).
    objects: objects::Merged,
    /// Tables read or written by SQL string literals of the service's source.
    accesses: access::Accesses,
}

#[tracing::instrument(skip_all)]
pub(super) fn augment(root: &Path, discovery: &Discovery, report: &mut ServiceTopology) {
    let (scans, skipped) = dispatch::on_big_stack(|| walk(root, discovery, report));
    let mut tables: BTreeMap<(String, String), Vec<ServiceEvidence>> = BTreeMap::new();
    let mut gaps = BTreeSet::new();
    let mut schemas = BTreeMap::new();
    for (service, file, message) in skipped {
        diagnostic(report, &file, Some(short(&service)), message);
        gaps.insert(service);
    }
    let mut defs: BTreeMap<(String, String), TableDef> = BTreeMap::new();
    let mut access_found = Vec::new();
    for (service, mut scan) in scans {
        for (file, note) in std::mem::take(&mut scan.notes) {
            diagnostic(report, &file, Some(short(&service)), note.message);
            if note.gap {
                gaps.insert(service.clone());
            }
        }
        let found = std::mem::take(&mut scan.objects);
        report
            .datastores
            .objects
            .extend(found.into_objects(&service));
        access_found.push((service.clone(), std::mem::take(&mut scan.accesses)));
        for (name, def) in std::mem::take(&mut scan.defs) {
            defs.insert((service.clone(), name), def);
        }
        for (file, m) in scan.finish() {
            let evidence = ServiceEvidence {
                file: file.clone(),
                pointer: m.pointer.into(),
                line: Some(m.line),
                description: m.description.into(),
            };
            sql_ddl::remember(&mut schemas, &service, m.name.as_deref(), m.schema);
            match m.name {
                Some(name) => tables
                    .entry((service.clone(), name))
                    .or_default()
                    .push(evidence),
                None => {
                    diagnostic(report, &file, Some(short(&service)), GAP);
                    gaps.insert(service.clone());
                }
            }
        }
    }
    report.datastores.tables = tables
        .into_iter()
        .map(|((service, name), mut evidence)| {
            evidence.sort();
            evidence.dedup();
            let d = defs
                .remove(&(service.clone(), name.clone()))
                .unwrap_or_default();
            // SQL definitions win over mentions when both name a schema (as `merge` does).
            let schema = sql_ddl::settle(d.schema, &mut schemas, &service, &name);
            ServiceTable {
                service,
                name,
                schema,
                columns: d.columns,
                primary_key: d.primary_key,
                foreign_keys: d.foreign_keys,
                evidence,
            }
        })
        .collect();
    report.datastores.accesses = access::finish(access_found, &report.datastores.tables);
    attribute(report);
    refine(report, &gaps);
}

fn short(service: &str) -> &str {
    service.rsplit(':').next().unwrap_or(service)
}

/// Files a service's tables may be missing from: (service, file, reason).
type Skipped = Vec<(String, String, String)>;

/// Scans each source file once, for the one service whose source directory is the
/// deepest holding it. Files several services share and files not read are skipped.
fn walk(
    root: &Path,
    discovery: &Discovery,
    report: &ServiceTopology,
) -> (BTreeMap<String, Scan>, Skipped) {
    let mut scans: BTreeMap<String, Scan> = BTreeMap::new();
    let mut skipped = Skipped::new();
    let mut dialects: BTreeMap<String, Dialect> = BTreeMap::new();
    // Services already told that tables in their shared directory are not attributed.
    let mut same_dir: BTreeSet<String> = BTreeSet::new();
    let cached = discovery.walk_cached(root);
    for entry in cached.entries.iter() {
        let rel = &entry.rel;
        let ext = rel.rsplit('.').next().unwrap_or("");
        if !entry.is_file || !SOURCES.contains(&ext) || test_path(rel) {
            continue;
        }
        let owners = owners(report, rel);
        let below = count(&mut scans, &mut skipped, &owners, rel, dispatch::class(ext));
        let dialect = match (ext, owners.as_slice()) {
            (_, [one]) => *dialects
                .entry(one.clone())
                .or_insert_with(|| sql_ddl::dialect_of(&report.datastores, one)),
            _ => Dialect::Generic,
        };
        let unflagged: Vec<String> = owners
            .iter()
            .filter(|s| !same_dir.contains(*s))
            .cloned()
            .collect();
        if !below || (owners.len() > 1 && unflagged.is_empty()) {
            continue;
        }
        let text = match liquibase::read_source(root, rel, ext, MAX_BYTES) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => {
                let message = "Source file not read: larger than 1 MiB, not a regular file or not readable; its tables are unknown.";
                skipped.extend(
                    owners
                        .iter()
                        .map(|s| (s.clone(), rel.clone(), message.into())),
                );
                continue;
            }
        };
        match owners.as_slice() {
            [one] => scans
                .entry(one.clone())
                .or_default()
                .file(rel, &text, dialect),
            _ if Scan::names_tables(rel, &text) => {
                for owner in unflagged {
                    skipped.push((owner.clone(), rel.clone(), SAME_DIR.into()));
                    same_dir.insert(owner);
                }
            }
            _ => {}
        }
    }
    (scans, skipped)
}

/// Counts a file against each owner's limit and reports owners that pass it; true
/// while one owner is still below, so a shared file's reads stay bounded per service.
fn count(
    scans: &mut BTreeMap<String, Scan>,
    skipped: &mut Skipped,
    owners: &[String],
    rel: &str,
    class: usize,
) -> bool {
    let mut below = false;
    for owner in owners {
        let counter = &mut scans.entry(owner.clone()).or_default().counts[class];
        *counter += 1;
        if *counter == MAX_FILES + 1 {
            let message = dispatch::limit_message(class, short(owner), MAX_FILES);
            skipped.push((owner.clone(), rel.to_owned(), message));
        }
        below |= *counter <= MAX_FILES;
    }
    below
}

impl Scan {
    /// Whether a file names any table, without attributing it.
    fn names_tables(file: &str, text: &str) -> bool {
        let mut probe = Scan::default();
        probe.file(file, text, Dialect::Generic);
        !probe.mentions.is_empty() || !probe.sets.is_empty() || probe.accesses.any()
    }

    /// The mentions; a DbSet names the table only when no [Table] or ToTable
    /// overrides its entity.
    fn finish(mut self) -> Vec<(String, Mention)> {
        for (file, line, entity, name) in self.sets {
            if !self.overrides.contains_key(&entity) {
                let mention = Mention {
                    name: table(&name),
                    line,
                    pointer: "DbSet",
                    description: "EF Core DbSet property; the table is named after it by convention.",
                    ..Default::default()
                };
                self.mentions.push((file, mention));
            }
        }
        self.mentions
    }

    fn file(&mut self, file: &str, text: &str, dialect: Dialect) {
        let ext = file.rsplit('.').next().unwrap_or("");
        let mut found = Vec::new();
        match ext {
            "sql" => {
                let mut notes = Vec::new();
                let mut objs = Vec::new();
                let mut defs = Vec::new();
                sql_ddl::read(text, dialect, &mut found, &mut defs, &mut notes, &mut objs);
                for def in defs {
                    self.defs.entry(def.name.clone()).or_default().merge(def);
                }
                for o in objs {
                    self.objects.add(file, o);
                }
                self.notes
                    .extend(notes.into_iter().map(|n| (file.to_owned(), n)));
            }
            "py" => python(
                text,
                &lang_python::mask(text),
                &Lines::new(text),
                &mut found,
            ),
            "cs" => {
                access_csharp::read(file, text, dialect, &mut self.accesses, &mut self.notes);
                let masked = lang_csharp::mask(text);
                let lines = Lines::new(text);
                self.ef_core(file, (text, &masked, &lines), &mut found);
                ef_tables((text, &masked, &lines), &mut found, &mut self.overrides);
            }
            "java" | "kt" => {
                access_jvm::read(file, text, dialect, &mut self.accesses, &mut self.notes);
                entities(text, &lang_java::mask(text), &Lines::new(text), &mut found);
            }
            "xml" => access_mapper::read(file, text, dialect, &mut self.accesses, &mut self.notes),
            "ts" => entities(
                text,
                &lang_ts_decl::mask(text, false),
                &Lines::new(text),
                &mut found,
            ),
            _ => {}
        }
        dispatch::more(
            file,
            text,
            dialect,
            &mut found,
            &mut self.accesses,
            &mut self.notes,
        );
        self.mentions
            .extend(found.into_iter().map(|m| (file.to_owned(), m)));
    }

    fn ef_core(
        &mut self,
        file: &str,
        (text, masked, lines): (&str, &str, &Lines),
        found: &mut Vec<Mention>,
    ) {
        for (at, _) in text.match_indices("DbSet<") {
            let rest = &text[at + 6..];
            let Some(close) = rest.find('>') else {
                continue;
            };
            let entity = rest[..close].trim().to_owned();
            let after = rest[close + 1..].trim_start();
            let name = ident(after);
            let next = after[name.len()..].trim_start();
            if !name.is_empty() && (next.starts_with('{') || next.starts_with("=>")) {
                self.sets
                    .push((file.into(), lines.at(at), entity, name.to_owned()));
            }
        }
        for (at, _) in text.match_indices(".ToTable(") {
            let name = literal(&text[at + 9..]).and_then(|n| table(&n));
            // The entity is the generic argument of the nearest `Entity<T>` or
            // `IEntityTypeConfiguration<T>` before the call.
            let owner = ["Entity<", "Configuration<"]
                .iter()
                .filter_map(|p| text[..at].rfind(p).map(|i| i + p.len()))
                .max()
                .and_then(|i| text[i..].split('>').next())
                .map(|t| t.trim().to_owned());
            if let Some(owner) = owner {
                self.overrides.insert(owner, name.clone());
            }
            found.push(Mention {
                name,
                schema: schema::schema_at(masked, text, at + 8, true),
                line: lines.at(at),
                pointer: "ToTable",
                description: "EF Core ToTable mapping.",
            });
        }
        for (at, _) in text.match_indices("CreateTable(") {
            let window = &text[at + 12..text.floor_char_boundary(at + 300)];
            found.push(Mention {
                name: name_arg(window).ok().flatten().and_then(|n| table(&n)),
                line: lines.at(at),
                pointer: "CreateTable",
                description: "EF Core migration creates the table.",
                ..Default::default()
            });
        }
    }
}

/// Each class declaration with the text since the previous one, which holds its
/// annotations: (offset of `class`, class name, preceding block).
fn classes(text: &str) -> Vec<(usize, &str, &str)> {
    let mut out = Vec::new();
    let mut previous = 0;
    for (at, _) in text.match_indices("class ") {
        let word = at == 0 || !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        let class = ident(&text[at + 6..]);
        if word && !class.is_empty() {
            out.push((at, class, &text[previous..at]));
            previous = at + 6 + class.len();
        }
    }
    out
}

fn starts_ident(s: &str) -> bool {
    s.starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

/// EF Core `[Table("x")]` classes; they override the DbSet name of their entity.
fn ef_tables(
    (text, masked, lines): (&str, &str, &Lines),
    found: &mut Vec<Mention>,
    overrides: &mut BTreeMap<String, Option<String>>,
) {
    for (at, class, block) in classes(text) {
        let Some(mark) = block.rfind("[Table(") else {
            continue;
        };
        let name = literal(&block[mark + 7..]).and_then(|n| table(&n));
        overrides.insert(class.to_owned(), name.clone());
        found.push(Mention {
            name,
            schema: schema::schema_at(masked, text, schema::at(text, block) + mark + 6, false),
            line: lines.at(at),
            pointer: "[Table]",
            description: "EF Core [Table] attribute.",
        });
    }
}

/// `@Entity` classes of JPA (Java, Kotlin) and TypeORM, named by `@Table`, by the
/// entity's own name argument or by convention after the class.
fn entities(text: &str, masked: &str, lines: &Lines, found: &mut Vec<Mention>) {
    for (at, class, block) in classes(text) {
        let Some(mark) = block.rfind("@Entity") else {
            continue;
        };
        let entity = &block[mark + 7..];
        if starts_ident(entity) {
            continue; // @EntityListeners and the like
        }
        let table_at = block
            .rfind("@Table")
            .filter(|t| !starts_ident(&block[t + 6..]));
        let (pointer, args, open) = match table_at {
            Some(t) => (
                "@Table",
                args(&block[t + 6..]),
                schema::at(text, block) + t + 6,
            ),
            None => ("@Entity", args(entity), schema::at(text, entity)),
        };
        let (name, description) = match name_arg(args) {
            Ok(Some(n)) => (table(&n), "Entity mapped to a literally named table."),
            Ok(None) => (
                Some(snake(class)),
                "Entity without a table name; the table is named after the class by convention (snake_case).",
            ),
            Err(()) => (None, ""),
        };
        found.push(Mention {
            name,
            schema: schema::schema_at(masked, text, open, false),
            line: lines.at(at),
            pointer,
            description,
        });
    }
}

fn python(text: &str, masked: &str, lines: &Lines, found: &mut Vec<Mention>) {
    // One pass: `\nclass ` offsets, so a hit finds its class by binary search.
    let classes: Vec<usize> = masked.match_indices("\nclass ").map(|(i, _)| i).collect();
    let table_args: Vec<usize> = masked
        .match_indices("__table_args__")
        .map(|(i, _)| i)
        .collect();
    for (at, _) in text.match_indices("__tablename__") {
        let rest = text[at + 13..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        // Only the literal dict on the class: `__table_args__ = {"schema": "s"}`, in code.
        let next = classes.partition_point(|&c| c < at);
        let class_end = classes.get(next).copied().unwrap_or(text.len());
        let class_at = next.checked_sub(1).map_or(0, |i| classes[i]);
        let first = table_args.partition_point(|&a| a < class_at);
        let open = table_args
            .get(first)
            .filter(|&&a| a < class_end)
            .and_then(|&i| masked[i + 14..].trim_start().strip_prefix('='))
            .filter(|r| r.trim_start().starts_with('{'))
            .map(|r| masked.len() - r.len());
        found.push(Mention {
            name: literal(value).and_then(|n| table(&n)),
            schema: open.and_then(|o| schema::schema_at(masked, text, o, false)),
            line: lines.at(at),
            pointer: "__tablename__",
            description: "SQLAlchemy table name.",
        });
    }
}

/// The text inside the parentheses that open `s`, or "" without any.
fn args(s: &str) -> &str {
    let Some(rest) = s.trim_start().strip_prefix('(') else {
        return "";
    };
    let mut depth = 1;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &rest[..i];
                }
            }
            _ => {}
        }
    }
    rest
}

/// The `name` argument: `Ok(Some)` for a literal, `Ok(None)` when none is given,
/// `Err` when it is a constant or expression.
fn name_arg(args: &str) -> Result<Option<String>, ()> {
    let key = args.match_indices("name").find_map(|(i, _)| {
        let word_start = i == 0 || !args[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        let rest = args[i + 4..].trim_start();
        (word_start).then_some(())?;
        rest.strip_prefix('=').or_else(|| rest.strip_prefix(':'))
    });
    match key {
        Some(value) => literal(value).map(Some).ok_or(()),
        None if literal(args).is_some() => Ok(literal(args)),
        None if args.trim().is_empty() || args.contains('=') || args.contains(':') => Ok(None),
        None => Err(()),
    }
}

/// The string literal that starts `s` (after whitespace), without quotes.
fn literal(s: &str) -> Option<String> {
    let s = s.trim_start();
    let quote = s.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let rest = &s[1..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_owned())
}

fn ident(s: &str) -> &str {
    let end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    &s[..end]
}

/// Spring Boot's default physical naming: `LineItem` → `line_item`.
// shortcut: TypeORM and plain Hibernate name tables slightly differently; upgrade per framework if a mismatch shows up.
fn snake(class: &str) -> String {
    let chars: Vec<char> = class.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        let lower_before = i > 0 && chars[i - 1].is_lowercase();
        let lower_after = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        if c.is_uppercase() && lower_before && lower_after {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_definitions_takes_the_smallest_schema_in_either_order() {
        let def = |schema: &str| {
            let mut d = TableDef::default();
            d.name = "orders".into();
            d.schema = Some(schema.into());
            d
        };
        for (first, second) in [("b", "a"), ("a", "b")] {
            let mut d = def(first);
            d.merge(def(second));
            assert_eq!(d.schema.as_deref(), Some("a"));
        }
    }

    #[test]
    fn names() {
        assert_eq!(snake("LineItem"), "line_item");
        assert_eq!(snake("HTTPLog"), "httplog");
        assert_eq!(table("public.\"Payments\""), Some("payments".into()));
        assert_eq!(table("${prefix}_orders"), None);
        assert_eq!(
            name_arg(r#"name = "x", schema = "s""#),
            Ok(Some("x".into()))
        );
        assert_eq!(name_arg(r#"schema = "s""#), Ok(None));
        assert_eq!(name_arg(r#""x""#), Ok(Some("x".into())));
        assert_eq!(name_arg("TABLE"), Err(()));
        assert_eq!(name_arg("tableName = \"x\""), Ok(None));
    }
}
