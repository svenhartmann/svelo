//! Multi-layer rich graph schema and idempotent bulk synchronization for
//! [`crate::LadybugStore::sync_rich`] (ADR 0035).
//!
//! Node tables: `file`, `type`, `method`, `service`, `db_table`.
//! Relationship tables: `declares_type`, `declares_method`, `extends`,
//! `implements`, `calls`, `calls_service`, `accesses_table`.
//!
//! All table and property identifiers are unquoted openCypher identifiers
//! verified against the pinned `lbug` grammar. The `snapshot` table is never
//! modified here.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use lbug::{Connection, LogicalType, Value};
use svelo_core::SveloError;

use crate::api::{
    RichCallEdge, RichDbTableNode, RichFileNode, RichGraphPayload, RichMethodNode,
    RichServiceCallEdge, RichServiceNode, RichTableAccessEdge, RichTypeNode,
};

/// Rows sent per `UNWIND` batch to keep FFI roundtrips and parameter buffers
/// bounded.
const RICH_SYNC_BATCH: usize = 512;

/// Rich schema DDL in creation order (node tables before relationship tables).
const RICH_SCHEMA_STATEMENTS: &[(&str, &str)] = &[
    (
        "file",
        "CREATE NODE TABLE file(path STRING PRIMARY KEY, lang STRING, loc INT64, \
         churn INT64, contributors INT64, bus_factor_50 INT64, active_days INT64);",
    ),
    (
        "type",
        "CREATE NODE TABLE type(id STRING PRIMARY KEY, name STRING, kind STRING, \
         package STRING, file STRING, is_abstract BOOLEAN, visibility STRING, \
         cbo INT64, rfc INT64, dit INT64, noc INT64, wmc INT64, lcom4 INT64);",
    ),
    (
        "method",
        "CREATE NODE TABLE method(id STRING PRIMARY KEY, class_id STRING, name STRING, \
         signature STRING, file STRING, line INT64, cyclomatic INT64, cognitive INT64, \
         loop_depth INT64, transitive_loop_depth INT64);",
    ),
    (
        "service",
        "CREATE NODE TABLE service(name STRING PRIMARY KEY, kind STRING, runtime STRING);",
    ),
    (
        "db_table",
        "CREATE NODE TABLE db_table(id STRING PRIMARY KEY, service STRING, \
         schema STRING, name STRING);",
    ),
    (
        "declares_type",
        "CREATE REL TABLE declares_type(FROM file TO type);",
    ),
    (
        "declares_method",
        "CREATE REL TABLE declares_method(FROM type TO method);",
    ),
    ("extends", "CREATE REL TABLE extends(FROM type TO type);"),
    (
        "implements",
        "CREATE REL TABLE implements(FROM type TO type);",
    ),
    (
        "calls",
        "CREATE REL TABLE calls(FROM method TO method, dispatch STRING, file STRING, \
         line INT64, in_loop_depth INT64);",
    ),
    (
        "calls_service",
        "CREATE REL TABLE calls_service(FROM service TO service, kind STRING, \
         self_call BOOLEAN);",
    ),
    (
        "accesses_table",
        "CREATE REL TABLE accesses_table(FROM service TO db_table, mode STRING);",
    ),
];

fn db_error(err: lbug::Error) -> SveloError {
    SveloError::Analysis(format!("graph db error: {err}"))
}

fn opt_str(value: Option<&str>) -> Value {
    value.map_or_else(
        || Value::Null(LogicalType::String),
        |text| Value::String(text.to_string()),
    )
}

fn opt_i64(value: Option<i64>) -> Value {
    value.map_or_else(|| Value::Null(LogicalType::Int64), Value::Int64)
}

fn opt_bool(value: Option<bool>) -> Value {
    value.map_or_else(|| Value::Null(LogicalType::Bool), Value::Bool)
}

/// Creates every missing rich-graph table on fresh or pre-existing databases.
pub(crate) fn ensure_rich_schema(
    conn: &Connection<'_>,
    existing: &HashSet<String>,
) -> Result<(), SveloError> {
    for (table, ddl) in RICH_SCHEMA_STATEMENTS {
        if !existing.contains(*table) {
            conn.query(ddl).map_err(db_error)?;
        }
    }
    Ok(())
}

