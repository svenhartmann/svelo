//! The access lines of the Database tab against `svelo services`: same grouping (per
//! datastore and database), same writers (`svelo_core::table_uses`). Tests run the real
//! view (`relational::lines`), and the engine on the fixtures of ticket 18.

use std::collections::HashSet;
use std::path::Path;

use svelo_engine::core::{
    AccessMode, Datastore, DatastoreUsage, Service, ServiceTopology, SharedDatastoreScope,
    TableAccess,
};

use super::model::{Engine, name};
use super::relational::lines;

type Row = (String, String, String, i32);

fn svc(id: &str) -> Service {
    Service {
        id: id.into(),
        name: id.into(),
        compose_file: "compose.yaml".into(),
        build_context: None,
        networks: vec![],
        profiles: vec![],
        project: None,
    }
}

fn usage(service: &str, db: Option<&str>) -> DatastoreUsage {
    DatastoreUsage {
        service: service.into(),
        datastore: "db".into(),
        database: db.map(Into::into),
        evidence: vec![],
        tables: vec![],
    }
}

fn access(service: &str, table: &str, schema: Option<&str>, mode: AccessMode) -> TableAccess {
    TableAccess {
        service: service.into(),
        table: table.into(),
        schema: schema.map(Into::into),
        mode,
        evidence: vec![],
    }
}

/// The access lines of one sub-item as the view builds them (`relational::lines`).
fn view(t: &ServiceTopology, engine: &str, orphan: bool) -> Vec<Row> {
    let engine = Engine {
        name: engine.into(),
        count: 1,
        orphan,
    };
    lines(t, &engine, &HashSet::new())
        .into_iter()
        .filter(|l| l.kind == 11)
        .map(|l| (l.text, l.detail, l.file, l.flags))
        .collect()
}

fn one_store(engine: Option<&str>, usages: Vec<DatastoreUsage>) -> ServiceTopology {
    let mut t = ServiceTopology {
        services: ["a", "b"].map(svc).to_vec(),
        ..Default::default()
    };
    t.datastores.nodes = vec![Datastore {
        engine: engine.map(Into::into),
        id: "db".into(),
        service: None,
        host: None,
        port: None,
        evidence: vec![],
    }];
    t.datastores.usages = usages;
    t
}

fn row(table: &str, readers: &str, writers: &str, n: i32) -> Row {
    (table.into(), readers.into(), writers.into(), n)
}

#[test]
fn a_datastore_without_engine_is_relational_like_in_svelo_services() {
    let mut t = one_store(None, vec![usage("a", None), usage("b", None)]);
    t.datastores.accesses = vec![access("a", "orders", None, AccessMode::Write)];
    assert_eq!(view(&t, "unknown", false), [row("orders", "", "a", 0)]);
}

#[test]
fn two_databases_on_one_server_are_two_usages_and_attributed_to_none() {
    let mut t = one_store(
        Some("postgresql"),
        vec![
            usage("a", Some("x")),
            usage("a", Some("y")),
            usage("b", None),
        ],
    );
    t.datastores.accesses = vec![
        access("a", "orders", None, AccessMode::Write),
        access("b", "stock", None, AccessMode::Write),
    ];
    assert_eq!(view(&t, "postgresql", false), [row("stock", "", "b", 0)]);
    assert_eq!(view(&t, "", true), [row("orders", "", "a", 0)]);
}

#[test]
fn an_unnamed_and_a_named_schema_are_one_table_with_both_writers() {
    let mut t = one_store(
        Some("postgresql"),
        vec![usage("a", Some("d")), usage("b", Some("d"))],
    );
    t.datastores.accesses = vec![
        access("a", "orders", None, AccessMode::Write),
        access("b", "orders", Some("sales"), AccessMode::Write),
    ];
    assert_eq!(
        view(&t, "postgresql", false),
        [row("sales.orders", "", "a, b", 2)]
    );
}

#[test]
fn two_named_schemas_are_one_table_name_without_a_shared_writer() {
    let mut t = one_store(
        Some("postgresql"),
        vec![usage("a", Some("d")), usage("b", Some("d"))],
    );
    t.datastores.accesses = vec![
        access("a", "orders", Some("x"), AccessMode::Write),
        access("b", "orders", Some("y"), AccessMode::Write),
    ];
    assert_eq!(
        view(&t, "postgresql", false),
        [row("orders", "", "a, b", 0)]
    );
}

/// The desktop lines of a fixture of ticket 18 and what `svelo services` lists as the
/// writers of each shared table (service names, sorted), from one analysis.
fn both(dir: &str) -> (Vec<Row>, Vec<(String, Vec<String>)>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sql-followups/18");
    let t = svelo_engine::analyze_services(&root.join(dir)).expect("topology");
    let cli = (t.datastores.shared.iter())
        .filter(|s| s.scope == SharedDatastoreScope::Table)
        .flat_map(|s| &s.writers)
        .map(|w| {
            let mut who: Vec<String> = w.services.iter().map(|s| name(&t, s).to_owned()).collect();
            who.sort();
            (w.table.clone(), who)
        })
        .collect();
    (view(&t, "postgresql", false), cli)
}

/// Each desktop line carries the CLI's writer count of its table name, and no line exists
/// without being one the CLI could list.
fn same_as_the_cli(dir: &str, writers: &[(&str, &[&str])]) {
    let (rows, cli) = both(dir);
    let want: Vec<(String, Vec<String>)> = (writers.iter())
        .map(|(t, w)| (t.to_string(), w.iter().map(|s| s.to_string()).collect()))
        .collect();
    assert_eq!(cli, want, "{dir}: the CLI's writers");
    assert!(!rows.is_empty(), "{dir}: no access lines");
    for (text, _, file, flags) in rows {
        let table = text.rsplit('.').next().unwrap();
        let cli_writers = cli.iter().find(|(t, _)| t == table);
        assert_eq!(
            flags as usize,
            cli_writers.map_or(0, |(_, w)| w.len()),
            "{dir} {text}"
        );
        if let Some((_, w)) = cli_writers {
            assert_eq!(file, w.join(", "), "{dir} {text}: writers");
        }
    }
}

#[test]
fn without_a_database_name_the_desktop_warns_where_the_cli_lists_no_writers() {
    same_as_the_cli("no_database", &[]);
}

#[test]
fn two_databases_of_one_server_are_not_shared_tables() {
    same_as_the_cli("mixed_dbs", &[]);
}

#[test]
fn unnamed_and_two_named_schemas_are_one_shared_table_with_three_writers() {
    same_as_the_cli("mixed_schemas", &[("orders", &["a", "b", "c"])]);
}

#[test]
fn a_reader_of_the_unnamed_table_makes_both_named_writers_shared() {
    same_as_the_cli("read_one", &[("orders", &["b", "c"])]);
}
