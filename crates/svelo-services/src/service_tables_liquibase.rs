//! Table reader for Liquibase changelogs (YAML, JSON, XML). A file is a changelog when its
//! root is `databaseChangeLog`, decided from the first 8 KiB (`liquibase_head`); every other file is not read.
//! `createTable`, `renameTable` (old and new name) and `dropTable` name tables. The final
//! state across files is not derivable from one file, so dropped tables stay named.
use super::access_mapper;
use super::liquibase_head::{self as head, ATTRIBUTES, HEAD, too_many_attributes};
use super::sql_ddl::{Mention, Note, table};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::{collections::VecDeque, fmt, fs::File, io::Read, path::Path};
use svelo_core::yaml_limit::{FLOW_BYTES, too_many_flow_bytes};
use svelo_flow_common::project_files::read_repo_file;

const OPS: [&str; 3] = ["createTable", "renameTable", "dropTable"];
/// The keys whose source line is needed: the three operations, then the three name keys.
const KEYS: [&str; 7] = [
    "createTable",
    "renameTable",
    "dropTable",
    "tableName",
    "oldTableName",
    "newTableName",
    "sql",
];
/// Index of the first change type whose SQL is not read.
const SQL: usize = 6;

/// Reads the tables one changelog names; any other file is left alone.
pub(super) fn read(
    file: &str,
    text: &str,
    found: &mut Vec<Mention>,
    notes: &mut Vec<(String, Note)>,
) {
    let ext = file.rsplit('.').next().unwrap_or("");
    if let Some(line) = head::later_changelog(ext, text) {
        let message = format!(
            "line {line}: Liquibase changelog not read: `databaseChangeLog` in a later YAML document"
        );
        notes.push((file.to_owned(), Note { message, gap: true }));
    }
    if !is_changelog(ext, head::scanned(ext, text)) {
        return;
    }
    let mut sql = Vec::new();
    let result = if ext == "xml" {
        xml(text, found, &mut sql)
    } else {
        tree(ext, text, found, &mut sql)
    };
    for (line, key) in sql {
        let message =
            format!("line {line}: Liquibase `{key}` change not read: its SQL is not parsed");
        notes.push((file.to_owned(), Note { message, gap: true }));
    }
    if let Err((line, message)) = result {
        let message = format!("line {line}: Liquibase changelog not read: {message}");
        notes.push((file.to_owned(), Note { message, gap: true }));
    }
}

/// A configuration file as `read_repo_file` reads it; the head decides, not the whole file:
/// a yaml/yml/json/xml file that is no changelog (and, for xml, no mapper) reads as empty.
pub(super) fn read_source(
    root: &Path,
    rel: &str,
    ext: &str,
    limit: u64,
) -> std::io::Result<Vec<u8>> {
    let bytes = match ext {
        "yaml" | "yml" | "json" => Ok(Vec::new()),
        _ => access_mapper::read_source(root, rel, ext, limit),
    };
    if !matches!(ext, "yaml" | "yml" | "json" | "xml")
        || bytes.as_ref().is_ok_and(|b| !b.is_empty())
    {
        return bytes;
    }
    let mut head = Vec::new();
    let open = File::open(root.join(rel)).and_then(|f| f.take(HEAD as u64).read_to_end(&mut head));
    if open.is_ok() && is_changelog(ext, &String::from_utf8_lossy(&head)) {
        return read_repo_file(root, Path::new(rel), limit);
    }
    match open
        .is_ok()
        .then(|| head::source(root, rel, ext, limit, &head))
    {
        Some(Some(source)) => source,
        _ => bytes,
    }
}

/// Ownership from the head of the file.
fn is_changelog(ext: &str, head: &str) -> bool {
    let head = head.trim_start_matches('\u{feff}');
    match ext {
        "xml" => xml_root(head),
        "json" => json_root(head),
        "yaml" | "yml" => yaml_root(head),
        _ => false,
    }
}

/// The first element after declaration and comments is `databaseChangeLog` (any prefix); a
/// DOCTYPE naming it counts too (the parse then reports it: DTDs are not allowed).
fn xml_root(head: &str) -> bool {
    let mut rest = head.trim_start();
    loop {
        let skipped = if let Some(t) = rest.strip_prefix("<?") {
            t.split_once("?>").map(|(_, r)| r)
        } else if let Some(t) = rest.strip_prefix("<!--") {
            t.split_once("-->").map(|(_, r)| r)
        } else {
            break;
        };
        match skipped {
            Some(r) => rest = r.trim_start(),
            None => return false,
        }
    }
    if let Some(t) = rest.strip_prefix("<!DOCTYPE") {
        return t.trim_start().starts_with("databaseChangeLog");
    }
    let Some(tag) = rest.strip_prefix('<') else {
        return false;
    };
    let end = tag
        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .unwrap_or(tag.len());
    tag[..end].rsplit(':').next() == Some("databaseChangeLog")
}