/// Clears all rich relationship and node tables (never touching `snapshot`) and
/// inserts all deduplicated, stably-sorted nodes and valid edges.
pub(crate) fn sync_rich_rows(
    conn: &Connection<'_>,
    rich: &RichGraphPayload,
) -> Result<(), SveloError> {
    clear_rich_tables(conn)?;

    let file_keys = insert_files(conn, &rich.files)?;
    let type_keys = insert_types(conn, &rich.types)?;
    let method_keys = insert_methods(conn, &rich.methods)?;
    let service_keys = insert_services(conn, &rich.services)?;
    let table_keys = insert_db_tables(conn, &rich.db_tables)?;

    insert_pair_rels(
        conn,
        "UNWIND range(1, size($from)) AS i \
         MATCH (a:file {path: $from[i]}), (b:type {id: $to[i]}) \
         CREATE (a)-[:declares_type]->(b);",
        &rich.declares_type,
        &file_keys,
        &type_keys,
    )?;
    insert_pair_rels(
        conn,
        "UNWIND range(1, size($from)) AS i \
         MATCH (a:type {id: $from[i]}), (b:method {id: $to[i]}) \
         CREATE (a)-[:declares_method]->(b);",
        &rich.declares_method,
        &type_keys,
        &method_keys,
    )?;
    insert_pair_rels(
        conn,
        "UNWIND range(1, size($from)) AS i \
         MATCH (a:type {id: $from[i]}), (b:type {id: $to[i]}) \
         CREATE (a)-[:extends]->(b);",
        &rich.extends,
        &type_keys,
        &type_keys,
    )?;
    insert_pair_rels(
        conn,
        "UNWIND range(1, size($from)) AS i \
         MATCH (a:type {id: $from[i]}), (b:type {id: $to[i]}) \
         CREATE (a)-[:implements]->(b);",
        &rich.implements,
        &type_keys,
        &type_keys,
    )?;
    insert_calls(conn, &rich.calls, &method_keys)?;
    insert_service_calls(conn, &rich.calls_service, &service_keys)?;
    insert_table_accesses(conn, &rich.accesses_table, &service_keys, &table_keys)
}

/// Deletes all rich relationships before deleting rich nodes.
fn clear_rich_tables(conn: &Connection<'_>) -> Result<(), SveloError> {
    for stmt in [
        "MATCH ()-[r:declares_type]->() DELETE r;",
        "MATCH ()-[r:declares_method]->() DELETE r;",
        "MATCH ()-[r:extends]->() DELETE r;",
        "MATCH ()-[r:implements]->() DELETE r;",
        "MATCH ()-[r:calls]->() DELETE r;",
        "MATCH ()-[r:calls_service]->() DELETE r;",
        "MATCH ()-[r:accesses_table]->() DELETE r;",
        "MATCH (n:method) DELETE n;",
        "MATCH (n:type) DELETE n;",
        "MATCH (n:file) DELETE n;",
        "MATCH (n:db_table) DELETE n;",
        "MATCH (n:service) DELETE n;",
    ] {
        conn.query(stmt).map_err(db_error)?;
    }
    Ok(())
}

fn insert_files<'a>(
    conn: &Connection<'_>,
    files: &'a [RichFileNode],
) -> Result<HashSet<&'a str>, SveloError> {
    let mut unique: BTreeMap<&'a str, &'a RichFileNode> = BTreeMap::new();
    for file in files {
        unique.entry(file.path.as_str()).or_insert(file);
    }
    let rows: Vec<&RichFileNode> = unique.values().copied().collect();
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($path)) AS i \
             CREATE (f:file {path: $path[i], lang: $lang[i], loc: $loc[i], \
             churn: $churn[i], contributors: $contributors[i], \
             bus_factor_50: $bus_factor_50[i], active_days: $active_days[i]});",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        let i64_col = |f: fn(&RichFileNode) -> Option<i64>| {
            Value::List(
                LogicalType::Int64,
                chunk.iter().map(|n| opt_i64(f(n))).collect(),
            )
        };
        let params = vec![
            (
                "path",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|n| Value::String(n.path.clone()))
                        .collect(),
                ),
            ),
            (
                "lang",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|n| Value::String(n.lang.clone()))
                        .collect(),
                ),
            ),
            ("loc", i64_col(|n| n.loc)),
            ("churn", i64_col(|n| n.churn)),
            ("contributors", i64_col(|n| n.contributors)),
            ("bus_factor_50", i64_col(|n| n.bus_factor_50)),
            ("active_days", i64_col(|n| n.active_days)),
        ];
        conn.execute(&mut stmt, params).map_err(db_error)?;
    }
    Ok(unique.into_keys().collect())
}

