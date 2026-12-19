//! Which datastore engines hold tables, whose tables belong to a datastore, and when two
//! schema names are the same table: the rules the engine, desktop and report share (ADR 0012).

use crate::services::{AccessMode, ServiceDatastores};
use std::collections::{BTreeMap, BTreeSet};

/// Engines without tables; their usages never carry a table.
pub const ENGINES_WITHOUT_TABLES: [&str; 10] = [
    "mongodb",
    "redis",
    "cassandra",
    "elasticsearch",
    "opensearch",
    "neo4j",
    "couchdb",
    "memcached",
    "dynamodb",
    "cosmosdb",
];

/// True unless the engine is known to hold no tables; a missing or unknown engine has them.
pub fn engine_has_tables(engine: Option<&str>) -> bool {
    engine.is_none_or(|e| !ENGINES_WITHOUT_TABLES.contains(&e))
}

/// Indices of each service's relational usages: the one rule that decides whose tables and
/// accesses belong to a datastore (exactly one usage). A usage whose datastore is unknown
/// or has no detected engine counts as relational.
pub fn relational_usages(d: &ServiceDatastores) -> BTreeMap<&str, Vec<usize>> {
    let mut out: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, usage) in d.usages.iter().enumerate() {
        let node = d.nodes.iter().find(|n| n.id == usage.datastore);
        if engine_has_tables(node.and_then(|n| n.engine.as_deref())) {
            out.entry(&usage.service).or_default().push(i);
        }
    }
    out
}

/// Whether two schema names (`None`: unnamed) can be the same table: an unnamed side matches
/// any schema, two named schemas must be equal (spec E11 of sql-datastores).
pub fn schemas_match(a: Option<&str>, b: Option<&str>) -> bool {
    a.is_none() || b.is_none() || a == b
}

type Naming<'a> = BTreeMap<&'a str, BTreeSet<Option<&'a str>>>;

/// Which services of one table can be the same table as another service's: a schema counts
/// only when both sides name one (spec E11). Counted once, answered in O(1).
pub struct Sharing<'a> {
    services: usize,
    unnamed: usize,
    by_schema: BTreeMap<&'a str, usize>,
}

impl<'a> Sharing<'a> {
    /// `table`: per service, the schemas (`None`: unnamed) it names the table with.
    pub fn new(table: &Naming<'a>) -> Self {
        let mut by_schema = BTreeMap::new();
        let mut unnamed = 0;
        for set in table.values() {
            unnamed += usize::from(set.contains(&None));
            for schema in set.iter().flatten() {
                *by_schema.entry(*schema).or_default() += 1;
            }
        }
        Sharing {
            services: table.len(),
            unnamed,
            by_schema,
        }
    }

    /// Whether another service names the table with a compatible schema.
    pub fn has_partner(&self, schemas: &BTreeSet<Option<&str>>) -> bool {
        let own_unnamed = usize::from(schemas.contains(&None));
        schemas.iter().any(|s| match s {
            None => self.services >= 2,
            Some(x) => self.unnamed > own_unnamed || self.by_schema[x] > 1,
        })
    }
}

/// One table name of one database: who reads and writes it, and the writers `svelo
/// services` lists for it (those another service's naming can match).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TableUse<'a> {
    pub readers: BTreeSet<&'a str>,
    pub writers: BTreeSet<&'a str>,
    pub schemas: BTreeSet<&'a str>,
    pub shared_writers: usize,
}