/// The first key of the top-level object is `databaseChangeLog`.
fn json_root(head: &str) -> bool {
    head.trim_start()
        .strip_prefix('{')
        .is_some_and(|t| t.trim_start().starts_with("\"databaseChangeLog\""))
}

/// A top-level key `databaseChangeLog:` in the first document of the head.
fn yaml_root(head: &str) -> bool {
    let mut content = false;
    for line in head.lines() {
        if line.starts_with("---") && content {
            return false;
        }
        content |= !line.trim().is_empty() && !line.starts_with(['#', '%', '-']);
        if head::is_root_key(line) {
            return true;
        }
    }
    false
}

/// A parsed YAML/JSON value; maps keep their order (serde_json's own map does not).
enum Node {
    Map(Vec<(String, Node)>),
    Seq(Vec<Node>),
    Scalar(String),
    Null,
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any value")
    }
    fn visit_str<E>(self, v: &str) -> Result<Node, E> {
        Ok(Node::Scalar(v.to_owned()))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Node, E> {
        Ok(Node::Scalar(v.to_string()))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Node, E> {
        Ok(Node::Scalar(v.to_string()))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Node, E> {
        Ok(Node::Scalar(v.to_string()))
    }
    fn visit_bool<E>(self, v: bool) -> Result<Node, E> {
        Ok(Node::Scalar(v.to_string()))
    }
    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_none<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Node, D::Error> {
        Node::deserialize(d)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Node::Seq(items))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let mut entries = Vec::new();
        while let Some((key, value)) = map.next_entry::<Node, Node>()? {
            let key = match key {
                Node::Scalar(s) => s,
                _ => String::new(),
            };
            entries.push((key, value));
        }
        Ok(Node::Map(entries))
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Node, D::Error> {
        d.deserialize_any(NodeVisitor)
    }
}

/// The source lines of the keys of `KEYS`, per key in file order, and the line of the root key.
/// One pass; the walk over the parsed value pops them in the same (document) order. Aliases
/// expand to keys without a source line: the lines may then shift (the root line fills in
/// when a queue runs dry).
fn key_lines(text: &str, yaml: bool) -> (Vec<VecDeque<u32>>, u32) {
    let mut queues = vec![VecDeque::new(); KEYS.len()];
    let mut root = 0;
    for (n, line) in text.lines().enumerate() {
        let n = n as u32 + 1;
        let line = if yaml {
            line.split(" #").next().unwrap_or(line)
        } else {
            line
        };
        if root == 0 && line.contains("databaseChangeLog") {
            root = n;
        }
        for (queue, key) in queues.iter_mut().zip(KEYS) {
            for (at, _) in line.match_indices(key) {
                let before = line[..at].chars().next_back();
                let after = line[at + key.len()..].trim_start_matches(['"', '\'']);
                let key_end = line[at + key.len()..].len() - after.len() <= 1;
                if !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                    && key_end
                    && after.trim_start().starts_with(':')
                {
                    queue.push_back(n);
                }
            }
        }
    }
    (queues, root.max(1))
}

struct Walk<'a> {
    queues: Vec<VecDeque<u32>>,
    root: u32,
    found: &'a mut Vec<Mention>,
    sql: &'a mut Vec<(u32, &'static str)>,
}

/// Visits every map in document order; the direct children of an operation map (`op`: its
/// index in `OPS` and the line of its key) name tables.
fn walk(node: &Node, op: Option<(usize, u32)>, w: &mut Walk) {
    match node {
        Node::Seq(items) => items.iter().for_each(|n| walk(n, None, w)),
        Node::Map(entries) => {
            let before = w.found.len();
            let schema = schema_of(entries);
            for (key, value) in entries {
                let at = KEYS.iter().position(|k| k == key);
                let line = at.and_then(|i| w.queues[i].pop_front()).unwrap_or(w.root);
                if let Some((op, at)) = op.zip(at).filter(|(_, at)| (OPS.len()..SQL).contains(at)) {
                    w.found.push(mention(op.0, at, value, (line, &schema)));
                }
                let ddl = |s: &Node| matches!(s, Node::Scalar(s) if head::is_ddl(s));
                let sql_map = |m: &[(String, Node)]| m.iter().any(|(k, v)| k == "sql" && ddl(v));
                if at == Some(SQL) && matches!(value, Node::Map(m) if sql_map(m)) {
                    w.sql.push((line, KEYS[SQL]));
                }
                let child = at.filter(|i| *i < OPS.len()).map(|i| (i, line));
                if let (Some((i, _)), false) = (child, matches!(value, Node::Map(_))) {
                    w.found.push(mention(i, 3, &Node::Null, (line, &None)));
                }
                if key == "rollback" {
                    // Read for the line queues only: what a rollback names is no table of the changeSet.
                    let (mut ignored, mut ignored_sql) = (Vec::new(), Vec::new());
                    let queues = std::mem::take(&mut w.queues);
                    let mut inner = Walk {
                        queues,
                        root: w.root,
                        found: &mut ignored,
                        sql: &mut ignored_sql,
                    };
                    walk(value, None, &mut inner);
                    w.queues = inner.queues;
                } else {
                    walk(value, child, w);
                }
            }
            if let Some((i, line)) = op.filter(|_| w.found.len() == before) {
                w.found.push(mention(i, 3, &Node::Null, (line, &schema)));
            }
        }
        _ => {}
    }
}