fn insert_types<'a>(
    conn: &Connection<'_>,
    types: &'a [RichTypeNode],
) -> Result<HashSet<&'a str>, SveloError> {
    let mut unique: BTreeMap<&'a str, &'a RichTypeNode> = BTreeMap::new();
    for item in types {
        unique.entry(item.id.as_str()).or_insert(item);
    }
    let rows: Vec<&RichTypeNode> = unique.values().copied().collect();
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($id)) AS i \
             CREATE (t:type {id: $id[i], name: $name[i], kind: $kind[i], \
             package: $package[i], file: $file[i], is_abstract: $is_abstract[i], \
             visibility: $visibility[i], cbo: $cbo[i], rfc: $rfc[i], dit: $dit[i], \
             noc: $noc[i], wmc: $wmc[i], lcom4: $lcom4[i]});",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        execute_type_batch(conn, &mut stmt, chunk)?;
    }
    Ok(unique.into_keys().collect())
}

fn execute_type_batch(
    conn: &Connection<'_>,
    stmt: &mut lbug::PreparedStatement,
    chunk: &[&RichTypeNode],
) -> Result<(), SveloError> {
    let str_col = |f: fn(&RichTypeNode) -> &str| {
        Value::List(
            LogicalType::String,
            chunk
                .iter()
                .map(|t| Value::String(f(t).to_string()))
                .collect(),
        )
    };
    let i64_col = |f: fn(&RichTypeNode) -> Option<i64>| {
        Value::List(
            LogicalType::Int64,
            chunk.iter().map(|t| opt_i64(f(t))).collect(),
        )
    };
    let params = vec![
        ("id", str_col(|t| &t.id)),
        ("name", str_col(|t| &t.name)),
        ("kind", str_col(|t| &t.kind)),
        ("package", str_col(|t| &t.package)),
        ("file", str_col(|t| &t.file)),
        (
            "is_abstract",
            Value::List(
                LogicalType::Bool,
                chunk.iter().map(|t| opt_bool(t.is_abstract)).collect(),
            ),
        ),
        (
            "visibility",
            Value::List(
                LogicalType::String,
                chunk
                    .iter()
                    .map(|t| opt_str(t.visibility.as_deref()))
                    .collect(),
            ),
        ),
        ("cbo", i64_col(|t| t.cbo)),
        ("rfc", i64_col(|t| t.rfc)),
        ("dit", i64_col(|t| t.dit)),
        ("noc", i64_col(|t| t.noc)),
        ("wmc", i64_col(|t| t.wmc)),
        ("lcom4", i64_col(|t| t.lcom4)),
    ];
    conn.execute(stmt, params).map_err(db_error)?;
    Ok(())
}

fn insert_methods<'a>(
    conn: &Connection<'_>,
    methods: &'a [RichMethodNode],
) -> Result<HashSet<&'a str>, SveloError> {
    let mut unique: BTreeMap<&'a str, &'a RichMethodNode> = BTreeMap::new();
    for item in methods {
        unique.entry(item.id.as_str()).or_insert(item);
    }
    let rows: Vec<&RichMethodNode> = unique.values().copied().collect();
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($id)) AS i \
             CREATE (m:method {id: $id[i], class_id: $class_id[i], name: $name[i], \
             signature: $signature[i], file: $file[i], line: $line[i], \
             cyclomatic: $cyclomatic[i], cognitive: $cognitive[i], \
             loop_depth: $loop_depth[i], transitive_loop_depth: $transitive_loop_depth[i]});",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        execute_method_batch(conn, &mut stmt, chunk)?;
    }
    Ok(unique.into_keys().collect())
}

fn execute_method_batch(
    conn: &Connection<'_>,
    stmt: &mut lbug::PreparedStatement,
    chunk: &[&RichMethodNode],
) -> Result<(), SveloError> {
    let str_col = |f: fn(&RichMethodNode) -> &str| {
        Value::List(
            LogicalType::String,
            chunk
                .iter()
                .map(|m| Value::String(f(m).to_string()))
                .collect(),
        )
    };
    let i64_col = |f: fn(&RichMethodNode) -> Option<i64>| {
        Value::List(
            LogicalType::Int64,
            chunk.iter().map(|m| opt_i64(f(m))).collect(),
        )
    };
    let params = vec![
        ("id", str_col(|m| &m.id)),
        ("class_id", str_col(|m| &m.class_id)),
        ("name", str_col(|m| &m.name)),
        ("signature", str_col(|m| &m.signature)),
        ("file", str_col(|m| &m.file)),
        (
            "line",
            Value::List(
                LogicalType::Int64,
                chunk.iter().map(|m| Value::Int64(m.line)).collect(),
            ),
        ),
        ("cyclomatic", i64_col(|m| m.cyclomatic)),
        ("cognitive", i64_col(|m| m.cognitive)),
        ("loop_depth", i64_col(|m| m.loop_depth)),
        (
            "transitive_loop_depth",
            i64_col(|m| m.transitive_loop_depth),
        ),
    ];
    conn.execute(stmt, params).map_err(db_error)?;
    Ok(())
}