/// Per table name, the use of `names` = (service, table, schema, mode): `None` mode is a table
/// of the service's source, which names the table but neither reads nor writes it. Linear.
pub fn table_uses<'a>(
    names: impl IntoIterator<Item = (&'a str, &'a str, Option<&'a str>, Option<AccessMode>)>,
) -> BTreeMap<&'a str, TableUse<'a>> {
    let mut by_table: BTreeMap<&str, (Naming, Naming, TableUse)> = BTreeMap::new();
    for (service, table, schema, mode) in names {
        let (named, written, out) = by_table.entry(table).or_default();
        named.entry(service).or_default().insert(schema);
        out.schemas.extend(schema);
        match mode {
            Some(AccessMode::Write) => {
                written.entry(service).or_default().insert(schema);
                out.writers.insert(service);
            }
            Some(AccessMode::Read) => {
                out.readers.insert(service);
            }
            None => {}
        }
    }
    (by_table.into_iter())
        .map(|(table, (named, written, mut out))| {
            let sharing = Sharing::new(&named);
            out.shared_writers = written.values().filter(|s| sharing.has_partner(s)).count();
            (table, out)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_engines_have_no_tables() {
        assert!(engine_has_tables(None));
        assert!(engine_has_tables(Some("postgresql")));
        assert!(engine_has_tables(Some("h2")));
        for e in ENGINES_WITHOUT_TABLES {
            assert!(!engine_has_tables(Some(e)), "{e}");
        }
    }

    fn usage(service: &str, datastore: &str) -> crate::services::DatastoreUsage {
        crate::services::DatastoreUsage {
            service: service.into(),
            datastore: datastore.into(),
            database: None,
            evidence: vec![],
            tables: vec![],
        }
    }

    #[test]
    fn relational_usages_count_usages_and_treat_a_missing_engine_as_relational() {
        let node = |id: &str, engine: Option<&str>| crate::services::Datastore {
            id: id.into(),
            engine: engine.map(Into::into),
            service: None,
            host: None,
            port: None,
            evidence: vec![],
        };
        let nodes = vec![
            node("pg", Some("postgresql")),
            node("kv", Some("redis")),
            node("x", None),
        ];
        let usages = vec![
            usage("a", "pg"),
            usage("a", "pg"),
            usage("a", "kv"),
            usage("b", "x"),
            usage("c", "kv"),
            usage("d", "gone"),
        ];
        let d = ServiceDatastores {
            nodes,
            usages,
            ..Default::default()
        };
        let got = relational_usages(&d);
        assert_eq!(got["a"], [0, 1], "two usages of one datastore are two");
        assert_eq!(got["b"], [3]);
        assert_eq!(got["d"], [5], "an unknown datastore id has no engine");
        assert!(!got.contains_key("c"));
    }

    #[test]
    fn an_unnamed_schema_matches_any_two_named_ones_must_be_equal() {
        assert!(schemas_match(None, None) && schemas_match(None, Some("s")));
        assert!(schemas_match(Some("s"), None) && schemas_match(Some("s"), Some("s")));
        assert!(!schemas_match(Some("s"), Some("t")));
    }

    #[test]
    fn shared_writers_follow_the_pairwise_schema_rule() {
        use AccessMode::{Read, Write};
        let uses = table_uses([
            ("a", "orders", None, Some(Write)),
            ("b", "orders", Some("sales"), Some(Write)),
            ("c", "orders", Some("crm"), Some(Write)),
            ("d", "stock", Some("x"), Some(Write)),
            ("e", "stock", Some("y"), Some(Read)),
        ]);
        assert_eq!(uses["orders"].shared_writers, 3);
        assert_eq!(uses["orders"].writers.len(), 3);
        assert_eq!(uses["stock"].shared_writers, 0);
        assert_eq!(uses["stock"].readers.len(), 1);
    }

    /// One service writes `orders` unnamed and with N schemas, another reads it: the
    /// per-access cost stays flat (4x input, CPU time of the fastest of 3 runs, ratio < 8).
    #[test]
    fn table_uses_grow_linearly() {
        let schemas: Vec<String> = (0..40_000).map(|i| format!("s{i}")).collect();
        let run = |n: usize| {
            let names = (0..n).flat_map(|i| {
                let s = schemas[i].as_str();
                [
                    ("b", "orders", None, Some(AccessMode::Read)),
                    ("a", "orders", None, Some(AccessMode::Write)),
                    ("a", "orders", Some(s), Some(AccessMode::Write)),
                ]
            });
            assert_eq!(table_uses(names)["orders"].shared_writers, 1);
        };
        let (small, large) =
            svelo_test_support::test_clock::fastest_pair(3, || run(10_000), || run(40_000));
        assert!(small >= 0.02, "small run too short for a ratio: {small}s");
        assert!(large / small < 8.0, "4x took {:.1}x CPU", large / small);
    }
}