/// The mention of one name (`which`: index into `KEYS`) of operation `op`.
/// The lowercase `schemaName` of an operation map; `None` when absent or not a literal
/// (`catalogName` is not a schema).
fn schema_of(entries: &[(String, Node)]) -> Option<String> {
    entries.iter().find_map(|(k, v)| match (k.as_str(), v) {
        ("schemaName", Node::Scalar(s)) => table(s),
        _ => None,
    })
}

fn mention(op: usize, which: usize, value: &Node, at: (u32, &Option<String>)) -> Mention {
    let name = match value {
        Node::Scalar(s) => table(s),
        _ => None,
    };
    mention_of(op, which, name, at)
}

fn mention_of(
    op: usize,
    which: usize,
    name: Option<String>,
    (line, schema): (u32, &Option<String>),
) -> Mention {
    let (pointer, description) = match (op, which) {
        (0, _) => ("createTable", "Liquibase changeSet creates the table."),
        (1, 4) => (
            "renameTable",
            "Liquibase changeSet renames the table (old name).",
        ),
        (1, _) => (
            "renameTable",
            "Liquibase changeSet renames a table to this name.",
        ),
        _ => (
            "dropTable",
            "Liquibase changeSet drops the table; other files may name it again.",
        ),
    };
    Mention {
        name,
        schema: schema.clone(),
        line,
        pointer,
        description,
    }
}

/// YAML (first document) or JSON: parse, then walk.
fn tree(
    ext: &str,
    text: &str,
    found: &mut Vec<Mention>,
    sql: &mut Vec<(u32, &'static str)>,
) -> Result<(), (u32, String)> {
    let yaml = ext != "json";
    let root = if yaml {
        if too_many_flow_bytes(text) {
            return Err((1, format!("more than {FLOW_BYTES} `[` or `{{` bytes")));
        }
        let de = serde_yaml_ng::Deserializer::from_str(text);
        let first = de.into_iter().next();
        first
            .map(Node::deserialize)
            .transpose()
            .map_err(|e| (e.location().map_or(1, |l| l.line() as u32), e.to_string()))?
    } else {
        Some(
            Node::deserialize(&mut serde_json::Deserializer::from_str(text))
                .map_err(|e| (e.line().max(1) as u32, e.to_string()))?,
        )
    };
    let Some(Node::Map(top)) = root else {
        return Ok(());
    };
    if !top.iter().any(|(k, _)| k == "databaseChangeLog") {
        return Ok(());
    }
    let (queues, root) = key_lines(text, yaml);
    let mut w = Walk {
        queues,
        root,
        found,
        sql,
    };
    top.iter().for_each(|(_, v)| walk(v, None, &mut w));
    Ok(())
}

/// XML: every `createTable`, `renameTable`, `dropTable` element below the root.
fn xml(
    text: &str,
    found: &mut Vec<Mention>,
    sql: &mut Vec<(u32, &'static str)>,
) -> Result<(), (u32, String)> {
    if let Some(line) = too_many_attributes(text) {
        return Err((
            line,
            format!("an element has more than {ATTRIBUTES} attributes"),
        ));
    }
    let doc = roxmltree::Document::parse(text).map_err(|e| (e.pos().row, e.to_string()))?;
    if doc.root_element().tag_name().name() != "databaseChangeLog" {
        return Ok(());
    }
    let starts: Vec<usize> = text.match_indices('\n').map(|(i, _)| i).collect();
    let line_of = |at: usize| starts.partition_point(|&n| n < at) as u32 + 1;
    let mut skip_until = 0;
    for node in doc.descendants().filter(|n| n.is_element()) {
        // Nothing inside a rollback names a table of the changeSet.
        if node.range().start < skip_until {
            continue;
        }
        if node.tag_name().name() == "rollback" {
            skip_until = node.range().end;
            continue;
        }
        let name = node.tag_name().name();
        if name == "sql" {
            let text: String = node
                .children()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect();
            sql.extend(head::is_ddl(&text).then(|| (line_of(node.range().start), KEYS[SQL])));
            continue;
        }
        let Some(op) = OPS.iter().position(|o| *o == name) else {
            continue;
        };
        let before = found.len();
        let schema = node.attribute("schemaName").and_then(table);
        for attr in node.attributes() {
            let which = KEYS[3..SQL].iter().position(|k| *k == attr.name());
            if let Some(which) = which {
                let name = table(attr.value());
                found.push(mention_of(
                    op,
                    which + 3,
                    name,
                    (line_of(attr.range().start), &schema),
                ));
            }
        }
        if found.len() == before {
            found.push(mention_of(
                op,
                3,
                None,
                (line_of(node.range().start), &schema),
            ));
        }
    }
    Ok(())
}
