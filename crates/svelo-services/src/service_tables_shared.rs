//! Which tables a service's datastore usage owns, and which of a shared database's
//! tables two services share (ADR 0012).
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::{
    AccessMode, ServiceTopology, SharedDatastoreScope, SharedTableWriters, Sharing, TableAccess,
    relational_usages,
};
use svelo_flow_common::support::diagnostic;

const SEVERAL: &str =
    "Service uses several relational datastores; its tables are not attributed to one of them.";

/// Gives each service's tables to its datastore usage when that is the service's only
/// datastore with tables; with several, which table lives where stays unknown (also
/// reported for a service that only has accesses).
pub(super) fn attribute(report: &mut ServiceTopology) {
    let d = &report.datastores;
    let mut by_service: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for t in &d.tables {
        by_service
            .entry(&t.service)
            .or_default()
            .push(t.name.clone());
    }
    let accessed: BTreeSet<&str> = d.accesses.iter().map(|a| a.service.as_str()).collect();
    let mut assigned = Vec::new();
    let mut several = BTreeSet::new();
    for (service, usages) in relational_usages(d) {
        let names = by_service.get(service);
        match usages.as_slice() {
            [i] => assigned.extend(names.map(|n| (*i, n.clone()))),
            [_, _, ..] if names.is_some() || accessed.contains(service) => {
                several.insert(service.to_owned());
            }
            _ => {}
        }
    }
    for (i, names) in assigned {
        report.datastores.usages[i].tables = names;
    }
    for service in several {
        let short = service.rsplit(':').next().unwrap_or(&service).to_owned();
        diagnostic(report, ".", Some(&short), SEVERAL);
    }
}

/// Per table, the schemas (`None`: unnamed) each service names it with.
type Names<'a> = BTreeMap<&'a str, BTreeMap<&'a str, BTreeSet<Option<&'a str>>>>;

/// What one shared database turns into.
struct Refined {
    disjoint: bool,
    tables: Vec<String>,
    writers: Vec<SharedTableWriters>,
}

/// The tables each sharing service names (attributed tables, and accesses when the
/// database is the service's only relational one) and those it writes.
fn names_of<'a>(
    report: &'a ServiceTopology,
    shared: &'a svelo_core::SharedDatastore,
    gaps: &BTreeSet<String>,
    accesses: &BTreeMap<&'a str, Vec<&'a TableAccess>>,
    relational: &BTreeMap<&str, Vec<usize>>,
) -> (bool, Names<'a>, Names<'a>) {
    let d = &report.datastores;
    let schemas: BTreeMap<(&str, &str), Option<&str>> = d
        .tables
        .iter()
        .map(|t| ((t.service.as_str(), t.name.as_str()), t.schema.as_deref()))
        .collect();
    let (mut named, mut written): (Names, Names) = (BTreeMap::new(), BTreeMap::new());
    let mut all_known = true;
    for service in &shared.services {
        let found = d.usages.iter().position(|u| {
            &u.service == service
                && u.datastore == shared.datastore
                && u.database == shared.database
        });
        let tables = found.map_or(&[][..], |i| &d.usages[i].tables[..]);
        all_known &= !tables.is_empty() && !gaps.contains(service);
        for name in tables {
            let schema = schemas.get(&(service.as_str(), name.as_str())).copied();
            named
                .entry(name)
                .or_default()
                .entry(service)
                .or_default()
                .insert(schema.flatten());
        }
        let only = found.is_some_and(|i| relational.get(service.as_str()) == Some(&vec![i]));
        for a in accesses
            .get(service.as_str())
            .filter(|_| only)
            .into_iter()
            .flatten()
        {
            let schema = a.schema.as_deref();
            let add = |m: &mut Names<'a>| {
                m.entry(&a.table)
                    .or_default()
                    .entry(service)
                    .or_default()
                    .insert(schema);
            };
            add(&mut named);
            if a.mode == AccessMode::Write {
                add(&mut written);
            }
        }
    }
    (all_known, named, written)
}

fn evaluate(
    report: &ServiceTopology,
    shared: &svelo_core::SharedDatastore,
    gaps: &BTreeSet<String>,
    accesses: &BTreeMap<&str, Vec<&TableAccess>>,
    relational: &BTreeMap<&str, Vec<usize>>,
) -> Refined {
    let (all_known, named, written) = names_of(report, shared, gaps, accesses, relational);
    let mut tables = Vec::new();
    let mut writers = Vec::new();
    for (table, services) in &named {
        let sharing = Sharing::new(services);
        if !services.values().any(|s| sharing.has_partner(s)) {
            continue;
        }
        tables.push((*table).to_owned());
        let who: Vec<String> = written
            .get(table)
            .into_iter()
            .flatten()
            .filter(|(_, s)| sharing.has_partner(s))
            .map(|(service, _)| (*service).to_owned())
            .collect();
        if !who.is_empty() {
            writers.push(SharedTableWriters {
                table: (*table).to_owned(),
                services: who,
            });
        }
    }
    Refined {
        disjoint: all_known && tables.is_empty(),
        tables,
        writers,
    }
}

/// Shared databases become shared tables when two services name the same table (in
/// their source or in a SQL access), with the writers of each; or are marked disjoint
/// when every service's tables are known, no SQL stays unread and none repeats.
pub(super) fn refine(report: &mut ServiceTopology, gaps: &BTreeSet<String>) {
    let relational = relational_usages(&report.datastores);
    let mut accesses: BTreeMap<&str, Vec<&TableAccess>> = BTreeMap::new();
    for a in &report.datastores.accesses {
        accesses.entry(&a.service).or_default().push(a);
    }
    let refined: Vec<(usize, Refined)> = report
        .datastores
        .shared
        .iter()
        .enumerate()
        .filter(|(_, s)| s.scope == SharedDatastoreScope::Database)
        .map(|(k, s)| (k, evaluate(report, s, gaps, &accesses, &relational)))
        .collect();
    for (k, r) in refined {
        let shared = &mut report.datastores.shared[k];
        shared.disjoint_tables = r.disjoint;
        if !r.tables.is_empty() {
            shared.scope = SharedDatastoreScope::Table;
            shared.tables = r.tables;
            shared.writers = r.writers;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::schemas_match;

    /// `Sharing` counts what the one rule `schemas_match` answers pair by pair.
    #[test]
    fn sharing_answers_like_the_pairwise_schema_rule() {
        let all = [None, Some("a"), Some("b")];
        let sets: Vec<BTreeSet<Option<&str>>> = (1..8usize)
            .map(|m| (0..3).filter(|i| m >> i & 1 == 1).map(|i| all[i]).collect())
            .collect();
        for (x, y, z) in itertools3(&sets) {
            let table: BTreeMap<&str, BTreeSet<Option<&str>>> =
                [("x", x.clone()), ("y", y.clone()), ("z", z.clone())].into();
            let sharing = Sharing::new(&table);
            for (own, others) in [(x, [y, z]), (y, [x, z]), (z, [x, y])] {
                let pairwise = own.iter().any(|a| {
                    others
                        .iter()
                        .any(|o| o.iter().any(|b| schemas_match(*a, *b)))
                });
                assert_eq!(sharing.has_partner(own), pairwise, "{own:?} {others:?}");
            }
        }
    }

    fn itertools3<T>(v: &[T]) -> Vec<(&T, &T, &T)> {
        let mut out = Vec::new();
        for a in v {
            for b in v {
                for c in v {
                    out.push((a, b, c));
                }
            }
        }
        out
    }
}
