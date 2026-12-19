//! Per table of a datastore: the services that read it and the services that write it (ADR 0012).
//! Read from `ServiceDatastores.accesses`; grouped and counted by the rule of `svelo services`.

use std::collections::BTreeMap;

use svelo_engine::core::{AccessMode, ServiceTopology, relational_usages, table_uses};

use super::model::name;
use super::objects::{Line, line};

type Group<'a> = (&'a str, Option<&'a str>);
type Names<'a> = Vec<(&'a str, &'a str, Option<&'a str>, Option<AccessMode>)>;

/// One line (kind 11) per accessed table name of `services`: text the table (`schema.table`
/// when every access names one schema), detail the readers, file the writers (both sorted,
/// comma-joined), flags the writers `svelo services` lists for it; two or more warn.
/// Tables are grouped per (datastore, database) of the service's single relational usage, as
/// `SharedDatastore` is; services without one stand in one group that never warns.
pub fn rows(t: &ServiceTopology, services: &[&str], out: &mut Vec<Line>) {
    let d = &t.datastores;
    let relational = relational_usages(d);
    let schema_of: BTreeMap<(&str, &str), Option<&str>> = (d.tables.iter())
        .map(|x| ((x.service.as_str(), x.name.as_str()), x.schema.as_deref()))
        .collect();
    let mut groups: BTreeMap<Group, Names> = BTreeMap::new();
    for &service in services {
        let usage = match relational.get(service).map(Vec::as_slice) {
            Some(&[i]) => Some(&d.usages[i]),
            _ => None,
        };
        let key = usage.map_or(("", None), |u| {
            (u.datastore.as_str(), u.database.as_deref())
        });
        let names = groups.entry(key).or_default();
        for table in usage.iter().flat_map(|u| &u.tables) {
            let schema = schema_of.get(&(service, table.as_str())).copied().flatten();
            names.push((service, table, schema, None));
        }
        let mine = d.accesses.iter().filter(|a| a.service == service);
        names.extend(mine.map(|a| (service, a.table.as_str(), a.schema.as_deref(), Some(a.mode))));
    }
    let names = |ids: &std::collections::BTreeSet<&str>| {
        let mut n: Vec<&str> = ids.iter().map(|id| name(t, id)).collect();
        n.sort();
        n.join(", ")
    };
    for ((_, database), group) in groups {
        for (table, u) in table_uses(group) {
            if u.readers.is_empty() && u.writers.is_empty() {
                continue;
            }
            let text = match u.schemas.iter().collect::<Vec<_>>()[..] {
                [s] => format!("{s}.{table}"),
                _ => table.to_string(),
            };
            out.push(Line {
                file: names(&u.writers),
                flags: if database.is_some() {
                    u.shared_writers as i32
                } else {
                    0
                },
                ..line(11, &text, &names(&u.readers))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use svelo_engine::core::{
        AccessMode, Datastore, DatastoreUsage, Service, ServiceTopology, TableAccess,
    };

    use crate::db_ui::objects::single_store;

    fn service(id: &str) -> Service {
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

    fn store(id: &str, engine: &str) -> Datastore {
        Datastore {
            id: id.into(),
            engine: Some(engine.into()),
            service: None,
            host: None,
            port: None,
            evidence: vec![],
        }
    }

    fn usage(service: &str, ds: &str) -> DatastoreUsage {
        DatastoreUsage {
            service: service.into(),
            datastore: ds.into(),
            database: Some("d".into()),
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

    /// a, b, c use one relational store; d uses two, so its accesses belong to none.
    fn topology(mut accesses: Vec<TableAccess>) -> ServiceTopology {
        use AccessMode::{Read, Write};
        let mut t = ServiceTopology {
            services: ["a", "b", "c", "d"].map(service).to_vec(),
            ..Default::default()
        };
        t.datastores.nodes = vec![store("pg", "postgresql"), store("my", "mysql")];
        t.datastores.usages = vec![
            usage("a", "pg"),
            usage("b", "pg"),
            usage("c", "pg"),
            usage("d", "pg"),
            usage("d", "my"),
        ];
        accesses.extend([
            access("a", "orders", None, Read),
            access("b", "orders", None, Write),
            access("c", "orders", None, Write),
            access("d", "orders", None, Write),
            access("a", "stock", None, Read),
            access("c", "stock", None, Read),
            access("b", "stock", Some("wh"), Write),
        ]);
        t.datastores.accesses = accesses;
        t
    }

    /// (table, readers, writers, writer count) of the access lines of the services of one store.
    fn rows(t: &ServiceTopology) -> Vec<(String, String, String, i32)> {
        let mut out = Vec::new();
        super::rows(t, &single_store(t, &["a", "b", "c", "d"]), &mut out);
        out.into_iter()
            .filter(|l| l.kind == 11)
            .map(|l| (l.text, l.detail, l.file, l.flags))
            .collect()
    }

    #[test]
    fn readers_and_writers_per_table_with_the_writer_count() {
        let got = rows(&topology(vec![]));
        let row = |t: &str, r: &str, w: &str, n| (t.into(), r.into(), w.into(), n);
        assert_eq!(
            got,
            [
                row("orders", "a", "b, c", 2),
                row("wh.stock", "a, c", "b", 1),
            ],
            "d has two relational stores: its write is not counted; unnamed `stock` is `wh.stock`"
        );
    }

    #[test]
    fn the_input_order_does_not_matter() {
        let mut t = topology(vec![]);
        let straight = rows(&t);
        t.datastores.accesses.reverse();
        assert_eq!(rows(&t), straight);
    }

    #[test]
    fn a_table_with_one_writer_and_no_access_at_all_get_no_warning_and_no_line() {
        let mut t = topology(vec![]);
        t.datastores.accesses.retain(|a| a.table == "stock");
        assert!(rows(&t).iter().all(|r| r.3 <= 1));
        t.datastores.accesses.clear();
        assert!(rows(&t).is_empty());
    }
}