fn insert_services<'a>(
    conn: &Connection<'_>,
    services: &'a [RichServiceNode],
) -> Result<HashSet<&'a str>, SveloError> {
    let mut unique: BTreeMap<&'a str, &'a RichServiceNode> = BTreeMap::new();
    for item in services {
        unique.entry(item.name.as_str()).or_insert(item);
    }
    let rows: Vec<&RichServiceNode> = unique.values().copied().collect();
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($name)) AS i \
             CREATE (s:service {name: $name[i], kind: $kind[i], runtime: $runtime[i]});",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        let params = vec![
            (
                "name",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|s| Value::String(s.name.clone()))
                        .collect(),
                ),
            ),
            (
                "kind",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|s| Value::String(s.kind.clone()))
                        .collect(),
                ),
            ),
            (
                "runtime",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|s| opt_str(s.runtime.as_deref()))
                        .collect(),
                ),
            ),
        ];
        conn.execute(&mut stmt, params).map_err(db_error)?;
    }
    Ok(unique.into_keys().collect())
}

fn insert_db_tables<'a>(
    conn: &Connection<'_>,
    tables: &'a [RichDbTableNode],
) -> Result<HashSet<&'a str>, SveloError> {
    let mut unique: BTreeMap<&'a str, &'a RichDbTableNode> = BTreeMap::new();
    for item in tables {
        unique.entry(item.id.as_str()).or_insert(item);
    }
    let rows: Vec<&RichDbTableNode> = unique.values().copied().collect();
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($id)) AS i \
             CREATE (t:db_table {id: $id[i], service: $service[i], \
             schema: $schema[i], name: $name[i]});",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        let params = vec![
            (
                "id",
                Value::List(
                    LogicalType::String,
                    chunk.iter().map(|t| Value::String(t.id.clone())).collect(),
                ),
            ),
            (
                "service",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|t| Value::String(t.service.clone()))
                        .collect(),
                ),
            ),
            (
                "schema",
                Value::List(
                    LogicalType::String,
                    chunk.iter().map(|t| opt_str(t.schema.as_deref())).collect(),
                ),
            ),
            (
                "name",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|t| Value::String(t.name.clone()))
                        .collect(),
                ),
            ),
        ];
        conn.execute(&mut stmt, params).map_err(db_error)?;
    }
    Ok(unique.into_keys().collect())
}

fn insert_pair_rels(
    conn: &Connection<'_>,
    cypher: &str,
    pairs: &[(String, String)],
    valid_from: &HashSet<&str>,
    valid_to: &HashSet<&str>,
) -> Result<(), SveloError> {
    let unique: BTreeSet<(&str, &str)> = pairs
        .iter()
        .filter(|(from, to)| valid_from.contains(from.as_str()) && valid_to.contains(to.as_str()))
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();
    let rows: Vec<(&str, &str)> = unique.into_iter().collect();
    if rows.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare(cypher).map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        let params = vec![
            (
                "from",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|&(from, _)| Value::String(from.to_string()))
                        .collect(),
                ),
            ),
            (
                "to",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|&(_, to)| Value::String(to.to_string()))
                        .collect(),
                ),
            ),
        ];
        conn.execute(&mut stmt, params).map_err(db_error)?;
    }
    Ok(())
}

fn insert_calls(
    conn: &Connection<'_>,
    calls: &[RichCallEdge],
    valid_methods: &HashSet<&str>,
) -> Result<(), SveloError> {
    type CallRow<'a> = (&'a str, &'a str, &'a str, &'a str, i64, i64);
    let unique: BTreeSet<CallRow<'_>> = calls
        .iter()
        .filter(|c| {
            valid_methods.contains(c.from_method.as_str())
                && valid_methods.contains(c.to_method.as_str())
        })
        .map(|c| {
            (
                c.from_method.as_str(),
                c.to_method.as_str(),
                c.dispatch.as_str(),
                c.file.as_str(),
                c.line,
                c.in_loop_depth,
            )
        })
        .collect();
    let rows: Vec<CallRow<'_>> = unique.into_iter().collect();
    if rows.is_empty() {
        return Ok(());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($from)) AS i \
             MATCH (a:method {id: $from[i]}), (b:method {id: $to[i]}) \
             CREATE (a)-[:calls {dispatch: $dispatch[i], file: $file[i], \
             line: $line[i], in_loop_depth: $in_loop_depth[i]}]->(b);",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        let str_col = |f: for<'a> fn(&'a CallRow<'a>) -> &'a str| {
            Value::List(
                LogicalType::String,
                chunk
                    .iter()
                    .map(|r| Value::String(f(r).to_string()))
                    .collect(),
            )
        };
        let i64_col = |f: fn(&CallRow<'_>) -> i64| {
            Value::List(
                LogicalType::Int64,
                chunk.iter().map(|r| Value::Int64(f(r))).collect(),
            )
        };
        let params = vec![
            ("from", str_col(|r| r.0)),
            ("to", str_col(|r| r.1)),
            ("dispatch", str_col(|r| r.2)),
            ("file", str_col(|r| r.3)),
            ("line", i64_col(|r| r.4)),
            ("in_loop_depth", i64_col(|r| r.5)),
        ];
        conn.execute(&mut stmt, params).map_err(db_error)?;
    }
    Ok(())
}

fn insert_service_calls(
    conn: &Connection<'_>,
    calls: &[RichServiceCallEdge],
    valid_services: &HashSet<&str>,
) -> Result<(), SveloError> {
    type SvcRow<'a> = (&'a str, &'a str, &'a str, bool);
    let unique: BTreeSet<SvcRow<'_>> = calls
        .iter()
        .filter(|c| {
            valid_services.contains(c.from_service.as_str())
                && valid_services.contains(c.to_service.as_str())
        })
        .map(|c| {
            (
                c.from_service.as_str(),
                c.to_service.as_str(),
                c.kind.as_str(),
                c.self_call,
            )
        })
        .collect();
    let rows: Vec<SvcRow<'_>> = unique.into_iter().collect();
    if rows.is_empty() {
        return Ok(());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($from)) AS i \
             MATCH (a:service {name: $from[i]}), (b:service {name: $to[i]}) \
             CREATE (a)-[:calls_service {kind: $kind[i], self_call: $self_call[i]}]->(b);",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        let str_col = |f: for<'a> fn(&'a SvcRow<'a>) -> &'a str| {
            Value::List(
                LogicalType::String,
                chunk
                    .iter()
                    .map(|r| Value::String(f(r).to_string()))
                    .collect(),
            )
        };
        let params = vec![
            ("from", str_col(|r| r.0)),
            ("to", str_col(|r| r.1)),
            ("kind", str_col(|r| r.2)),
            (
                "self_call",
                Value::List(
                    LogicalType::Bool,
                    chunk.iter().map(|r| Value::Bool(r.3)).collect(),
                ),
            ),
        ];
        conn.execute(&mut stmt, params).map_err(db_error)?;
    }
    Ok(())
}

fn insert_table_accesses(
    conn: &Connection<'_>,
    accesses: &[RichTableAccessEdge],
    valid_services: &HashSet<&str>,
    valid_tables: &HashSet<&str>,
) -> Result<(), SveloError> {
    let unique: BTreeSet<(&str, &str, &str)> = accesses
        .iter()
        .filter(|a| {
            valid_services.contains(a.service.as_str())
                && valid_tables.contains(a.table_id.as_str())
        })
        .map(|a| (a.service.as_str(), a.table_id.as_str(), a.mode.as_str()))
        .collect();
    let rows: Vec<_> = unique.into_iter().collect();
    if rows.is_empty() {
        return Ok(());
    }
    let mut stmt = conn
        .prepare(
            "UNWIND range(1, size($service)) AS i \
             MATCH (s:service {name: $service[i]}), (t:db_table {id: $table_id[i]}) \
             CREATE (s)-[:accesses_table {mode: $mode[i]}]->(t);",
        )
        .map_err(db_error)?;
    for chunk in rows.chunks(RICH_SYNC_BATCH) {
        let params = vec![
            (
                "service",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|r| Value::String(r.0.to_string()))
                        .collect(),
                ),
            ),
            (
                "table_id",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|r| Value::String(r.1.to_string()))
                        .collect(),
                ),
            ),
            (
                "mode",
                Value::List(
                    LogicalType::String,
                    chunk
                        .iter()
                        .map(|r| Value::String(r.2.to_string()))
                        .collect(),
                ),
            ),
        ];
        conn.execute(&mut stmt, params).map_err(db_error)?;
    }
    Ok(())
}
